use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{ApiError, App, Result, auth::Session, secret, sha, validate_text};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Viewer,
    Member,
    Admin,
    Owner,
}

impl Role {
    fn parse(value: &str) -> Result<Self> {
        match value {
            "viewer" => Ok(Self::Viewer),
            "member" => Ok(Self::Member),
            "admin" => Ok(Self::Admin),
            "owner" => Ok(Self::Owner),
            _ => Err(ApiError::forbidden()),
        }
    }
}

#[derive(sqlx::FromRow)]
pub struct Project {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub name: String,
    pub key: String,
    pub demo: bool,
    pub ai_enabled: bool,
    pub role: String,
}

impl Project {
    pub async fn access(
        db: &mut PgConnection,
        project: Uuid,
        user: Uuid,
        needed: Role,
    ) -> Result<Self> {
        let project = sqlx::query_as::<_, Self>(
            "SELECT p.id,p.workspace_id,p.name,p.key,p.demo,p.ai_enabled,a.role FROM projects p
             CROSS JOIN LATERAL (SELECT coalesce(
                (SELECT role FROM memberships WHERE workspace_id=p.workspace_id AND user_id=$2 FOR SHARE),
                (SELECT role FROM project_memberships WHERE project_id=p.id AND user_id=$2 FOR SHARE)
             ) AS role) a WHERE p.id=$1 AND a.role IS NOT NULL",
        ).bind(project).bind(user).fetch_one(db).await?;
        if Role::parse(&project.role)? < needed {
            return Err(ApiError::forbidden());
        }
        Ok(project)
    }

    pub async fn lock(db: &mut PgConnection, project: Uuid) -> Result<()> {
        sqlx::query("SELECT id FROM projects WHERE id=$1 FOR UPDATE")
            .bind(project)
            .fetch_one(db)
            .await?;
        Ok(())
    }
}

async fn workspace_access(
    db: &mut PgConnection,
    workspace: Uuid,
    user: Uuid,
    needed: Role,
) -> Result<Role> {
    let value = sqlx::query_scalar::<_, String>(
        "SELECT role FROM memberships WHERE workspace_id=$1 AND user_id=$2",
    )
    .bind(workspace)
    .bind(user)
    .fetch_one(db)
    .await?;
    let role = Role::parse(&value)?;
    if role < needed {
        return Err(ApiError::forbidden());
    }
    Ok(role)
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/me", get(me))
        .route("/workspaces", post(create_workspace))
        .route("/workspaces/{workspace}/projects", post(create_project))
        .route("/workspaces/{workspace}/members", get(members))
        .route("/workspaces/{workspace}/members/{user}", delete(revoke))
        .route("/workspaces/{workspace}/invitations", post(invite))
        .route("/invitations/accept", post(accept))
        .route("/projects/{project}", get(project))
        .route("/projects/{project}/members", get(project_members))
        .route("/projects/{project}/members/{user}", delete(revoke_project))
        .route(
            "/projects/{project}/invitations",
            get(pending_invites).post(invite_project),
        )
        .route(
            "/projects/{project}/invitations/{invite}",
            delete(revoke_invite),
        )
        .route("/projects/{project}/settings", patch(settings))
        .route("/projects/{project}/events", get(events))
        .route("/notifications", get(notifications))
        .route("/notifications/{id}/read", post(read_notification))
}

async fn me(State(app): State<App>, session: Session) -> Result<Json<Value>> {
    let workspaces = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id',w.id,'name',w.name,'role',coalesce(m.role,'viewer'),'projects',coalesce(
          (SELECT jsonb_agg(jsonb_build_object('id',p.id,'key',p.key,'name',p.name,'demo',p.demo) ORDER BY p.name)
           FROM projects p WHERE p.workspace_id=w.id AND (m.user_id IS NOT NULL OR EXISTS(
             SELECT 1 FROM project_memberships pm WHERE pm.project_id=p.id AND pm.user_id=$1
           ))),'[]'::jsonb))
         FROM workspaces w LEFT JOIN memberships m ON m.workspace_id=w.id AND m.user_id=$1
         WHERE m.user_id IS NOT NULL OR EXISTS (
             SELECT 1 FROM project_memberships pm JOIN projects p ON p.id=pm.project_id
             WHERE p.workspace_id=w.id AND pm.user_id=$1
         ) ORDER BY w.name",
    ).bind(session.id).fetch_all(&app.db).await?;
    Ok(Json(
        json!({"id":session.id,"name":session.name,"email":session.email,
        "csrf":session.csrf,"workspaces":workspaces,"demo":app.config.demo,"sample":app.config.sample,
        "deepseek_available":app.config.llm_ready()}),
    ))
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

