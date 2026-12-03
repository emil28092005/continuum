use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    ApiError, App, Result,
    auth::Session,
    event, validate_text,
    workspace::{Project, Role},
};

const SELECT_TASK: &str =
    "SELECT to_jsonb(t) || jsonb_build_object(
        'key',p.key || '-' || lpad(t.task_no::text,greatest(3,length(t.task_no::text)),'0'),
        'assignee',u.name,
        'links',coalesce((SELECT jsonb_agg(to_jsonb(l) || jsonb_build_object('title',a.title)
            ORDER BY a.title,l.section_key) FROM task_links l JOIN artifacts a ON a.id=l.artifact_id WHERE l.task_id=t.id),'[]'::jsonb))
     FROM tasks t JOIN projects p ON p.id=t.project_id LEFT JOIN users u ON u.id=t.assignee_id
     WHERE t.project_id=$1";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{project}/tasks", get(list).post(create))
        .route(
            "/projects/{project}/tasks/{task}",
            get(get_task).patch(update),
        )
        .route(
            "/projects/{project}/tasks/{task}/archive",
            axum::routing::post(archive),
        )
        .route(
            "/projects/{project}/tasks/{task}/links",
            axum::routing::post(link),
        )
        .route(
            "/projects/{project}/tasks/{task}/links/{link}",
            delete(unlink),
        )
}

async fn list(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let items = sqlx::query_scalar(&format!(
        "{SELECT_TASK} AND NOT t.archived ORDER BY t.task_no DESC LIMIT 200"
    ))
    .bind(project)
    .fetch_all(&mut *db)
    .await?;
    Ok(Json(items))
}

pub async fn load(db: &mut PgConnection, project: Uuid, task: Uuid) -> Result<Value> {
    Ok(sqlx::query_scalar(&format!("{SELECT_TASK} AND t.id=$2"))
        .bind(project)
        .bind(task)
        .fetch_one(db)
        .await?)
}

async fn get_task(
    State(app): State<App>,
    Path((project, task)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Json<Value>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let mut item = load(&mut db, project, task).await?;
    if item["needs_review"] == true {
        let review = sqlx::query_scalar::<_, Value>(
            "SELECT jsonb_build_object('comparison_id',c.comparison_id,'change_id',c.id)
             FROM events e JOIN changes c ON c.project_id=e.project_id AND c.id::text=(e.payload->>'change_id')
             WHERE e.project_id=$1 AND e.kind='task.review_required' AND e.payload->>'task_id'=$2
             ORDER BY e.created_at DESC,e.id DESC LIMIT 1",
        )
        .bind(project)
        .bind(task.to_string())
        .fetch_optional(&mut *db)
        .await?;
        if let Some(review) = review {
            item["review"] = review;
        }
    }
    Ok(Json(item))
}

#[derive(Deserialize)]
pub(crate) struct Fields {
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) acceptance: String,
    pub(crate) assignee_id: Option<Uuid>,
}

impl Fields {
    async fn validate(&self, db: &mut PgConnection, project: &Project) -> Result<String> {
        let title = validate_text(&self.title, 120, "Название задачи")?;
        if [&self.description, &self.acceptance]
            .iter()
            .any(|text| text.chars().count() > 5000 || text.contains('\0'))
        {
            return Err(ApiError::bad(
                "Описание и критерии должны содержать до 5000 символов каждое.",
            ));
        }
        if let Some(user) = self.assignee_id {
            Project::access(db, project.id, user, Role::Viewer)
                .await
                .map_err(|error| {
                    if error.0 == StatusCode::NOT_FOUND {
                        ApiError::bad("Выберите исполнителя среди участников проекта.")
                    } else {
                        error
                    }
                })?;
        }
        Ok(title)
    }
}

async fn create(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
    Json(body): Json<Fields>,
) -> Result<(StatusCode, Json<Value>)> {
    let mut tx = app.db.begin().await?;
    let access = Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    let (_, task) = create_task(&mut tx, &access, session.id, body).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(task)))
}

pub(crate) async fn create_task(
    db: &mut PgConnection,
    access: &Project,
    actor: Uuid,
    body: Fields,
) -> Result<(Uuid, Value)> {
    let project = access.id;
    let title = body.validate(db, access).await?;
    let task_no = sqlx::query_scalar::<_, i32>(
        "UPDATE projects SET next_task=next_task+1 WHERE id=$1 RETURNING next_task-1",
    )
    .bind(project)
    .fetch_one(&mut *db)
    .await?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO tasks(id,project_id,task_no,title,description,acceptance,assignee_id) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(id).bind(project).bind(task_no).bind(&title).bind(body.description.trim()).bind(body.acceptance.trim())
        .bind(body.assignee_id).execute(&mut *db).await?;
    let key = format!("{}-{task_no:03}", access.key);
    event(
        db,
        project,
        Some(actor),
        "task.created",
        json!({"task_id":id,"task_key":key,"title":title}),
    )
    .await?;
    Ok((id, load(db, project, id).await?))
}

#[derive(Deserialize)]
struct Update {
    #[serde(flatten)]
    fields: Fields,
    status: String,
    revision: i32,
    #[serde(default)]
    clear_review: bool,
}

