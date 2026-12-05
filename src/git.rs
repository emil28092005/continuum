use std::collections::BTreeSet;

use futures_util::{StreamExt, stream};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, patch, post},
};
use hmac::{Hmac, Mac};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use uuid::Uuid;

use crate::{
    ApiError, App, Result,
    auth::Session,
    event, git_import,
    intelligence::{self, Failure},
    opt, repository_context, sha, source_index,
    workspace::{Project, Role},
};

type Signature = Hmac<Sha256>;
const MAX_WEBHOOK_BYTES: usize = 25 * 1024 * 1024;
const MAX_PUSH_COMMITS: usize = 2048;
const CONTENTS_RESPONSE_BYTES: usize = 320 * 1024;
const DIRECT_FILE_BYTES: usize = 128 * 1024;
const ZERO_SHA: &str = "0000000000000000000000000000000000000000";

#[derive(Debug, sqlx::FromRow)]
struct Repo {
    id: Uuid,
    project_id: Uuid,
    full_name: String,
    branch: String,
    head: Option<String>,
    coverage: String,
    track_all: bool,
}

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/projects/{project}/repositories",
            get(repos).post(configure),
        )
        .route(
            "/projects/{project}/repositories/{repo}",
            patch(update_tracking),
        )
        .route("/projects/{project}/repositories/{repo}/hook", get(hook))
        .merge(git_import::routes())
        .route("/projects/{project}/commits", get(commits))
        .route("/projects/{project}/pushes", get(pushes))
        .route(
            "/projects/{project}/pushes/{push}/commits",
            get(push_commits),
        )
        .route(
            "/webhooks/github/{repo}",
            post(webhook).layer(DefaultBodyLimit::max(MAX_WEBHOOK_BYTES)),
        )
}

pub(crate) fn repo_name(value: &str) -> bool {
    fn valid(part: &str) -> bool {
        !matches!(part, "" | "." | "..")
            && part.len() <= 100
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    }
    value
        .split_once('/')
        .is_some_and(|(owner, repo)| valid(owner) && valid(repo))
}

fn integration_name(value: &str) -> Option<String> {
    let value = value.trim();
    if let Ok(url) = url::Url::parse(value) {
        if url.scheme() != "https"
            || url.host_str() != Some("github.com")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.port().is_some()
        {
            return None;
        }
        let name = url.path().trim_matches('/');
        return repo_name(name).then(|| name.to_ascii_lowercase());
    }
    repo_name(value).then(|| value.to_ascii_lowercase())
}

pub(crate) fn oid(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(crate) fn branch_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1024
        && value != "@"
        && !value.ends_with('.')
        && !value.contains("..")
        && !value.contains("@{")
        && !value.bytes().any(|byte| {
            byte.is_ascii_control()
                || matches!(byte, b' ' | b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
        })
        && value.split('/').all(|segment| {
            !segment.is_empty() && !segment.starts_with('.') && !segment.ends_with(".lock")
        })
}

fn repo_secret(app: &App, repo: Uuid) -> String {
    let mut mac = Signature::new_from_slice(app.config.github_secret.as_bytes())
        .expect("hmac accepts arbitrary key length");
    mac.update(b"continuum:github:");
    mac.update(repo.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn signed(secret: &str, body: &[u8]) -> String {
    let mut mac =
        Signature::new_from_slice(secret.as_bytes()).expect("hmac accepts arbitrary key length");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

fn valid_signature(secret: &str, body: &[u8], signature: &str) -> bool {
    let Some(token) = signature
        .strip_prefix("sha256=")
        .filter(|token| token.len() == 64)
    else {
        return false;
    };
    let Ok(bytes) = hex::decode(token) else {
        return false;
    };
    let mut mac =
        Signature::new_from_slice(secret.as_bytes()).expect("hmac accepts arbitrary key length");
    mac.update(body);
    mac.verify_slice(&bytes).is_ok()
}

async fn repos(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    Ok(Json(project_repositories(&mut db, project).await?))
}

#[derive(Deserialize)]
struct Integration {
    full_name: String,
    #[serde(flatten)]
    tracking: Tracking,
}

#[derive(Deserialize)]
struct Tracking {
    #[serde(default)]
    track_all: bool,
    branch: Option<String>,
}

impl Tracking {
    fn branch(&self) -> Result<&str> {
        if self.track_all {
            return Ok("");
        }
        self.branch
            .as_deref()
            .map(str::trim)
            .filter(|name| branch_name(name))
            .ok_or_else(|| ApiError::bad("Укажите имя ветки, например main."))
    }
}

fn config_info(app: &App, repo: Uuid, track_all: bool, branch: &str) -> Value {
    json!({"id":repo,"url":format!("{}/api/v1/webhooks/github/{repo}",app.config.origin),
        "secret":repo_secret(app,repo),"track_all":track_all,"branch":branch})
}

async fn configure(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
    Json(body): Json<Integration>,
) -> Result<(StatusCode, Json<Value>)> {
    let name = integration_name(&body.full_name).ok_or_else(|| {
        ApiError::bad("Укажите ссылку GitHub или имя репозитория в формате owner/name.")
    })?;
    let branch = body.tracking.branch()?;
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Admin).await?;
    Project::lock(&mut tx, project).await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO repositories(id,project_id,full_name,branch,track_all) VALUES($1,$2,$3,$4,$5)",
    )
    .bind(id)
    .bind(project)
    .bind(&name)
    .bind(branch)
    .bind(body.tracking.track_all)
    .execute(&mut *tx)
    .await?;
    git_import::queue(&mut tx, project, id, false).await?;
    event(
        &mut tx,
        project,
        Some(session.id),
        "git.connected",
        json!({"full_name":name,"branch":branch,"track_all":body.tracking.track_all}),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(config_info(&app, id, body.tracking.track_all, branch)),
    ))
}

async fn update_tracking(
    State(app): State<App>,
    Path((project, repo)): Path<(Uuid, Uuid)>,
    session: Session,
    Json(tracking): Json<Tracking>,
) -> Result<Json<Value>> {
    let branch = tracking.branch()?;
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Admin).await?;
    Project::lock(&mut tx, project).await?;
    // Keep the original branch as a fallback until GitHub reports the default.
    let branch = sqlx::query_scalar::<_, String>(
        "UPDATE repositories SET track_all=$3, branch=CASE WHEN $3 THEN branch ELSE $4 END,
          head=CASE WHEN $3 OR branch=$4 THEN head END,
          coverage=CASE WHEN $3 OR branch=$4 THEN coverage ELSE 'unknown' END
         WHERE project_id=$1 AND id=$2 RETURNING branch",
    )
    .bind(project)
    .bind(repo)
    .bind(tracking.track_all)
    .bind(branch)
    .fetch_one(&mut *tx)
    .await?;
    git_import::queue(&mut tx, project, repo, true).await?;
    tx.commit().await?;
    Ok(Json(config_info(&app, repo, tracking.track_all, &branch)))
}

