use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    ApiError, App, Result, assistant,
    auth::Session,
    context_bank,
    documents::Section,
    drafts, event, git, git_import,
    intelligence::{self, Change, Failure},
    source_index,
    workspace::{Project, Role},
};

const MAX_ATTEMPTS: i32 = 4;

#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    project_id: Uuid,
    kind: String,
    input_id: Uuid,
    lease_token: Uuid,
    attempts: i32,
    manual_only: bool,
}

enum Outcome {
    Comparison {
        mode: &'static str,
        changes: Vec<Change>,
    },
    Git(git::Summary),
    Answer(assistant::Answer),
    Draft(Value),
    Import(git_import::Snapshot),
    SourceIndex(source_index::Snapshot),
}

impl Outcome {
    fn used_ai(&self) -> bool {
        match self {
            Self::Comparison { mode, .. } => *mode == "deepseek",
            Self::Git(summary) => summary.mode == "deepseek",
            Self::Answer(_) | Self::Draft(_) => true,
            Self::Import(_) | Self::SourceIndex(_) => false,
        }
    }
}

pub async fn enqueue(db: &mut PgConnection, project: Uuid, kind: &str, input: Uuid) -> Result<()> {
    sqlx::query(
        "INSERT INTO jobs(id,project_id,kind,input_id) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING",
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(kind)
    .bind(input)
    .execute(db)
    .await?;
    Ok(())
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{project}/jobs/{job}", get(get_job))
        .route("/projects/{project}/jobs/{job}/retry", post(retry))
}

async fn get_job(
    State(app): State<App>,
    Path((project, job)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Json<Value>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let item = sqlx::query_scalar(
        "SELECT to_jsonb(j)-'lease_token'-'lease_until' FROM jobs j WHERE project_id=$1 AND id=$2
         AND (j.kind<>'answer' OR EXISTS(SELECT 1 FROM assistant_turns t WHERE t.id=j.input_id AND t.user_id=$3))
         AND (j.kind<>'task_draft' OR EXISTS(SELECT 1 FROM task_drafts d WHERE d.id=j.input_id AND d.user_id=$3))",
    )
    .bind(project)
    .bind(job)
    .bind(session.id)
    .fetch_one(&mut *db)
    .await?;
    Ok(Json(item))
}

#[derive(Deserialize)]
struct Retry {
    #[serde(default)]
    manual: bool,
}

async fn retry(
    State(app): State<App>,
    Path((project, job)): Path<(Uuid, Uuid)>,
    session: Session,
    Json(body): Json<Retry>,
) -> Result<StatusCode> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Member).await?;
    let result = sqlx::query(
        "UPDATE jobs SET status='queued',run_at=now(),attempts=0,last_error=NULL,manual_only=$3
         WHERE project_id=$1 AND id=$2 AND status='failed' AND kind IN ('compare','git_summary')",
    )
    .bind(project)
    .bind(job)
    .bind(body.manual)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if result == 0 {
        return Err(ApiError::conflict(
            "Задание ещё выполняется или уже завершено.",
        ));
    }
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

async fn claim(db: &PgPool, indexing: bool) -> std::result::Result<Option<Job>, sqlx::Error> {
    let mut tx = db.begin().await?;
    sqlx::query(
        "UPDATE jobs SET status='failed',last_error='Задание несколько раз прервалось. Запустите повтор.',lease_token=NULL,lease_until=NULL
         WHERE status='running' AND lease_until<=now() AND attempts>=$1 AND (kind='source_index')=$2",
    ).bind(MAX_ATTEMPTS).bind(indexing).execute(&mut *tx).await?;
    let job=sqlx::query_as::<_,Job>(
        "WITH next AS (
            SELECT id FROM jobs WHERE attempts<$2 AND (kind='source_index')=$3 AND
                ((status IN ('queued','retry_wait') AND run_at<=now()) OR (status='running' AND lease_until<=now())
                 OR ($3 AND status='succeeded' AND run_at<=now()))
            ORDER BY run_at,id FOR UPDATE SKIP LOCKED LIMIT 1
        )
        UPDATE jobs j SET status='running',attempts=j.attempts+1,lease_token=$1,
            lease_until=now()+CASE WHEN $3 THEN interval '210 seconds' ELSE interval '75 seconds' END
        FROM next WHERE j.id=next.id RETURNING j.id,j.project_id,j.kind,j.input_id,j.lease_token,j.attempts,j.manual_only",
    ).bind(Uuid::new_v4()).bind(MAX_ATTEMPTS).bind(indexing).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    Ok(job)
}

