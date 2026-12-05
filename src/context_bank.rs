use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, header},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    App, Result,
    auth::Session,
    intelligence::{self, Failure},
    workspace::{Project, Role},
};

pub const PROMPT: &str = include_str!("../prompts/context-file-v1.txt");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub filename: String,
    #[serde(rename = "answer")]
    pub content: String,
}

impl File {
    pub fn validate(mut self) -> std::result::Result<Self, Failure> {
        let name = self.filename.trim();
        if name.is_empty()
            || name.chars().count() > 120
            || matches!(name, "." | "..")
            || name
                .chars()
                .any(|ch| ch.is_control() || "/\\:*?\"<>|".contains(ch))
            || self.content.trim().is_empty()
            || self.content.len() > 48 * 1024
            || self.content.contains('\0')
            || intelligence::looks_sensitive(&self.content)
        {
            return Err(Failure::invalid());
        }
        self.filename = name.into();
        Ok(self)
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{project}/assistant/context", get(list))
        .route("/projects/{project}/assistant/context/{file}", get(read))
        .route(
            "/projects/{project}/assistant/context/{file}/download",
            get(download),
        )
}

pub async fn save(db: &mut PgConnection, project: Uuid, turn: Uuid, file: File) -> Result<()> {
    sqlx::query(
        "INSERT INTO assistant_context_files(id,project_id,filename,content) VALUES($1,$2,$3,$4)",
    )
    .bind(turn)
    .bind(project)
    .bind(file.filename)
    .bind(file.content)
    .execute(db)
    .await?;
    Ok(())
}

async fn list(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut db = app.db.begin().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let files = sqlx::query_scalar(
        "SELECT to_jsonb(file) FROM (
           SELECT DISTINCT ON (lower(filename)) id,filename,created_at
           FROM assistant_context_files WHERE project_id=$1 ORDER BY lower(filename),created_at DESC,id DESC
         ) file ORDER BY created_at DESC,id DESC",
    )
    .bind(project)
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    Ok(Json(files))
}

async fn get_file(app: &App, project: Uuid, id: Uuid, user: Uuid) -> Result<(String, String)> {
    let mut db = app.db.begin().await?;
    Project::access(&mut db, project, user, Role::Viewer).await?;
    let file = load(&mut db, project, id).await?;
    db.commit().await?;
    Ok(file)
}

pub(crate) async fn load(
    db: &mut PgConnection,
    project: Uuid,
    id: Uuid,
) -> Result<(String, String)> {
    Ok(sqlx::query_as(
        "SELECT filename,content FROM assistant_context_files WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(id)
    .fetch_one(db)
    .await?)
}

async fn read(
    State(app): State<App>,
    Path((project, id)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Json<Value>> {
    let (filename, content) = get_file(&app, project, id, session.id).await?;
    Ok(Json(json!({"id":id,"filename":filename,"content":content})))
}

async fn download(
    State(app): State<App>,
    Path((project, id)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<(HeaderMap, String)> {
    let (filename, content) = get_file(&app, project, id, session.id).await?;
    let fallback = filename
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || "._-".contains(ch) {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    let encoded = url::form_urlencoded::byte_serialize(filename.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    let disposition = format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}");
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).expect("encoded filename"),
    );
    Ok((headers, content))
}