async fn hook(
    State(app): State<App>,
    Path((project, repo)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Json<Value>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Admin).await?;
    let (track_all, branch) = sqlx::query_as::<_, (bool, String)>(
        "SELECT track_all,branch FROM repositories WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(repo)
    .fetch_one(&mut *db)
    .await?;
    Ok(Json(config_info(&app, repo, track_all, &branch)))
}

#[derive(Deserialize)]
struct CommitFilter {
    repository: Option<Uuid>,
    branch: Option<String>,
}

async fn commits(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    Query(filter): Query<CommitFilter>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let rows=sqlx::query_scalar(
        "SELECT to_jsonb(c) || jsonb_build_object('full_name',r.full_name,'branch',c.first_branch,
          'branches',ARRAY(SELECT b.branch FROM git_commit_branches b
            WHERE b.repository_id=c.repository_id AND b.sha=c.sha ORDER BY b.branch),
          'job_id',j.id,'job_status',j.status,'last_error',j.last_error,
          'tasks',coalesce((SELECT jsonb_agg(jsonb_build_object('id',t.id,'key',p.key || '-' || lpad(t.task_no::text,greatest(3,length(t.task_no::text)),'0'))
            ORDER BY t.task_no) FROM task_commits tc JOIN tasks t ON t.id=tc.task_id WHERE tc.commit_id=c.id AND NOT t.archived),'[]'::jsonb))
         FROM commits c JOIN repositories r ON r.id=c.repository_id JOIN projects p ON p.id=c.project_id
         LEFT JOIN jobs j ON j.kind='git_summary' AND j.input_id=c.id
         WHERE c.project_id=$1 AND ($2::uuid IS NULL OR c.repository_id=$2)
           AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM git_commit_branches b
                WHERE b.repository_id=c.repository_id AND b.sha=c.sha AND b.branch=$3))
         ORDER BY coalesce(c.committed_at,c.created_at) DESC,c.id DESC LIMIT 100",
    ).bind(project).bind(filter.repository).bind(filter.branch).fetch_all(&mut *db).await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct PushQuery {
    repository: Option<Uuid>,
    branch: Option<String>,
    before: Option<Uuid>,
}

async fn pushes(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    Query(query): Query<PushQuery>,
    session: Session,
) -> Result<Json<Value>> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Viewer).await?;
    let mut items = sqlx::query_scalar::<_, Value>(
        "SELECT to_jsonb(d)-'payload_hash'-'delivery_id' || jsonb_build_object('full_name',r.full_name,
          'commit_count',(SELECT count(*) FROM delivery_commits c
            WHERE c.repository_id=d.repository_id AND c.delivery_id=d.delivery_id))
         FROM deliveries d JOIN repositories r ON r.id=d.repository_id
         WHERE r.project_id=$1 AND ($2::uuid IS NULL OR r.id=$2) AND ($3::text IS NULL OR d.branch=$3)
           AND ($4::uuid IS NULL OR (d.received_at,d.id)<(
             SELECT old.received_at,old.id FROM deliveries old JOIN repositories repo ON repo.id=old.repository_id
             WHERE old.id=$4 AND repo.project_id=$1))
         ORDER BY d.received_at DESC,d.id DESC LIMIT 26",
    ).bind(project).bind(query.repository).bind(query.branch).bind(query.before).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let next = if items.len() > 25 {
        items.truncate(25);
        items.last().map(|item| item["id"].clone())
    } else {
        None
    };
    Ok(Json(json!({"items":items,"next":next})))
}

#[derive(Deserialize)]
struct CommitCursor {
    after: Option<i32>,
}

async fn push_commits(
    State(app): State<App>,
    Path((project, push)): Path<(Uuid, Uuid)>,
    Query(query): Query<CommitCursor>,
    session: Session,
) -> Result<Json<Value>> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Viewer).await?;
    let (repo, delivery) = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT d.repository_id,d.delivery_id FROM deliveries d JOIN repositories r ON r.id=d.repository_id
         WHERE r.project_id=$1 AND d.id=$2",
    ).bind(project).bind(push).fetch_one(&mut *tx).await?;
    let mut items = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('sha',c.sha,'title',split_part(c.message,E'\\n',1),'ordinal',dc.ordinal)
         FROM delivery_commits dc JOIN commits c ON c.repository_id=dc.repository_id AND c.sha=dc.sha
         WHERE dc.repository_id=$1 AND dc.delivery_id=$2 AND dc.ordinal>$3
         ORDER BY dc.ordinal LIMIT 26",
    ).bind(repo).bind(delivery).bind(query.after.unwrap_or_default()).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let next = if items.len() > 25 {
        items.truncate(25);
        items.last().map(|item| item["ordinal"].clone())
    } else {
        None
    };
    Ok(Json(json!({"items":items,"next":next})))
}