async fn create_workspace(
    State(app): State<App>,
    session: Session,
    Json(body): Json<Name>,
) -> Result<(StatusCode, Json<Value>)> {
    let id = Uuid::new_v4();
    let name = validate_text(&body.name, 100, "Название")?;
    let mut tx = app.db.begin().await?;
    sqlx::query("INSERT INTO workspaces(id,name) VALUES($1,$2)")
        .bind(id)
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    add_member(&mut tx, id, session.id, "owner").await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id,"name":name}))))
}

#[derive(Deserialize)]
struct CreateProject {
    name: String,
    key: String,
}

async fn create_project(
    State(app): State<App>,
    Path(workspace): Path<Uuid>,
    session: Session,
    Json(body): Json<CreateProject>,
) -> Result<(StatusCode, Json<Value>)> {
    let name = validate_text(&body.name, 100, "Название")?;
    let key = body.key.trim().to_ascii_uppercase();
    if !(2..=8).contains(&key.len())
        || !key.as_bytes()[0].is_ascii_uppercase()
        || !key.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(ApiError::bad(
            "Ключ проекта должен начинаться с латинской буквы и содержать 2–8 латинских букв или цифр.",
        ));
    }
    let id = Uuid::new_v4();
    let mut tx = app.db.begin().await?;
    workspace_access(&mut tx, workspace, session.id, Role::Admin).await?;
    sqlx::query("INSERT INTO projects(id,workspace_id,key,name) VALUES($1,$2,$3,$4)")
        .bind(id)
        .bind(workspace)
        .bind(&key)
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":id,"name":name,"key":key})),
    ))
}

async fn project(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Value>> {
    let project = Project::access(
        &mut *app.db.acquire().await?,
        project,
        session.id,
        Role::Viewer,
    )
    .await?;
    let counts = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object(
            'artifacts',(SELECT count(*) FROM artifacts WHERE project_id=$1),
            'tasks',(SELECT count(*) FROM tasks WHERE project_id=$1 AND NOT archived),
            'review_tasks',(SELECT count(*) FROM tasks WHERE project_id=$1 AND needs_review AND NOT archived),
            'pending',(SELECT count(*) FROM changes c JOIN comparisons x ON x.id=c.comparison_id
              JOIN versions v ON v.id=x.to_version_id WHERE c.project_id=$1 AND c.review_status='pending'
              AND NOT EXISTS (SELECT 1 FROM versions n WHERE n.artifact_id=v.artifact_id AND n.version_no>v.version_no)),
            'packs',(SELECT count(*) FROM context_packs WHERE project_id=$1)
         )",
    ).bind(project.id).fetch_one(&app.db).await?;
    Ok(Json(
        json!({"id":project.id,"workspace_id":project.workspace_id,"name":project.name,"key":project.key,
        "demo":project.demo,"ai_enabled":project.ai_enabled,"role":project.role,"counts":counts}),
    ))
}

#[derive(Deserialize)]
struct Settings {
    ai_enabled: bool,
}