async fn work(app: &App, job: &Job) -> std::result::Result<Outcome, Failure> {
    if job.kind == "answer" {
        return Ok(Outcome::Answer(
            assistant::answer(app, job.project_id, job.id, job.lease_token, job.input_id).await?,
        ));
    }
    if job.kind == "task_draft" {
        return Ok(Outcome::Draft(
            drafts::generate(app, job.project_id, job.id, job.input_id).await?,
        ));
    }
    if job.kind == "git_summary" {
        return Ok(Outcome::Git(
            git::summarize(app, job.project_id, job.id, job.input_id, job.manual_only).await?,
        ));
    }
    if job.kind == "git_import" {
        return Ok(Outcome::Import(
            git_import::fetch(app, job.project_id, job.input_id).await?,
        ));
    }
    if job.kind == "source_index" {
        return Ok(Outcome::SourceIndex(
            source_index::fetch(app, job.project_id, job.input_id).await?,
        ));
    }
    let (old,new,demo,enabled)=sqlx::query_as::<_,(Value,Value,bool,bool)>(
        "SELECT v1.sections,v2.sections,p.demo,p.ai_enabled FROM comparisons x JOIN versions v1 ON v1.id=x.from_version_id
         JOIN versions v2 ON v2.id=x.to_version_id JOIN projects p ON p.id=x.project_id WHERE x.id=$1 AND x.project_id=$2",
    ).bind(job.input_id).bind(job.project_id).fetch_one(&app.db).await?;
    let old: Vec<Section> = serde_json::from_value(old)
        .map_err(|_| Failure::permanent("Не удалось прочитать старую версию."))?;
    let new: Vec<Section> = serde_json::from_value(new)
        .map_err(|_| Failure::permanent("Не удалось прочитать новую версию."))?;
    if enabled && !job.manual_only {
        return Ok(Outcome::Comparison {
            mode: "deepseek",
            changes: intelligence::compare(app, job.project_id, job.id, &old, &new).await?,
        });
    }
    let fixture = app.config.sample && demo && !job.manual_only;
    Ok(Outcome::Comparison {
        mode: if fixture { "fixture" } else { "manual" },
        changes: intelligence::manual(&old, &new, fixture),
    })
}