#[derive(Deserialize)]
struct InputRepo {
    full_name: String,
    default_branch: Option<String>,
}

#[derive(Deserialize, serde::Serialize)]
struct InputCommit {
    #[serde(rename(deserialize = "id", serialize = "sha"))]
    id: String,
    message: String,
}

#[derive(Deserialize)]
struct Push {
    repository: InputRepo,
    #[serde(rename = "ref")]
    reference: String,
    before: String,
    after: String,
    #[serde(default)]
    created: bool,
    #[serde(default)]
    deleted: bool,
    #[serde(default)]
    forced: bool,
    #[serde(default)]
    commits: Vec<InputCommit>,
    head_commit: Option<InputCommit>,
    size: Option<usize>,
}

async fn webhook(
    State(app): State<App>,
    Path(repo): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    };
    process_delivery(
        &app,
        repo,
        header("x-github-event"),
        header("x-github-delivery"),
        header("x-hub-signature-256"),
        &body,
    )
    .await
}

pub async fn fixture_delivery(
    app: &App,
    repo: Uuid,
    delivery: &str,
    body: &[u8],
) -> Result<StatusCode> {
    if !app.config.sample {
        return Err(ApiError::missing());
    }
    let signature = signed(&repo_secret(app, repo), body);
    process_delivery(app, repo, "push", delivery, &signature, body).await
}

async fn process_delivery(
    app: &App,
    repo: Uuid,
    kind: &str,
    delivery: &str,
    signature: &str,
    body: &[u8],
) -> Result<StatusCode> {
    if body.len() > MAX_WEBHOOK_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "webhook_size",
            "Слишком большая доставка webhook.",
        ));
    }
    if !valid_signature(&repo_secret(app, repo), body, signature) {
        return Err(ApiError::forbidden());
    }
    let result = process_verified_delivery(app, repo, kind, delivery, body).await;
    if matches!(kind, "ping" | "push")
        && !result
            .as_ref()
            .is_ok_and(|status| *status == StatusCode::ACCEPTED)
    {
        let issue = result.as_ref().err().map(|error| error.2.as_str());
        if let Err(error) = sqlx::query(
            "UPDATE repositories SET webhook_ok_at=CASE WHEN $2::text IS NULL THEN clock_timestamp() ELSE webhook_ok_at END,
             webhook_error=$2 WHERE id=$1",
        ).bind(repo).bind(issue).execute(&app.db).await {
            tracing::warn!(code=?error.as_database_error().and_then(|error| error.code()),"could not save webhook status");
        }
    }
    result
}

