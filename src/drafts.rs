use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    ApiError, App, Result,
    auth::Session,
    intelligence::{self, Failure},
    tasks, validate_text, worker,
    workspace::{Project, Role},
};

const PROMPT: &str = include_str!("../prompts/task-draft-v1.txt");
const MAX_CLARIFICATIONS: i32 = 6;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Draft {
    title: String,
    description: String,
    steps: String,
    acceptance: String,
    question: Option<String>,
}

impl Draft {
    fn from_message(message: &str) -> Self {
        let title = message.split_whitespace().collect::<Vec<_>>().join(" ");
        Self {
            title: title.chars().take(120).collect(),
            description: message.into(),
            steps: String::new(),
            acceptance: String::new(),
            question: None,
        }
    }

    fn validate(&self) -> Result<()> {
        validate_text(&self.title, 120, "Название задачи")?;
        if [
            (&self.description, 3000),
            (&self.steps, 1600),
            (&self.acceptance, 1800),
        ]
        .into_iter()
        .any(|(text, max)| text.contains('\0') || text.chars().count() > max)
        {
            return Err(ApiError::bad("Сократите текст в полях черновика."));
        }
        if let Some(question) = &self.question {
            validate_text(question, 300, "Уточняющий вопрос")?;
        }
        Ok(())
    }

    fn into_task(self) -> tasks::Fields {
        let mut description = self.description.trim().to_owned();
        if !self.steps.trim().is_empty() {
            if !description.is_empty() {
                description.push_str("\n\n");
            }
            description.push_str("Шаги воспроизведения\n");
            description.push_str(self.steps.trim());
        }
        tasks::Fields {
            title: self.title,
            description,
            acceptance: self.acceptance,
            assignee_id: None,
        }
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{project}/assistant/drafts", post(create))
        .route(
            "/projects/{project}/assistant/drafts/{draft}/clarify",
            post(clarify),
        )
        .route(
            "/projects/{project}/assistant/drafts/{draft}/task",
            post(save),
        )
}

#[derive(Deserialize)]
struct Message {
    message: String,
}

async fn create(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
    Json(body): Json<Message>,
) -> Result<(StatusCode, Json<Value>)> {
    let message = validate_text(&body.message, 1200, "Описание задачи")?;
    let mut tx = app.db.begin().await?;
    let access = Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    let draft = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO task_drafts(id,project_id,user_id,message,content) VALUES($1,$2,$3,$4,$5)",
    )
    .bind(draft)
    .bind(project)
    .bind(session.id)
    .bind(&message)
    .bind(json!(Draft::from_message(&message)))
    .execute(&mut *tx)
    .await?;
    let queued = access.ai_enabled && app.config.llm_ready();
    if queued {
        worker::enqueue(&mut tx, project, "task_draft", draft).await?;
    }
    tx.commit().await?;
    Ok((
        if queued {
            StatusCode::ACCEPTED
        } else {
            StatusCode::CREATED
        },
        Json(json!({"id":draft})),
    ))
}

#[derive(sqlx::FromRow)]
struct DraftState {
    revision: i32,
    task_id: Option<Uuid>,
    pending: bool,
}

impl DraftState {
    async fn load(db: &mut PgConnection, project: Uuid, draft: Uuid, user: Uuid) -> Result<Self> {
        Ok(sqlx::query_as(
            "SELECT d.revision,d.task_id,coalesce(j.status IN ('queued','running','retry_wait'),false) AS pending
             FROM task_drafts d LEFT JOIN jobs j ON j.kind='task_draft' AND j.input_id=d.id
             WHERE d.project_id=$1 AND d.id=$2 AND d.user_id=$3",
        ).bind(project).bind(draft).bind(user).fetch_one(db).await?)
    }

    fn ready(&self, revision: i32) -> Result<()> {
        if self.task_id.is_some() {
            return Err(ApiError::conflict("Задача уже создана."));
        }
        if self.pending || self.revision != revision {
            return Err(ApiError::conflict(
                "Черновик обновляется. Откройте свежую версию.",
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Review {
    revision: i32,
    fields: Draft,
}

#[derive(Deserialize)]
struct Clarification {
    #[serde(flatten)]
    review: Review,
    reply: String,
}

async fn clarify(
    State(app): State<App>,
    Path((project, draft)): Path<(Uuid, Uuid)>,
    session: Session,
    Json(body): Json<Clarification>,
) -> Result<StatusCode> {
    let reply = validate_text(&body.reply, 1200, "Уточнение")?;
    body.review.fields.validate()?;
    let mut tx = app.db.begin().await?;
    let access = Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    let current = DraftState::load(&mut tx, project, draft, session.id).await?;
    current.ready(body.review.revision)?;
    if !access.ai_enabled || !app.config.llm_ready() {
        return Err(ApiError::conflict(
            "Для уточнения разрешите DeepSeek в настройках проекта.",
        ));
    }
    if current.revision >= MAX_CLARIFICATIONS {
        return Err(ApiError::conflict(
            "Завершите черновик вручную или начните новый.",
        ));
    }
    sqlx::query("UPDATE task_drafts SET clarifications=array_append(clarifications,$2),content=$3,revision=revision+1 WHERE id=$1")
        .bind(draft).bind(reply).bind(json!(body.review.fields)).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO jobs(id,project_id,kind,input_id) VALUES($1,$2,'task_draft',$3)
         ON CONFLICT(kind,input_id) DO UPDATE SET status='queued',run_at=now(),attempts=0,last_error=NULL,lease_until=NULL,lease_token=NULL",
    ).bind(Uuid::new_v4()).bind(project).bind(draft).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

async fn save(
    State(app): State<App>,
    Path((project, draft)): Path<(Uuid, Uuid)>,
    session: Session,
    Json(body): Json<Review>,
) -> Result<(StatusCode, Json<Value>)> {
    let mut tx = app.db.begin().await?;
    let access = Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    let current = DraftState::load(&mut tx, project, draft, session.id).await?;
    if let Some(id) = current.task_id {
        return Ok((
            StatusCode::OK,
            Json(tasks::load(&mut tx, project, id).await?),
        ));
    }
    current.ready(body.revision)?;
    body.fields.validate()?;
    let (task_id, task) =
        tasks::create_task(&mut tx, &access, session.id, body.fields.into_task()).await?;
    sqlx::query("UPDATE task_drafts SET task_id=$2 WHERE id=$1")
        .bind(draft)
        .bind(task_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(task)))
}

pub async fn generate(
    app: &App,
    project: Uuid,
    job: Uuid,
    draft: Uuid,
) -> std::result::Result<Value, Failure> {
    let mut db = app.db.acquire().await?;
    let (user,message,clarifications,working_draft) = sqlx::query_as::<_, (Uuid,String,Vec<String>,Value)>(
        "SELECT user_id,message,clarifications,content FROM task_drafts WHERE id=$1 AND project_id=$2 AND task_id IS NULL",
    ).bind(draft).bind(project).fetch_one(&mut *db).await?;
    Project::access(&mut db, project, user, Role::Member)
        .await
        .map_err(|_| Failure::permanent("Доступ к проекту истёк."))?;
    drop(db);
    let output: Draft = intelligence::live(
        app,
        project,
        job,
        "task-draft-v1",
        PROMPT,
        &json!({"message":message,"clarifications":clarifications,"working_draft":working_draft}),
    )
    .await?;
    output.validate().map_err(|_| Failure::invalid())?;
    Ok(json!(output))
}