async fn settings(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
    Json(body): Json<Settings>,
) -> Result<StatusCode> {
    if body.ai_enabled && !app.config.llm_ready() {
        return Err(ApiError::bad(
            "Настройте DEEPSEEK_API_KEY и DEEPSEEK_MODEL на сервере.",
        ));
    }
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Admin).await?;
    Project::lock(&mut tx, project).await?;
    sqlx::query("UPDATE projects SET ai_enabled=$2 WHERE id=$1")
        .bind(project)
        .bind(body.ai_enabled)
        .execute(&mut *tx)
        .await?;
    crate::event(
        &mut tx,
        project,
        Some(session.id),
        "ai.policy_updated",
        json!({"enabled":body.ai_enabled}),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn members(
    State(app): State<App>,
    Path(workspace): Path<Uuid>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut conn = app.db.acquire().await?;
    let role = workspace_access(&mut conn, workspace, session.id, Role::Viewer).await?;
    let members = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id',u.id,'name',u.name,'email',CASE WHEN $2 THEN u.email END,'role',m.role)
         FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.workspace_id=$1 ORDER BY u.name",
    ).bind(workspace).bind(role >= Role::Admin).fetch_all(&mut *conn).await?;
    Ok(Json(members))
}

async fn project_members(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut tx = app.db.begin().await?;
    let access = Project::access(&mut tx, project, session.id, Role::Viewer).await?;
    let members = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id',u.id,'name',u.name,'email',CASE WHEN $2 THEN u.email END,
          'role',m.role,'scope',m.scope)
         FROM project_members m JOIN users u ON u.id=m.user_id WHERE m.project_id=$1 ORDER BY u.name,u.id",
    ).bind(project).bind(Role::parse(&access.role)? >= Role::Admin).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(members))
}

async fn revoke(
    State(app): State<App>,
    Path((workspace, user)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    let actor = workspace_access(&mut tx, workspace, session.id, Role::Admin).await?;
    let target = workspace_access(&mut tx, workspace, user, Role::Viewer).await?;
    if target == Role::Owner || (target == Role::Admin && actor != Role::Owner) {
        return Err(ApiError::forbidden());
    }
    sqlx::query("SELECT id FROM projects WHERE workspace_id=$1 ORDER BY id FOR UPDATE")
        .bind(workspace)
        .fetch_all(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE invitations i SET consumed_at=now() FROM users u
                 WHERE i.workspace_id=$1 AND u.id=$2 AND i.email=u.email AND i.consumed_at IS NULL",
    )
    .bind(workspace)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM memberships WHERE workspace_id=$1 AND user_id=$2 AND role<>'owner'")
        .bind(workspace)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "DELETE FROM project_memberships m USING projects p
                 WHERE p.id=m.project_id AND p.workspace_id=$1 AND m.user_id=$2",
    )
    .bind(workspace)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE mcp_tokens m SET revoked_at=now() FROM projects p
                 WHERE p.id=m.project_id AND p.workspace_id=$1 AND m.user_id=$2 AND m.revoked_at IS NULL")
        .bind(workspace).bind(user).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE tasks t SET assignee_id=NULL,revision=revision+1 FROM projects p
                 WHERE t.project_id=p.id AND p.workspace_id=$1 AND t.assignee_id=$2",
    )
    .bind(workspace)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_project(
    State(app): State<App>,
    Path((project, user)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Admin).await?;
    Project::lock(&mut tx, project).await?;
    sqlx::query(
        "UPDATE invitations i SET consumed_at=now() FROM users u
                 WHERE i.project_id=$1 AND u.id=$2 AND i.email=u.email AND i.consumed_at IS NULL",
    )
    .bind(project)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM project_memberships WHERE project_id=$1 AND user_id=$2 RETURNING user_id",
    )
    .bind(project)
    .bind(user)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("UPDATE tasks SET assignee_id=NULL,revision=revision+1 WHERE project_id=$1 AND assignee_id=$2")
        .bind(project).bind(user).execute(&mut *tx).await?;
    sqlx::query("UPDATE mcp_tokens SET revoked_at=now() WHERE project_id=$1 AND user_id=$2 AND revoked_at IS NULL")
        .bind(project).bind(user).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Invite {
    email: String,
    role: String,
}

fn invite_email(value: &str) -> Result<String> {
    let email = validate_text(value, 254, "Email")?.to_lowercase();
    if !email.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && domain.contains('.') && !domain.contains('@')
    }) || email.chars().any(char::is_whitespace)
    {
        return Err(ApiError::bad("Введите email участника."));
    }
    Ok(email)
}