async fn process_verified_delivery(
    app: &App,
    repo: Uuid,
    kind: &str,
    delivery: &str,
    body: &[u8],
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    let project = sqlx::query_scalar::<_, Uuid>("SELECT project_id FROM repositories WHERE id=$1")
        .bind(repo)
        .fetch_one(&mut *tx)
        .await?;
    if kind != "push" {
        return Ok(StatusCode::NO_CONTENT);
    }
    if Uuid::parse_str(delivery).is_err() {
        return Err(ApiError::bad("Некорректный идентификатор доставки GitHub."));
    }
    let mut push: Push =
        serde_json::from_slice(body).map_err(|_| ApiError::bad("Некорректный payload push."))?;
    Project::lock(&mut tx, project).await?;
    let repo = sqlx::query_as::<_, Repo>(
        "SELECT id,project_id,full_name,branch,head,coverage,track_all FROM repositories WHERE id=$1",
    )
    .bind(repo)
    .fetch_one(&mut *tx)
    .await?;
    if !push
        .repository
        .full_name
        .eq_ignore_ascii_case(&repo.full_name)
    {
        return Err(ApiError::forbidden());
    }
    let Some(branch) = push.reference.strip_prefix("refs/heads/") else {
        return Ok(StatusCode::NO_CONTENT);
    };
    if !repo.track_all && branch != repo.branch {
        return Ok(StatusCode::NO_CONTENT);
    }
    if !branch_name(branch)
        || !oid(&push.before)
        || !oid(&push.after)
        || push
            .commits
            .iter()
            .chain(push.head_commit.iter())
            .any(|commit| {
                !oid(&commit.id) || commit.id == ZERO_SHA || commit.message.contains('\0')
            })
    {
        return Err(ApiError::bad("Некорректные данные push."));
    }
    let before = push.before.to_ascii_lowercase();
    let after = push.after.to_ascii_lowercase();
    let created = push.created || before == ZERO_SHA;
    let deleted = push.deleted || after == ZERO_SHA;
    if (created && deleted) || (created && before != ZERO_SHA) || (deleted && after != ZERO_SHA) {
        return Err(ApiError::bad("Некорректные границы push."));
    }
    let hash = sha(body);
    let insert = sqlx::query(
        "INSERT INTO deliveries(repository_id,delivery_id,payload_hash,branch,before_sha,after_sha,created,deleted,forced)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING",
    ).bind(repo.id).bind(delivery).bind(&hash).bind(branch).bind(&before).bind(&after)
        .bind(created).bind(deleted).bind(push.forced).execute(&mut *tx).await?.rows_affected();
    if insert == 0 {
        let known = sqlx::query_scalar::<_, String>(
            "SELECT payload_hash FROM deliveries WHERE repository_id=$1 AND delivery_id=$2",
        )
        .bind(repo.id)
        .bind(delivery)
        .fetch_one(&mut *tx)
        .await?;
        if known != hash {
            return Err(ApiError::conflict(
                "Доставка с таким ID уже сохранена с другим содержимым.",
            ));
        }
        return Ok(StatusCode::NO_CONTENT);
    }

    let truncated = push.commits.len() >= MAX_PUSH_COMMITS
        || push.size.is_some_and(|size| size > push.commits.len());
    push.commits.truncate(MAX_PUSH_COMMITS);
    if let Some(head) = push
        .head_commit
        .take()
        .filter(|head| head.id.eq_ignore_ascii_case(&after))
    {
        push.commits.push(head);
    }
    let head_saved = if deleted {
        true
    } else {
        store_push_commits(&mut tx, &repo, delivery, branch, &after, push.commits).await?
    };
    let previous = sqlx::query_as::<_, (Option<String>, String, bool)>(
        "SELECT head,coverage,deleted FROM repository_branches WHERE repository_id=$1 AND name=$2",
    )
    .bind(repo.id)
    .bind(branch)
    .fetch_optional(&mut *tx)
    .await?;
    let (old_head, old_coverage, was_deleted) = previous.unwrap_or_else(|| {
        if repo.branch == branch {
            let was_deleted = repo.head.is_none() && repo.coverage == "observed";
            (repo.head, repo.coverage, was_deleted)
        } else {
            (None, "unknown".into(), false)
        }
    });
    let continuous = old_head.as_deref().map_or(!was_deleted || created, |head| {
        head == before || head == after
    });
    let partial = !continuous || push.forced || truncated || !head_saved;
    let coverage = if partial || old_coverage == "partial" {
        "partial"
    } else {
        "observed"
    };
    let head = if continuous {
        (!deleted).then_some(after)
    } else {
        old_head
    };
    sqlx::query(
        "INSERT INTO repository_branches(repository_id,name,head,coverage,deleted,updated_at)
         VALUES($1,$2,$3,$4,$5,clock_timestamp())
         ON CONFLICT (repository_id,name) DO UPDATE SET head=excluded.head, coverage=excluded.coverage,
         deleted=excluded.deleted,updated_at=excluded.updated_at",
    ).bind(repo.id).bind(branch).bind(head).bind(coverage)
        .bind(if continuous { deleted } else { was_deleted })
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE deliveries SET partial=$3 WHERE repository_id=$1 AND delivery_id=$2")
        .bind(repo.id)
        .bind(delivery)
        .bind(partial)
        .execute(&mut *tx)
        .await?;
    let default = push
        .repository
        .default_branch
        .filter(|name| branch_name(name));
    sqlx::query(
        "UPDATE repositories SET default_branch=coalesce($2,default_branch),
                  webhook_ok_at=clock_timestamp(),webhook_error=NULL WHERE id=$1",
    )
    .bind(repo.id)
    .bind(default)
    .execute(&mut *tx)
    .await?;
    source_index::queue(&mut tx, repo.project_id, repo.id, true).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

async fn store_push_commits(
    db: &mut sqlx::PgConnection,
    repo: &Repo,
    delivery: &str,
    branch: &str,
    after: &str,
    mut commits: Vec<InputCommit>,
) -> Result<bool> {
    let mut seen = BTreeSet::new();
    commits.retain_mut(|commit| {
        commit.id.make_ascii_lowercase();
        if !seen.insert(commit.id.clone()) {
            return false;
        }
        commit.message = commit.message.chars().take(5000).collect();
        true
    });
    if !commits.is_empty() {
        let inserted = sqlx::query_as::<_, (Uuid, String)>(
            "WITH inserted AS (
               INSERT INTO commits(id,project_id,repository_id,sha,message,first_branch)
               SELECT gen_random_uuid(),$1,$2,item->>'sha',item->>'message',$3 FROM jsonb_array_elements($4) item
               ON CONFLICT DO NOTHING RETURNING id,sha,message
             ), queued AS (
               INSERT INTO jobs(id,project_id,kind,input_id)
               SELECT gen_random_uuid(),$1,'git_summary',id FROM (
                 SELECT id FROM inserted UNION ALL
                 SELECT c.id FROM commits c JOIN jsonb_array_elements($4) item ON item->>'sha'=c.sha
                 WHERE c.repository_id=$2
               ) received ON CONFLICT DO NOTHING
             ), logged AS (
               INSERT INTO events(id,project_id,kind,payload)
               SELECT gen_random_uuid(),$1,'git.commit_received',
                      jsonb_build_object('commit_id',id,'sha',sha,'branch',$3::text,'title',split_part(message,E'\\n',1))
               FROM inserted
             )
             SELECT id,message FROM inserted",
        ).bind(repo.project_id).bind(repo.id).bind(branch).bind(json!(commits)).fetch_all(&mut *db).await?;
        if !inserted.is_empty() {
            link_commit_tasks(db, repo.project_id, &inserted).await?;
        }
    }
    let mut hashes = commits
        .into_iter()
        .map(|commit| commit.id)
        .collect::<Vec<_>>();
    let head_saved = if seen.contains(after) {
        true
    } else {
        let known = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM commits WHERE repository_id=$1 AND sha=$2)",
        )
        .bind(repo.id)
        .bind(after)
        .fetch_one(&mut *db)
        .await?;
        if known {
            hashes.push(after.to_owned());
        }
        known
    };
    sqlx::query(
        "INSERT INTO delivery_commits(repository_id,delivery_id,sha,ordinal)
         SELECT $1,$2,sha,ordinal FROM unnest($3::text[]) WITH ORDINALITY AS c(sha,ordinal)",
    )
    .bind(repo.id)
    .bind(delivery)
    .bind(&hashes)
    .execute(db)
    .await?;
    Ok(head_saved)
}