fn allowed(from: &str, to: &str) -> bool {
    from == to
        || matches!(
            (from, to),
            ("backlog", "todo")
                | ("todo", "backlog" | "in_progress")
                | ("in_progress", "todo" | "review")
                | ("review", "in_progress" | "done")
                | ("done", "todo" | "review")
        )
}

async fn update(
    State(app): State<App>,
    Path((project, task)): Path<(Uuid, Uuid)>,
    session: Session,
    Json(body): Json<Update>,
) -> Result<Json<Value>> {
    let mut tx = app.db.begin().await?;
    let level = if body.clear_review {
        Role::Admin
    } else {
        Role::Member
    };
    let access = Project::access(&mut tx, project, session.id, level).await?;
    Project::lock(&mut tx, project).await?;
    let (current, revision, task_no) = sqlx::query_as::<_, (String, i32, i32)>(
        "SELECT status,revision,task_no FROM tasks WHERE project_id=$1 AND id=$2 AND NOT archived",
    )
    .bind(project)
    .bind(task)
    .fetch_one(&mut *tx)
    .await?;
    if revision != body.revision {
        return Err(ApiError::conflict(
            "Задача уже обновлена. Откройте свежую версию перед сохранением.",
        ));
    }
    if !allowed(&current, &body.status) {
        return Err(ApiError::bad(
            "Выберите допустимый переход между статусами.",
        ));
    }
    let title = body.fields.validate(&mut tx, &access).await?;
    sqlx::query("UPDATE tasks SET title=$3,description=$4,acceptance=$5,assignee_id=$6,status=$7,
                 needs_review=needs_review AND NOT $8,revision=revision+1 WHERE project_id=$1 AND id=$2")
        .bind(project).bind(task).bind(&title).bind(body.fields.description.trim()).bind(body.fields.acceptance.trim())
        .bind(body.fields.assignee_id).bind(body.status).bind(body.clear_review).execute(&mut *tx).await?;
    event(
        &mut tx,
        project,
        Some(session.id),
        "task.updated",
        json!({"task_id":task,"task_key":format!("{}-{task_no:03}",access.key),"title":title}),
    )
    .await?;
    let record = load(&mut tx, project, task).await?;
    tx.commit().await?;
    Ok(Json(record))
}

#[derive(Deserialize)]
struct Revision {
    revision: i32,
}

async fn archive(
    State(app): State<App>,
    Path((project, task)): Path<(Uuid, Uuid)>,
    session: Session,
    Json(body): Json<Revision>,
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    let changed=sqlx::query("UPDATE tasks SET archived=true,revision=revision+1 WHERE project_id=$1 AND id=$2 AND revision=$3 AND NOT archived")
        .bind(project).bind(task).bind(body.revision).execute(&mut *tx).await?.rows_affected();
    if changed == 0 {
        return Err(ApiError::conflict("Задача изменена или уже в архиве."));
    }
    event(
        &mut tx,
        project,
        Some(session.id),
        "task.archived",
        json!({"task_id":task}),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Link {
    artifact_id: Uuid,
    #[serde(default)]
    section_key: String,
}

async fn link(
    State(app): State<App>,
    Path((project, task)): Path<(Uuid, Uuid)>,
    session: Session,
    Json(body): Json<Link>,
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    sqlx::query("SELECT id FROM tasks WHERE project_id=$1 AND id=$2 AND NOT archived")
        .bind(project)
        .bind(task)
        .fetch_one(&mut *tx)
        .await?;
    let sections=sqlx::query_scalar::<_,Value>(
        "SELECT sections FROM versions WHERE project_id=$1 AND artifact_id=$2 ORDER BY version_no DESC LIMIT 1",
    ).bind(project).bind(body.artifact_id).fetch_one(&mut *tx).await?;
    if !body.section_key.is_empty()
        && !sections
            .as_array()
            .is_some_and(|sections| sections.iter().any(|s| s["key"] == body.section_key))
    {
        return Err(ApiError::bad(
            "Этот раздел отсутствует в текущей версии документа.",
        ));
    }
    let updated=sqlx::query("INSERT INTO task_links(id,project_id,task_id,artifact_id,section_key) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
        .bind(Uuid::new_v4()).bind(project).bind(task).bind(body.artifact_id).bind(body.section_key)
        .execute(&mut *tx).await?.rows_affected();
    if updated > 0 {
        bump(&mut tx, project, task).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn unlink(
    State(app): State<App>,
    Path((project, task, link)): Path<(Uuid, Uuid, Uuid)>,
    session: Session,
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    let deleted =
        sqlx::query("DELETE FROM task_links WHERE project_id=$1 AND task_id=$2 AND id=$3")
            .bind(project)
            .bind(task)
            .bind(link)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if deleted > 0 {
        bump(&mut tx, project, task).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn bump(db: &mut PgConnection, project: Uuid, task: Uuid) -> Result<()> {
    sqlx::query("UPDATE tasks SET revision=revision+1 WHERE project_id=$1 AND id=$2")
        .bind(project)
        .bind(task)
        .execute(db)
        .await?;
    Ok(())
}