fn invite_link(app: &App, token: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::CREATED,
        Json(json!({
            "url":format!("{}/#invite={token}",app.config.origin),"expires_hours":48
        })),
    )
}

async fn invite(
    State(app): State<App>,
    Path(workspace): Path<Uuid>,
    session: Session,
    Json(body): Json<Invite>,
) -> Result<(StatusCode, Json<Value>)> {
    let email = invite_email(&body.email)?;
    if !matches!(body.role.as_str(), "admin" | "member" | "viewer") {
        return Err(ApiError::bad("Выберите роль из списка."));
    }
    let mut tx = app.db.begin().await?;
    workspace_access(&mut tx, workspace, session.id, Role::Admin).await?;
    let token = secret();
    sqlx::query("INSERT INTO invitations(token_hash,workspace_id,email,role) VALUES($1,$2,$3,$4)")
        .bind(sha(&token))
        .bind(workspace)
        .bind(email)
        .bind(&body.role)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(invite_link(&app, &token))
}

async fn invite_project(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
    Json(body): Json<Invite>,
) -> Result<(StatusCode, Json<Value>)> {
    let email = invite_email(&body.email)?;
    if !matches!(body.role.as_str(), "member" | "viewer") {
        return Err(ApiError::bad("Выберите роль из списка."));
    }
    let mut tx = app.db.begin().await?;
    let access = Project::access(&mut tx, project, session.id, Role::Admin).await?;
    let already_member = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM project_members m JOIN users u ON u.id=m.user_id
         WHERE m.project_id=$1 AND u.email=$2)",
    )
    .bind(project)
    .bind(&email)
    .fetch_one(&mut *tx)
    .await?;
    if already_member {
        return Err(ApiError::conflict(
            "У этого участника уже есть доступ к проекту.",
        ));
    }
    let token = secret();
    sqlx::query("INSERT INTO invitations(token_hash,workspace_id,project_id,email,role)
        VALUES($1,$2,$3,$4,$5)
        ON CONFLICT (project_id,email) WHERE project_id IS NOT NULL AND consumed_at IS NULL
        DO UPDATE SET id=excluded.id, token_hash=excluded.token_hash, role=excluded.role, expires_at=excluded.expires_at")
        .bind(sha(&token)).bind(access.workspace_id).bind(project).bind(email).bind(&body.role)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(invite_link(&app, &token))
}

async fn pending_invites(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Admin).await?;
    let items = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'email',email,'role',role,'expires_at',expires_at)
         FROM invitations WHERE project_id=$1 AND consumed_at IS NULL AND expires_at>now()
         ORDER BY expires_at DESC,id",
    )
    .bind(project)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(items))
}

async fn revoke_invite(
    State(app): State<App>,
    Path((project, invite)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Admin).await?;
    sqlx::query(
        "DELETE FROM invitations WHERE project_id=$1 AND id=$2
                 AND consumed_at IS NULL AND expires_at>now() RETURNING id",
    )
    .bind(project)
    .bind(invite)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(sqlx::FromRow)]
pub struct Invitation {
    workspace_id: Uuid,
    pub project_id: Option<Uuid>,
    role: String,
}

impl Invitation {
    pub async fn grant(&self, db: &mut PgConnection, user: Uuid) -> Result<()> {
        if let Some(project) = self.project_id {
            sqlx::query(
                "INSERT INTO project_memberships(project_id,user_id,role)
                SELECT $1,$2,$3 WHERE NOT EXISTS(
                    SELECT 1 FROM memberships WHERE workspace_id=$4 AND user_id=$2 FOR SHARE
                ) ON CONFLICT DO NOTHING",
            )
            .bind(project)
            .bind(user)
            .bind(&self.role)
            .bind(self.workspace_id)
            .execute(db)
            .await?;
            Ok(())
        } else {
            add_member(db, self.workspace_id, user, &self.role).await
        }
    }
}

pub fn invalid_invitation() -> ApiError {
    ApiError::bad(
        "Приглашение истекло, уже использовано или предназначено для другой учётной записи.",
    )
}

