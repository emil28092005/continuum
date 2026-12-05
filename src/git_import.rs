use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::PgConnection;
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use crate::{
    App, Result,
    auth::Session,
    event, git,
    intelligence::Failure,
    workspace::{Project, Role},
};

const RECENT_COMMITS: usize = 20;
const MAX_HISTORY_REQUESTS: usize = 40;
const BRANCH_PAGE: usize = 100;
const MAX_RESPONSE: usize = 1_500_000;

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/projects/{project}/repositories/{repo}/import",
            post(start),
        )
        .route(
            "/projects/{project}/repositories/{repo}/branches",
            get(branches),
        )
}

pub(crate) async fn queue(
    db: &mut PgConnection,
    project: Uuid,
    repo: Uuid,
    tracking_changed: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO jobs(id,project_id,kind,input_id) VALUES($1,$2,'git_import',$3)
         ON CONFLICT(kind,input_id) DO UPDATE SET status='queued',run_at=now(),attempts=0,last_error=NULL,
           lease_token=NULL,lease_until=NULL
         WHERE $4 OR jobs.status IN ('failed','succeeded')",
    ).bind(Uuid::new_v4()).bind(project).bind(repo).bind(tracking_changed).execute(&mut *db).await?;
    crate::source_index::queue(db, project, repo, tracking_changed).await
}

async fn start(
    State(app): State<App>,
    Path((project, repo)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Admin).await?;
    Project::lock(&mut tx, project).await?;
    sqlx::query("SELECT id FROM repositories WHERE project_id=$1 AND id=$2")
        .bind(project)
        .bind(repo)
        .fetch_one(&mut *tx)
        .await?;
    queue(&mut tx, project, repo, false).await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
struct BranchQuery {
    after: Option<String>,
}

async fn branches(
    State(app): State<App>,
    Path((project, repo)): Path<(Uuid, Uuid)>,
    Query(query): Query<BranchQuery>,
    session: Session,
) -> Result<Json<Value>> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Viewer).await?;
    let (main, all) = sqlx::query_as::<_, (String, bool)>(
        "SELECT branch,track_all FROM git_repository_state WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(repo)
    .fetch_one(&mut *tx)
    .await?;
    let mut items = sqlx::query_scalar::<_, Value>(
        "WITH observed AS (SELECT name,head,coverage,deleted FROM repository_branches WHERE repository_id=$1),
              indexed AS (SELECT branch,head,indexed_files FROM repository_code_branches WHERE repository_id=$1),
              available AS (
                SELECT coalesce(o.name,i.branch) AS name,coalesce(o.head,i.head) AS head,
                  coalesce(o.coverage,'unknown') AS coverage,i.head AS indexed_head,i.indexed_files
                FROM observed o FULL JOIN indexed i ON i.branch=o.name WHERE o.deleted IS DISTINCT FROM true
              )
         SELECT jsonb_build_object('name',name,'head',head,'primary',name=$3,'coverage',coverage,
              'indexed_head',indexed_head,'indexed_files',indexed_files)
         FROM available WHERE ($4 OR name=$3) AND ($2::text IS NULL OR name>$2) ORDER BY name LIMIT 31",
    )
    .bind(repo)
    .bind(query.after)
    .bind(main)
    .bind(all)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let next = if items.len() > 30 {
        items.truncate(30);
        items.last().map(|branch| branch["name"].clone())
    } else {
        None
    };
    Ok(Json(json!({"items":items,"next":next})))
}

#[derive(Deserialize)]
struct RemoteRepository {
    default_branch: String,
}

#[derive(Deserialize)]
pub(crate) struct Ref {
    pub(crate) sha: String,
}

#[derive(Deserialize)]
pub(crate) struct RemoteBranch {
    pub(crate) name: String,
    pub(crate) commit: Ref,
}

#[derive(Deserialize)]
struct RemoteCommit {
    sha: String,
    commit: CommitData,
}

#[derive(Deserialize)]
struct CommitData {
    message: String,
    committer: Option<CommitTime>,
}