pub(crate) async fn link_commit_tasks(
    db: &mut sqlx::PgConnection,
    project: Uuid,
    commits: &[(Uuid, String)],
) -> Result<()> {
    let key = sqlx::query_scalar::<_, String>("SELECT key FROM projects WHERE id=$1")
        .bind(project)
        .fetch_one(&mut *db)
        .await?;
    let pattern = Regex::new(&format!(r"\b{}-([0-9]{{1,10}})\b", regex::escape(&key)))
        .expect("escaped task key");
    let mut links = Vec::new();
    for (id, message) in commits {
        let numbers = BTreeSet::<i32>::from_iter(
            pattern
                .captures_iter(message)
                .filter_map(|capture| capture[1].parse().ok()),
        );
        links.extend(
            numbers
                .into_iter()
                .map(|number| json!({"commit_id":id,"task_no":number})),
        );
    }
    if !links.is_empty() {
        sqlx::query("INSERT INTO task_commits(project_id,task_id,commit_id)
          SELECT t.project_id,t.id,l.commit_id FROM jsonb_to_recordset($2) AS l(commit_id uuid, task_no integer)
          JOIN tasks t ON t.project_id=$1 AND t.task_no=l.task_no AND NOT t.archived ON CONFLICT DO NOTHING")
            .bind(project).bind(json!(links)).execute(db).await?;
    }
    Ok(())
}

pub struct Summary {
    pub text: String,
    pub mode: &'static str,
    pub coverage: &'static str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LlmSummary {
    summary: String,
    paths: Vec<String>,
}

pub async fn summarize(
    app: &App,
    project: Uuid,
    job: Uuid,
    commit: Uuid,
    manual: bool,
) -> std::result::Result<Summary, Failure> {
    let (name,hash,message,enabled)=sqlx::query_as::<_,(String,String,String,bool)>(
        "SELECT r.full_name,c.sha,c.message,p.ai_enabled FROM commits c JOIN repositories r ON r.id=c.repository_id
         JOIN projects p ON p.id=c.project_id WHERE c.project_id=$1 AND c.id=$2",
    ).bind(project).bind(commit).fetch_one(&app.db).await?;
    let fallback = || Summary {
        text: message
            .lines()
            .next()
            .unwrap_or("Коммит без сообщения")
            .chars()
            .take(500)
            .collect(),
        mode: "metadata",
        coverage: "metadata",
    };
    if manual || !enabled || !app.config.llm_ready() {
        return Ok(fallback());
    }
    if !repo_name(&name) || !oid(&hash) {
        return Err(Failure::permanent(
            "Репозиторий или SHA не прошёл проверку.",
        ));
    }
    let Some((patches, coverage)) = load_patches(app, project, &name, &hash).await? else {
        return Ok(fallback());
    };
    let output: LlmSummary = intelligence::live(
        app,
        project,
        job,
        "git-v1",
        intelligence::GIT_PROMPT,
        &json!({"files":patches}),
    )
    .await?;
    if output.summary.trim().is_empty()
        || output.summary.chars().count() > 900
        || output.paths.is_empty()
        || output.paths.len() > 12
        || output
            .paths
            .iter()
            .any(|path| !patches.iter().any(|patch| patch["path"] == *path))
    {
        return Err(Failure::invalid());
    }
    Ok(Summary {
        text: output.summary,
        mode: "deepseek",
        coverage,
    })
}

async fn load_patches(
    app: &App,
    project: Uuid,
    name: &str,
    hash: &str,
) -> std::result::Result<Option<(Vec<Value>, &'static str)>, Failure> {
    if app.config.sample && name == crate::fixture::REPOSITORY {
        return Ok(crate::fixture::patch(hash).map(|patch| {
            (
                vec![json!({"path":"Game/Construction.cs","patch":patch})],
                "fixture",
            )
        }));
    }
    let mut url = github_endpoint(app, name, &["commits", hash]);
    url.query_pairs_mut().append_pair("per_page", "30");
    let request = github_get(app, project, name, url);
    let mut response = request
        .send()
        .await
        .map_err(|_| Failure::retry("GitHub временно недоступен."))?;
    let status = response.status();
    if status.as_u16() == 429
        || status.is_server_error()
        || response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|value| value == "0")
    {
        return Err(Failure {
            message: "GitHub временно ограничил доступ к diff.",
            retry_after: Some(20),
        });
    }
    if !status.is_success() {
        return Ok(None);
    }
    let mut partial = response.headers().get("link").is_some_and(|value| {
        value
            .to_str()
            .is_ok_and(|value| value.contains("rel=\"next\""))
    });
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Failure::retry("Ответ GitHub прервался."))?
    {
        if bytes.len() + chunk.len() > 512 * 1024 {
            return Ok(None);
        }
        bytes.extend(chunk);
    }
    let data: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Failure::retry("GitHub вернул некорректный ответ."))?;
    let Some(files) = data["files"].as_array() else {
        return Ok(None);
    };
    let mut patches = Vec::new();
    let mut size = 0;
    for file in files {
        let Some((path, patch)) = file["filename"].as_str().zip(file["patch"].as_str()) else {
            partial = true;
            continue;
        };
        let lower = path.to_ascii_lowercase();
        if path.len() > 240
            || patch.len() > 4500
            || size + path.len() + patch.len() > 14_000
            || patches.len() >= 12
            || [
                ".env",
                "secret",
                "credential",
                "id_rsa",
                "id_ed25519",
                "token",
            ]
            .iter()
            .any(|marker| lower.contains(marker))
            || [".key", ".pem", ".p12", ".pfx"]
                .iter()
                .any(|extension| lower.ends_with(extension))
            || intelligence::looks_sensitive(patch)
        {
            partial = true;
            continue;
        }
        size += path.len() + patch.len();
        patches.push(json!({"path":path,"patch":patch}));
    }
    Ok((!patches.is_empty()).then_some((patches, if partial { "partial" } else { "patches" })))
}