pub async fn consume_invite(
    db: &mut PgConnection,
    hash: &str,
    email: &str,
) -> Result<Option<Invitation>> {
    Ok(sqlx::query_as(
        "UPDATE invitations SET consumed_at=now() WHERE token_hash=$1 AND email=$2
         AND expires_at>now() AND consumed_at IS NULL RETURNING workspace_id,project_id,role",
    )
    .bind(hash)
    .bind(email)
    .fetch_optional(db)
    .await?)
}

pub async fn add_member(
    db: &mut PgConnection,
    workspace: Uuid,
    user: Uuid,
    role: &str,
) -> Result<()> {
    sqlx::query("INSERT INTO memberships(workspace_id,user_id,role) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
        .bind(workspace).bind(user).bind(role).execute(db).await?;
    Ok(())
}

#[derive(Deserialize)]
struct Accept {
    token: String,
}

async fn accept(
    State(app): State<App>,
    session: Session,
    Json(body): Json<Accept>,
) -> Result<Response> {
    let email = session.email.as_deref().ok_or_else(ApiError::forbidden)?;
    let mut tx = app.db.begin().await?;
    let invitation = consume_invite(&mut tx, &sha(body.token), email)
        .await?
        .ok_or_else(invalid_invitation)?;
    invitation.grant(&mut tx, session.id).await?;
    tx.commit().await?;
    Ok(match invitation.project_id {
        Some(project) => Json(json!({"project_id":project})).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}

#[derive(Deserialize)]
struct EventQuery {
    before: Option<Uuid>,
}

async fn events(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    Query(query): Query<EventQuery>,
    session: Session,
) -> Result<Json<Value>> {
    let mut conn = app.db.acquire().await?;
    Project::access(&mut conn, project, session.id, Role::Viewer).await?;
    let mut items = sqlx::query_scalar::<_, Value>(
        "SELECT to_jsonb(e)-'actor_id' || jsonb_build_object('actor',u.name) FROM events e
         LEFT JOIN users u ON u.id=e.actor_id WHERE e.project_id=$1 AND ($2::uuid IS NULL OR
           (e.created_at,e.id)<(SELECT created_at,id FROM events WHERE project_id=$1 AND id=$2))
         ORDER BY e.created_at DESC,e.id DESC LIMIT 26",
    )
    .bind(project)
    .bind(query.before)
    .fetch_all(&mut *conn)
    .await?;
    let next = if items.len() > 25 {
        items.truncate(25);
        items.last().map(|item| item["id"].clone())
    } else {
        None
    };
    Ok(Json(json!({"items":items,"next":next})))
}

async fn notifications(State(app): State<App>, session: Session) -> Result<Json<Vec<Value>>> {
    let items = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id',n.id,'read_at',n.read_at,'project_id',e.project_id,'kind',e.kind,
            'payload',CASE WHEN c.comparison_id IS NULL THEN e.payload
                ELSE e.payload || jsonb_build_object('comparison_id',c.comparison_id) END,
            'created_at',e.created_at)
         FROM notifications n JOIN events e ON e.id=n.event_id
         JOIN project_members m ON m.project_id=e.project_id AND m.user_id=n.user_id
         LEFT JOIN changes c ON e.kind='task.review_required' AND NOT (e.payload ? 'comparison_id')
            AND c.project_id=e.project_id AND c.id::text=(e.payload->>'change_id')
         WHERE n.user_id=$1 ORDER BY e.created_at DESC LIMIT 50",
    ).bind(session.id).fetch_all(&app.db).await?;
    Ok(Json(items))
}

async fn read_notification(
    State(app): State<App>,
    Path(id): Path<Uuid>,
    session: Session,
) -> Result<StatusCode> {
    sqlx::query("UPDATE notifications n SET read_at=coalesce(n.read_at,now()) FROM events e,project_members m
                 WHERE n.id=$1 AND n.user_id=$2 AND n.event_id=e.id
                 AND m.project_id=e.project_id AND m.user_id=$2 RETURNING n.id")
        .bind(id).bind(session.id).fetch_one(&app.db).await?;
    Ok(StatusCode::NO_CONTENT)
}