#[derive(Deserialize)]
struct CommitTime {
    date: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct ImportedBranch {
    name: String,
    head: String,
    history_head: Option<String>,
    hashes: Vec<String>,
}

#[derive(Serialize)]
struct ImportedCommit {
    branch: String,
    sha: String,
    message: String,
    committed_at: Option<DateTime<Utc>>,
}

pub struct Snapshot {
    default_branch: String,
    started_at: DateTime<Utc>,
    branches: Vec<ImportedBranch>,
    commits: BTreeMap<String, ImportedCommit>,
    pub(crate) note: Option<&'static str>,
    pub(crate) retry_after: Option<i64>,
    pub(crate) more_commits: bool,
}

pub async fn fetch(app: &App, project: Uuid, repo: Uuid) -> std::result::Result<Snapshot, Failure> {
    let (name, track_all, configured, started_at) = sqlx::query_as::<_, (String,bool,String,DateTime<Utc>)>(
        "SELECT full_name,track_all,branch,clock_timestamp() FROM repositories WHERE project_id=$1 AND id=$2",
    ).bind(project).bind(repo).fetch_one(&app.db).await?;
    if !git::repo_name(&name) {
        return Err(Failure::permanent(
            "Проверьте имя подключённого репозитория GitHub.",
        ));
    }

    let deadline = Instant::now() + Duration::from_secs(52);
    let url = git::github_endpoint(app, &name, &[]);
    let (metadata, _) = timeout_at(deadline, read::<RemoteRepository>(app, project, &name, url))
        .await
        .map_err(|_| timed_out())??;
    if !git::branch_name(&metadata.default_branch) {
        return Err(invalid_response());
    }
    let mut snapshot = Snapshot {
        default_branch: metadata.default_branch,
        started_at,
        branches: Vec::new(),
        commits: BTreeMap::new(),
        note: None,
        retry_after: None,
        more_commits: false,
    };
    let mut known = sqlx::query_as::<_, (String, String)>(
        "SELECT name,history_head FROM repository_branches WHERE repository_id=$1 AND history_head IS NOT NULL",
    ).bind(repo).fetch_all(&app.db).await?.into_iter().collect::<BTreeMap<_,_>>();
    let mut names = BTreeSet::new();
    for page in 1..=100 {
        let mut url = git::github_endpoint(app, &name, &["branches"]);
        url.query_pairs_mut()
            .append_pair("per_page", &BRANCH_PAGE.to_string())
            .append_pair("page", &page.to_string());
        let result = timeout_at(
            deadline,
            read::<Vec<RemoteBranch>>(app, project, &name, url),
        )
        .await;
        let (refs, more) = match result.unwrap_or_else(|_| Err(timed_out())) {
            Ok(data) => data,
            Err(error) if names.is_empty() => return Err(error),
            Err(error) => {
                snapshot.note = Some(error.message);
                snapshot.retry_after = error.retry_after;
                break;
            }
        };
        for branch in refs {
            if track_all || branch.name == configured {
                let mut head = branch.commit.sha;
                head.make_ascii_lowercase();
                if !git::branch_name(&branch.name)
                    || !git::oid(&head)
                    || head.bytes().all(|byte| byte == b'0')
                {
                    return Err(invalid_response());
                }
                if names.insert(branch.name.clone()) {
                    let history_head = known.remove(&branch.name).filter(|sha| sha == &head);
                    snapshot.branches.push(ImportedBranch {
                        name: branch.name,
                        head,
                        history_head,
                        hashes: Vec::new(),
                    });
                }
            }
        }
        if !more || (!track_all && !snapshot.branches.is_empty()) {
            break;
        }
        if page == 100 {
            snapshot.note = Some("Список веток превышает предел одного импорта.");
        }
    }
    if !track_all && snapshot.branches.is_empty() {
        snapshot.note = Some("Выбранная ветка пока отсутствует в GitHub.");
    }

    let mut by_head = BTreeMap::<String, Vec<RemoteCommit>>::new();
    let mut completed = 0;
    snapshot
        .branches
        .sort_by_key(|branch| branch.name != snapshot.default_branch);
    for branch in &mut snapshot.branches {
        if branch.history_head.is_some() {
            continue;
        }
        if !by_head.contains_key(&branch.head) {
            if by_head.len() >= MAX_HISTORY_REQUESTS {
                snapshot
                    .note
                    .get_or_insert("Загружаются коммиты остальных веток.");
                snapshot.more_commits = completed > 0 && snapshot.retry_after.is_none();
                break;
            }
            let mut url = git::github_endpoint(app, &name, &["commits"]);
            url.query_pairs_mut()
                .append_pair("sha", &branch.head)
                .append_pair("per_page", &RECENT_COMMITS.to_string());
            let result = timeout_at(
                deadline,
                read::<Vec<RemoteCommit>>(app, project, &name, url),
            )
            .await;
            let (mut commits, _) = match result.unwrap_or_else(|_| Err(timed_out())) {
                Ok(data) => data,
                Err(error) => {
                    snapshot.note.get_or_insert(error.message);
                    if error.retry_after.is_some() {
                        snapshot.retry_after = error.retry_after;
                        break;
                    }
                    by_head.insert(branch.head.clone(), Vec::new());
                    continue;
                }
            };
            commits.truncate(RECENT_COMMITS);
            for commit in &mut commits {
                commit.commit.message = commit.commit.message.chars().take(5000).collect();
            }
            by_head.insert(branch.head.clone(), commits);
        }
        let mut head_included = false;
        for commit in by_head
            .get(&branch.head)
            .into_iter()
            .flatten()
            .take(RECENT_COMMITS)
        {
            let sha = commit.sha.to_ascii_lowercase();
            if !git::oid(&sha)
                || sha.bytes().all(|byte| byte == b'0')
                || commit.commit.message.contains('\0')
            {
                continue;
            }
            head_included |= sha == branch.head;
            branch.hashes.push(sha.clone());
            snapshot
                .commits
                .entry(sha.clone())
                .or_insert_with(|| ImportedCommit {
                    branch: branch.name.clone(),
                    sha,
                    message: commit.commit.message.clone(),
                    committed_at: commit
                        .commit
                        .committer
                        .as_ref()
                        .and_then(|committer| committer.date),
                });
        }
        if head_included {
            branch.history_head = Some(branch.head.clone());
            completed += 1;
        } else {
            snapshot
                .note
                .get_or_insert("GitHub вернул неполную историю некоторых веток.");
        }
    }
    Ok(snapshot)
}

fn timed_out() -> Failure {
    Failure::retry("GitHub не ответил вовремя. Импорт можно повторить.")
}

fn invalid_response() -> Failure {
    Failure::permanent("GitHub вернул неполные данные. Повторите импорт.")
}

pub(crate) async fn read<T: DeserializeOwned>(
    app: &App,
    project: Uuid,
    name: &str,
    url: url::Url,
) -> std::result::Result<(T, bool), Failure> {
    read_limited(app, project, name, url, MAX_RESPONSE).await
}

pub(crate) async fn read_limited<T: DeserializeOwned>(
    app: &App,
    project: Uuid,
    name: &str,
    url: url::Url,
    max_response: usize,
) -> std::result::Result<(T, bool), Failure> {
    let mut response = git::github_get(app, project, name, url)
        .send()
        .await
        .map_err(|_| timed_out())?;
    let status = response.status();
    let headers = response.headers();
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let limit_remaining = header("x-ratelimit-remaining");
    let retry_after = header("retry-after").and_then(|value| value.parse::<i64>().ok());
    if status.as_u16() == 429
        || (status.as_u16() == 403 && (limit_remaining == Some("0") || retry_after.is_some()))
    {
        let reset = header("x-ratelimit-reset")
            .and_then(|value| value.parse::<i64>().ok())
            .map(|epoch| epoch.saturating_sub(Utc::now().timestamp()));
        return Err(Failure {
            message: "GitHub временно ограничил запросы на чтение.",
            retry_after: Some(retry_after.or(reset).unwrap_or(60).clamp(1, 3600)),
        });
    }
    if status.is_server_error() {
        return Err(Failure::retry("GitHub временно недоступен."));
    }
    if matches!(status.as_u16(), 401 | 403 | 404) {
        return Err(Failure::permanent(
            "Репозиторий или ветка недоступны. Проверьте ссылку и токен GitHub с правом чтения.",
        ));
    }
    if !status.is_success() {
        return Err(invalid_response());
    }
    // Use the header as a continuation marker and build each request on the configured origin.
    let more = header("link")
        .is_some_and(|links| links.split(',').any(|link| link.contains("rel=\"next\"")));
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| timed_out())? {
        if bytes.len() + chunk.len() > max_response {
            return Err(invalid_response());
        }
        bytes.extend(chunk);
    }
    Ok((
        serde_json::from_slice(&bytes).map_err(|_| invalid_response())?,
        more,
    ))
}