async fn finish(
    app: &App,
    job: &Job,
    outcome: std::result::Result<Outcome, Failure>,
) -> Result<()> {
    let mut tx = app.db.begin().await?;
    Project::lock(&mut tx, job.project_id).await?;
    let valid=sqlx::query_scalar::<_,Uuid>("SELECT id FROM jobs WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_until>now() FOR UPDATE")
        .bind(job.id).bind(job.lease_token).fetch_optional(&mut *tx).await?;
    if valid.is_none() {
        return Ok(());
    }
    let ai_enabled = sqlx::query_scalar::<_, bool>("SELECT ai_enabled FROM projects WHERE id=$1")
        .bind(job.project_id)
        .fetch_one(&mut *tx)
        .await?;
    let outcome = if !ai_enabled && outcome.as_ref().is_ok_and(Outcome::used_ai) {
        if matches!(job.kind.as_str(), "answer" | "task_draft") {
            Err(Failure::permanent("AI-обработка для проекта выключена."))
        } else {
            sqlx::query("UPDATE jobs SET status='queued', manual_only=true, attempts=0, run_at=now(),lease_token=NULL,lease_until=NULL WHERE id=$1")
                .bind(job.id).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(());
        }
    } else {
        outcome
    };
    let outcome = match outcome {
        Ok(Outcome::Answer(answer)) if answer.file.is_some() => {
            let user = answer.file.as_ref().expect("context file author").0;
            match Project::access(&mut tx, job.project_id, user, Role::Member).await {
                Ok(_) => Ok(Outcome::Answer(answer)),
                Err(error) if matches!(error.0, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) => {
                    Err(Failure::permanent(
                        "Доступ для записи в банк контекста истёк.",
                    ))
                }
                Err(error) => return Err(error),
            }
        }
        other => other,
    };
    match outcome {
        Ok(Outcome::Comparison { mode, changes }) => {
            for (index, change) in changes.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO changes(id,project_id,comparison_id,section_key,ordinal,kind,summary,old_quote,new_quote)
                     VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",
                ).bind(Uuid::new_v4()).bind(job.project_id).bind(job.input_id).bind(&change.key).bind(index as i32)
                    .bind(change.kind.name()).bind(&change.summary).bind(&change.old_quote).bind(&change.new_quote)
                    .execute(&mut *tx).await?;
            }
            sqlx::query("UPDATE comparisons SET report_mode=$2 WHERE id=$1")
                .bind(job.input_id)
                .bind(mode)
                .execute(&mut *tx)
                .await?;
            event(
                &mut tx,
                job.project_id,
                None,
                "comparison.completed",
                json!({"comparison_id":job.input_id,"count":changes.len(),"mode":mode}),
            )
            .await?;
            succeed(&mut tx, job.id).await?;
        }
        Ok(Outcome::Git(summary)) => {
            sqlx::query("UPDATE commits SET summary=$2,summary_mode=$3,coverage=$4 WHERE id=$1")
                .bind(job.input_id)
                .bind(summary.text)
                .bind(summary.mode)
                .bind(summary.coverage)
                .execute(&mut *tx)
                .await?;
            succeed(&mut tx, job.id).await?;
        }
        Ok(Outcome::Answer(answer)) => {
            if let Some((_, file)) = answer.file {
                context_bank::save(&mut tx, job.project_id, job.input_id, file).await?;
            }
            sqlx::query(
                "UPDATE assistant_turns SET answer=$3,citations=$4,preview=NULL,preview_lease=NULL WHERE id=$1 AND project_id=$2",
            )
            .bind(job.input_id)
            .bind(job.project_id)
            .bind(answer.text)
            .bind(answer.citations)
            .execute(&mut *tx)
            .await?;
            succeed(&mut tx, job.id).await?;
        }
        Ok(Outcome::Draft(content)) => {
            sqlx::query("UPDATE task_drafts SET content=$3 WHERE id=$1 AND project_id=$2 AND task_id IS NULL")
                .bind(job.input_id).bind(job.project_id).bind(content).execute(&mut *tx).await?;
            succeed(&mut tx, job.id).await?;
        }
        Ok(Outcome::Import(snapshot)) => {
            let note = snapshot.note;
            let more = snapshot.more_commits;
            let retry = snapshot.retry_after.filter(|_| job.attempts < MAX_ATTEMPTS);
            git_import::store(&mut tx, job.project_id, job.input_id, snapshot).await?;
            if more || retry.is_some() {
                let delay = retry.map_or(1, |minimum| {
                    intelligence::retry_delay(job.attempts, minimum)
                });
                sqlx::query("UPDATE jobs SET status='retry_wait',last_error=$2,run_at=now()+$3*interval '1 second',
                             attempts=CASE WHEN $4 THEN 0 ELSE attempts END,lease_token=NULL,lease_until=NULL WHERE id=$1")
                    .bind(job.id).bind(note).bind(delay as f64).bind(more).execute(&mut *tx).await?;
            } else {
                succeed(&mut tx, job.id).await?;
            }
        }
        Ok(Outcome::SourceIndex(snapshot)) => {
            let more = snapshot.more;
            source_index::store(&mut tx, job.input_id, snapshot).await?;
            sqlx::query(
                "UPDATE jobs SET status=CASE WHEN $2 THEN 'queued' ELSE 'succeeded' END,attempts=0,
                 run_at=CASE WHEN $2 THEN now() ELSE now()+interval '15 minutes' END,
                 last_error=NULL,lease_token=NULL,lease_until=NULL WHERE id=$1",
            )
            .bind(job.id)
            .bind(more)
            .execute(&mut *tx)
            .await?;
        }
        Err(failure) => {
            if job.kind == "answer" {
                sqlx::query(
                    "UPDATE assistant_turns SET preview=NULL,preview_lease=NULL WHERE id=$1",
                )
                .bind(job.input_id)
                .execute(&mut *tx)
                .await?;
            }
            let retry = failure.retry_after.filter(|_| job.attempts < MAX_ATTEMPTS);
            let delay = retry.map_or(0, |minimum| {
                intelligence::retry_delay(job.attempts, minimum)
            });
            sqlx::query("UPDATE jobs SET status=$2,last_error=$3,run_at=now()+$4*interval '1 second',lease_token=NULL,lease_until=NULL WHERE id=$1")
                .bind(job.id).bind(if retry.is_some() {"retry_wait"} else {"failed"}).bind(failure.message)
                .bind(delay as f64).execute(&mut *tx).await?;
            if retry.is_none()
                && !matches!(job.kind.as_str(), "answer" | "task_draft" | "source_index")
            {
                event(
                    &mut tx,
                    job.project_id,
                    None,
                    "integration.failed",
                    json!({"job_id":job.id,"message":failure.message}),
                )
                .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn succeed(db: &mut PgConnection, job: Uuid) -> Result<()> {
    sqlx::query("UPDATE jobs SET status='succeeded',last_error=NULL,lease_token=NULL,lease_until=NULL WHERE id=$1")
        .bind(job).execute(db).await?;
    Ok(())
}

pub async fn run(app: App) {
    tracing::info!("Continuum worker started");
    tokio::join!(run_jobs(&app, false), run_jobs(&app, true));
}

async fn run_jobs(app: &App, indexing: bool) {
    loop {
        match claim(&app.db, indexing).await {
            Ok(Some(job)) => {
                let outcome = work(app, &job).await;
                if let Err(error) = finish(app, &job, outcome).await {
                    tracing::warn!(job=%job.id,detail=%error.1,"job result could not be saved");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            Ok(None) => tokio::time::sleep(Duration::from_millis(650)).await,
            Err(error) => {
                tracing::warn!(db_code=?error.as_database_error().and_then(|error|error.code()),"could not claim job");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    #[ignore = "requires a dedicated, empty PostgreSQL database"]
    async fn reclaimed_lease_rejects_late_result() {
        let config = Arc::new(crate::Config::from_env().unwrap());
        let database = std::env::var("DATABASE_URL").expect("dedicated test database");
        let db = PgPool::connect(&database).await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        let app = App {
            db,
            config,
            http: reqwest::Client::new(),
        };
        let workspace = Uuid::new_v4();
        let project = Uuid::new_v4();
        let mut tx = app.db.begin().await.unwrap();
        sqlx::query("INSERT INTO workspaces(id,name) VALUES($1,'Lease test')")
            .bind(workspace)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO projects(id,workspace_id,key,name) VALUES($1,$2,'TEST','Lease test')",
        )
        .bind(project)
        .bind(workspace)
        .execute(&mut *tx)
        .await
        .unwrap();
        enqueue(&mut tx, project, "compare", Uuid::new_v4())
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let first = claim(&app.db, false).await.unwrap().unwrap();
        assert_eq!(first.project_id, project);
        assert!(claim(&app.db, false).await.unwrap().is_none());
        sqlx::query("UPDATE jobs SET lease_until=now()-interval '1 second' WHERE id=$1")
            .bind(first.id)
            .execute(&app.db)
            .await
            .unwrap();
        let second = claim(&app.db, false).await.unwrap().unwrap();
        assert_eq!(second.id, first.id);
        assert_ne!(second.lease_token, first.lease_token);
        assert_eq!(second.attempts, 2);
        finish(
            &app,
            &first,
            Err(Failure::permanent("Rejected stale result")),
        )
        .await
        .unwrap();
        let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id=$1")
            .bind(second.id)
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(status, "running");
        finish(
            &app,
            &second,
            Err(Failure::permanent("Accepted current result")),
        )
        .await
        .unwrap();
        let record: (String, String) =
            sqlx::query_as("SELECT status,last_error FROM jobs WHERE id=$1")
                .bind(second.id)
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert_eq!(record, ("failed".into(), "Accepted current result".into()));
        sqlx::query("DELETE FROM workspaces WHERE id=$1")
            .bind(workspace)
            .execute(&app.db)
            .await
            .unwrap();
    }
}