pub async fn project_repositories(
    db: &mut sqlx::PgConnection,
    project: Uuid,
) -> Result<Vec<Value>> {
    Ok(sqlx::query_scalar(
        "SELECT to_jsonb(r) || jsonb_build_object('branch_count',(
           SELECT count(*) FROM (
             SELECT b.name FROM repository_branches b WHERE b.repository_id=r.id AND NOT b.deleted
             UNION
             SELECT i.branch FROM repository_code_branches i WHERE i.repository_id=r.id AND NOT EXISTS (
               SELECT 1 FROM repository_branches b WHERE b.repository_id=r.id AND b.name=i.branch AND b.deleted)
           ) visible WHERE r.track_all OR visible.name=r.branch
         ),'last_import_at',repo.last_import_at,'import_note',repo.import_note,
          'import_status',job.status,'import_error',job.last_error,
          'index_status',idx_job.status,'index_error',idx_job.last_error,'indexed_at',idx.indexed_at,
          'indexed_branch',idx.branch,'indexed_head',idx.head,'indexed_files',idx.indexed_files,
          'indexed_branch_count',counts.branches,'skipped_source_files',counts.skipped,
          'webhook_ok_at',repo.webhook_ok_at,'webhook_error',repo.webhook_error)
         FROM git_repository_state r JOIN repositories repo ON repo.id=r.id
         LEFT JOIN jobs job ON job.input_id=r.id AND job.kind='git_import'
         LEFT JOIN jobs idx_job ON idx_job.input_id=r.id AND idx_job.kind='source_index'
         LEFT JOIN LATERAL (
            SELECT b.branch,b.head,b.indexed_files,b.indexed_at
            FROM repository_code_branches b WHERE b.repository_id=r.id AND (r.track_all OR b.branch=r.branch)
            ORDER BY (b.branch=r.branch) DESC,b.committed_at DESC NULLS LAST,b.branch LIMIT 1
         ) idx ON true
         LEFT JOIN LATERAL (
            SELECT count(*) AS branches,coalesce(sum(b.skipped_files),0) AS skipped
            FROM repository_code_branches b WHERE b.repository_id=r.id AND (r.track_all OR b.branch=r.branch)
         ) counts ON true
         WHERE r.project_id=$1 ORDER BY r.full_name,r.branch LIMIT 50",
    )
    .bind(project)
    .fetch_all(db)
    .await?)
}

pub fn file_path(path: &str, allow_empty: bool) -> Result<&str> {
    validate_file_path(path.trim(), allow_empty)
}

fn validate_file_path(path: &str, allow_empty: bool) -> Result<&str> {
    if path.is_empty() && allow_empty {
        return Ok(path);
    }
    if path.is_empty()
        || path.len() > 320
        || path.split('/').any(|part| {
            let lower = part.to_ascii_lowercase();
            part.is_empty()
                || matches!(part, "." | "..")
                || part
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\\' | '?' | '#'))
                || [
                    ".env",
                    ".git",
                    "secret",
                    "credential",
                    "id_rsa",
                    "id_ed25519",
                    "token",
                ]
                .iter()
                .any(|item| lower.contains(item))
                || [".pem", ".key", ".p12", ".pfx"]
                    .iter()
                    .any(|item| lower.ends_with(item))
        })
    {
        return Err(ApiError::bad(
            "Укажите допустимый путь к файлу внутри репозитория.",
        ));
    }
    Ok(path)
}

async fn read_repository(app: &App, project: Uuid, id: Uuid) -> Result<Repo> {
    let repo = sqlx::query_as::<_, Repo>(
        "SELECT * FROM git_repository_state WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(id)
    .fetch_one(&app.db)
    .await?;
    if !repo_name(&repo.full_name) {
        return Err(ApiError::missing());
    }
    Ok(repo)
}

async fn contents(app: &App, repo: &Repo, path: &str, reference: &str) -> Result<Value> {
    contents_with_limit(app, repo, path, reference, CONTENTS_RESPONSE_BYTES).await
}

async fn contents_with_limit(
    app: &App,
    repo: &Repo,
    path: &str,
    reference: &str,
    response_limit: usize,
) -> Result<Value> {
    if app.config.sample && repo.full_name == crate::fixture::REPOSITORY {
        let snippet = "public void Build(Module module) {\n    crew.Reserve(2);\n    inventory.ConsumeAlloy(10);\n    scheduler.Schedule(module, GameHours(12));\n}";
        if path == "Game/Construction.cs" {
            use base64::Engine;
            return Ok(
                json!({"type":"file","encoding":"base64","size":snippet.len(),
                "sha":sha(snippet),"content":base64::engine::general_purpose::STANDARD.encode(snippet)}),
            );
        }
        let items = match path {
            "" => json!([{"type":"dir","path":"Game","size":0}]),
            "Game" => json!([{"type":"file","path":"Game/Construction.cs","size":snippet.len()}]),
            _ => return Err(ApiError::missing()),
        };
        return Ok(items);
    }
    let mut url = github_endpoint(app, &repo.full_name, &["contents"]);
    if !path.is_empty() {
        url.path_segments_mut()
            .expect("fixed hierarchical URL")
            .extend(path.split('/'));
    }
    if !reference.is_empty() {
        url.query_pairs_mut().append_pair("ref", reference);
    }
    let request = github_get(app, repo.project_id, &repo.full_name, url);
    let unavailable = || {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "github_read",
            "GitHub пока не отдал содержимое репозитория.",
        )
    };
    let mut response = request.send().await.map_err(|_| unavailable())?;
    if response.status() == StatusCode::NOT_FOUND {
        return Err(ApiError::missing());
    }
    if !response.status().is_success() {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + chunk.len() > response_limit {
            return Err(ApiError::bad(
                "Каталог слишком большой. Уточните путь внутри репозитория.",
            ));
        }
        bytes.extend(chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| unavailable())
}

pub(crate) fn github_endpoint(app: &App, name: &str, suffix: &[&str]) -> url::Url {
    let mut url = app.config.github_api.clone();
    url.path_segments_mut()
        .expect("fixed GitHub API origin")
        .push("repos")
        .extend(name.split('/'))
        .extend(suffix);
    url
}

pub(crate) fn github_get(
    app: &App,
    project: Uuid,
    name: &str,
    url: url::Url,
) -> reqwest::RequestBuilder {
    let request = app
        .http
        .get(url)
        .header("accept", "application/vnd.github+json");
    let token_project =
        opt("GITHUB_TOKEN_PROJECT_ID").and_then(|value| Uuid::parse_str(&value).ok());
    if let Some(token) = &app.config.github_token
        && token_project == Some(project)
        && opt("GITHUB_TOKEN_REPOSITORY").is_some_and(|allowed| allowed.eq_ignore_ascii_case(name))
    {
        request.bearer_auth(token)
    } else {
        request
    }
}

pub async fn list_files(
    app: &App,
    project: Uuid,
    repository: Uuid,
    path: &str,
) -> Result<Vec<Value>> {
    let path = file_path(path, true)?;
    let repo = read_repository(app, project, repository).await?;
    let data = contents(
        app,
        &repo,
        path,
        repo.head.as_deref().unwrap_or(&repo.branch),
    )
    .await?;
    let items = data
        .as_array()
        .ok_or_else(|| ApiError::bad("Укажите путь к каталогу."))?;
    Ok(items
        .iter()
        .filter(|item| {
            matches!(item["type"].as_str(), Some("dir" | "file"))
                && item["path"]
                    .as_str()
                    .is_some_and(|path| file_path(path, false).is_ok())
        })
        .take(100)
        .map(|item| json!({"path":item["path"],"type":item["type"],"size":item["size"]}))
        .collect())
}

fn project_log_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    ["md", "txt", "markdown"]
        .iter()
        .any(|item| extension.eq_ignore_ascii_case(item))
        && stem
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric())
            .collect::<String>()
            .eq_ignore_ascii_case("projectlog")
}