pub async fn store(
    db: &mut PgConnection,
    project: Uuid,
    repo: Uuid,
    snapshot: Snapshot,
) -> Result<()> {
    let branches = json!(snapshot.branches);
    sqlx::query(
        "INSERT INTO repository_branches(repository_id,name,head,coverage,deleted,history_head)
         SELECT $1,b.name,b.head,'imported',false,b.history_head
         FROM jsonb_to_recordset($2) AS b(name text,head text,history_head text)
         ON CONFLICT (repository_id,name) DO UPDATE SET
           head=CASE WHEN repository_branches.updated_at<$3 THEN excluded.head ELSE repository_branches.head END,
           coverage=CASE WHEN repository_branches.updated_at<$3
                         AND repository_branches.head IS DISTINCT FROM excluded.head
                         THEN 'imported' ELSE repository_branches.coverage END,
           deleted=CASE WHEN repository_branches.updated_at<$3 THEN false ELSE repository_branches.deleted END,
           updated_at=greatest(repository_branches.updated_at,$3),
           history_head=coalesce(excluded.history_head,repository_branches.history_head)",
    ).bind(repo).bind(&branches).bind(snapshot.started_at).execute(&mut *db).await?;

    let commits = json!(snapshot.commits.into_values().collect::<Vec<_>>());
    let inserted = sqlx::query_as::<_, (Uuid, String)>(
        "INSERT INTO commits(id,project_id,repository_id,sha,message,first_branch,committed_at,summary_mode)
         SELECT gen_random_uuid(),$1,$2,sha,message,branch,committed_at,'metadata'
         FROM jsonb_to_recordset($3) AS c(sha text,message text,branch text,committed_at timestamptz)
         ON CONFLICT(repository_id,sha) DO NOTHING RETURNING id,message",
    ).bind(project).bind(repo).bind(&commits).fetch_all(&mut *db).await?;
    if !inserted.is_empty() {
        git::link_commit_tasks(db, project, &inserted).await?;
    }
    sqlx::query(
        "UPDATE commits c SET committed_at=i.committed_at FROM jsonb_to_recordset($2) AS i(sha text, committed_at timestamptz)
         WHERE c.repository_id=$1 AND c.sha=i.sha AND c.committed_at IS NULL AND i.committed_at IS NOT NULL",
    ).bind(repo).bind(commits).execute(&mut *db).await?;
    sqlx::query(
        "INSERT INTO imported_commit_branches(repository_id,sha,branch)
         SELECT $1,sha,b.name FROM jsonb_to_recordset($2) AS b(name text,hashes jsonb)
         CROSS JOIN LATERAL jsonb_array_elements_text(b.hashes) AS hashes(sha)
         ON CONFLICT DO NOTHING",
    )
    .bind(repo)
    .bind(branches)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE repositories SET default_branch=CASE WHEN webhook_ok_at>$3 THEN coalesce(default_branch,$2) ELSE $2 END,
            last_import_at=now(),import_note=$4 WHERE id=$1",
    ).bind(repo).bind(snapshot.default_branch).bind(snapshot.started_at).bind(snapshot.note).execute(&mut *db).await?;
    event(
        db,
        project,
        None,
        "git.imported",
        json!({
            "repository_id":repo,"count":snapshot.branches.len(),"partial":snapshot.note.is_some()
        }),
    )
    .await?;
    Ok(())
}