async fn log_on_ref(
    app: &App,
    repo: &Repo,
    branch: &str,
    reference: &str,
) -> Option<crate::sources::Source> {
    let root = contents(app, repo, "", reference).await.ok()?;
    let items = root.as_array()?;
    let find_log = |entries: &[Value]| {
        entries
            .iter()
            .filter(|item| item["type"] == "file")
            .filter_map(|item| item["path"].as_str())
            .find(|path| project_log_path(path) && file_path(path, false).is_ok())
            .map(str::to_owned)
    };
    let mut path = find_log(items);
    if path.is_none() {
        for directory in items
            .iter()
            .filter(|item| item["type"] == "dir")
            .filter_map(|item| item["path"].as_str())
            .filter(|path| matches!(path.to_ascii_lowercase().as_str(), "docs" | "documentation"))
        {
            if let Ok(value) = contents(app, repo, directory, reference).await
                && let Some(entries) = value.as_array()
                && let Some(found) = find_log(entries)
            {
                path = Some(found);
                break;
            }
        }
    }
    let path = path?;
    let mut source = read_text_source(app, repo, &path, reference, DIRECT_FILE_BYTES)
        .await
        .ok()?;
    source.title = format!("{path} · {} · {branch}", repo.full_name);
    source.kind = "project_log".into();
    Some(source)
}

pub async fn project_log(
    app: &App,
    project: Uuid,
    repository: Uuid,
    question: &str,
) -> Option<crate::sources::Source> {
    use std::{collections::BTreeMap, time::Duration};

    let repo = read_repository(app, project, repository).await.ok()?;
    if app.config.sample && repo.full_name == crate::fixture::REPOSITORY {
        return None;
    }
    let mut observed = sqlx::query_as::<_, (String, String)>(
        "SELECT b.name,b.head FROM repository_branches b
         LEFT JOIN commits c ON c.repository_id=b.repository_id AND c.sha=b.head
         WHERE b.repository_id=$1 AND NOT b.deleted AND b.head IS NOT NULL AND ($2 OR b.name=$3)
         ORDER BY c.committed_at DESC NULLS LAST,(b.name=$3) DESC,b.updated_at DESC,b.name LIMIT 50",
    )
    .bind(repository).bind(repo.track_all).bind(&repo.branch).fetch_all(&app.db).await.ok()?;
    if !repo.branch.is_empty() && !observed.iter().any(|(branch, _)| branch == &repo.branch) {
        observed.push((
            repo.branch.clone(),
            repo.head.clone().unwrap_or_else(|| repo.branch.clone()),
        ));
    }
    // Resolve current heads even when a repository has not configured a push webhook.
    let mut url = github_endpoint(app, &repo.full_name, &["branches"]);
    url.query_pairs_mut()
        .append_pair("per_page", "100")
        .append_pair("page", "1");
    if let Ok(Ok((remote, more))) = tokio::time::timeout(
        Duration::from_millis(2400),
        git_import::read::<Vec<git_import::RemoteBranch>>(app, project, &repo.full_name, url),
    )
    .await
    {
        let mut refs = remote
            .into_iter()
            .filter_map(|item| {
                let sha = item.commit.sha;
                (branch_name(&item.name)
                    && oid(&sha)
                    && (repo.track_all || item.name == repo.branch))
                    .then_some((item.name, sha))
            })
            .collect::<BTreeMap<_, _>>();
        let mut changed = Vec::new();
        observed.retain_mut(|(branch, head)| match refs.remove(branch) {
            Some(sha) if sha != *head => {
                changed.push((branch.clone(), sha));
                false
            }
            Some(_) => true,
            None => more || branch == &repo.branch,
        });
        changed.extend(refs);
        changed.extend(observed);
        observed = changed;
    }

    let named_branch = observed
        .iter()
        .any(|(branch, _)| names_branch(question, branch));
    let mut seen = BTreeSet::new();
    let candidates = observed
        .into_iter()
        .filter(|(branch, _)| !named_branch || names_branch(question, branch))
        .filter(|(_, head)| seen.insert(head.clone()))
        .take(12);
    let mut logs = stream::iter(candidates.map(|(branch, head)| {
        let repo = &repo;
        async move { log_on_ref(app, repo, &branch, &head).await }
    }))
    .buffered(4);
    while let Some(log) = logs.next().await {
        if log.is_some() {
            return log;
        }
    }
    None
}

pub(crate) fn names_branch(question: &str, branch: &str) -> bool {
    question.split_whitespace().any(|word| {
        word.trim_matches(|ch| matches!(ch, '`' | '\'' | '"' | ',' | ')' | '(' | '?' | '!' | ':'))
            == branch
    })
}

pub async fn repository_file(
    app: &App,
    project: Uuid,
    repository: Uuid,
    path: &str,
) -> Result<crate::sources::Source> {
    let mut source = repository_file_source(app, project, repository, path, None).await?;
    if let Some((end, _)) = source.text.char_indices().nth(6500) {
        source.text.truncate(end);
        source.truncated = true;
    }
    Ok(source)
}

pub(crate) async fn repository_file_source(
    app: &App,
    project: Uuid,
    repository: Uuid,
    path: &str,
    commit: Option<&str>,
) -> Result<crate::sources::Source> {
    let validated = file_path(path, false)?;
    let repo = read_repository(app, project, repository).await?;
    if let Some(commit) = commit {
        let path = validate_file_path(path, false)?;
        if !oid(commit) {
            return Err(ApiError::bad("Укажите полный SHA коммита GitHub."));
        }
        let commit = commit.to_ascii_lowercase();
        if let Some((blob, text)) =
            repository_context::pinned_file(&app.db, project, repository, &commit, path).await?
        {
            return Ok(repository_source(app, &repo, path, &commit, &blob, text));
        }
        return read_text_source(app, &repo, path, &commit, source_index::MAX_FILE_BYTES).await;
    }
    let reference = repo.head.as_deref().unwrap_or(&repo.branch);
    read_text_source(app, &repo, validated, reference, DIRECT_FILE_BYTES).await
}

async fn read_text_source(
    app: &App,
    repo: &Repo,
    path: &str,
    reference: &str,
    max_file_bytes: usize,
) -> Result<crate::sources::Source> {
    use base64::Engine;

    let file = contents_with_limit(
        app,
        repo,
        path,
        reference,
        CONTENTS_RESPONSE_BYTES.max(max_file_bytes * 2),
    )
    .await?;
    let size_error = || {
        ApiError::bad(format!(
            "Выберите текстовый файл до {} КиБ.",
            max_file_bytes / 1024
        ))
    };
    if file["type"] != "file"
        || file["encoding"] != "base64"
        || file["size"]
            .as_u64()
            .is_none_or(|size| size > max_file_bytes as u64)
    {
        return Err(size_error());
    }
    let encoded = file["content"].as_str().ok_or_else(ApiError::missing)?;
    let encoded = encoded
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect::<String>();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| ApiError::bad("GitHub вернул неподдерживаемый файл."))?;
    if bytes.len() > max_file_bytes {
        return Err(size_error());
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| ApiError::bad("Для контекста нужен текстовый файл в UTF-8."))?;
    if text.contains('\0') || intelligence::looks_sensitive(&text) {
        return Err(ApiError::bad(
            "Файл содержит бинарные данные или признаки секрета.",
        ));
    }
    Ok(repository_source(
        app,
        repo,
        path,
        reference,
        file["sha"].as_str().unwrap_or_default(),
        text,
    ))
}

fn repository_source(
    app: &App,
    repo: &Repo,
    path: &str,
    reference: &str,
    blob: &str,
    text: String,
) -> crate::sources::Source {
    let mut href = url::Url::parse("https://github.com/").expect("fixed GitHub origin");
    {
        let mut segments = href.path_segments_mut().expect("fixed hierarchical URL");
        segments.extend(repo.full_name.split('/'));
        if !reference.is_empty() {
            segments
                .push("blob")
                .push(reference)
                .extend(path.split('/'));
        }
    }
    let fingerprint = blob.get(..8).unwrap_or_default();
    crate::sources::Source {
        kind: "repository_file".into(),
        title: format!("{} · {path} @{fingerprint}", repo.full_name),
        href: if app.config.sample && repo.full_name == crate::fixture::REPOSITORY {
            "#git".into()
        } else {
            href.into()
        },
        text,
        truncated: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signs_raw_bytes() {
        let body = br#"{"ok":true}"#;
        let signature = signed("测试", body);
        assert!(valid_signature("测试", body, &signature));
        assert!(!valid_signature("different", body, &signature));
        assert!(!valid_signature("测试", br#"{"ok": true}"#, &signature));
    }

    #[test]
    fn only_plain_repo_names_are_accepted() {
        assert!(repo_name("valid_Org/my-repo"));
        assert!(!repo_name("../repo"));
        assert!(!repo_name("org/repo#query"));
        assert_eq!(
            integration_name("https://github.com/Org/Repo/").as_deref(),
            Some("org/repo")
        );
        assert!(integration_name("https://github.com/Org/Repo/issues").is_none());
        assert!(integration_name("https://example.com/Org/Repo").is_none());
    }
}
