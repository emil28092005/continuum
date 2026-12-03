use std::fmt::Write;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    ApiError, App, Result,
    auth::Session,
    event, tasks,
    workspace::{Project, Role},
};

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/projects/{project}/tasks/{task}/packs",
            get(list).post(create),
        )
        .route("/projects/{project}/packs/{pack}", get(get_pack))
        .route(
            "/projects/{project}/packs/{pack}/download/{format}",
            get(download),
        )
}

struct Sources {
    task: Value,
    sections: Vec<Value>,
    changes: Vec<Value>,
    commits: Vec<Value>,
    heads: Vec<Value>,
}

impl Sources {
    fn manifest(&self) -> Value {
        let versions:Vec<_>=self.sections.iter().map(|section|json!({
            "artifact_id":section["artifact_id"],"version_id":section["version_id"],
            "version_no":section["version_no"],"sha256":section["sha256"],"key":section["section_key"]
        })).collect();
        let accepted: Vec<_> = self
            .changes
            .iter()
            .map(|change| change["id"].clone())
            .collect();
        let commits:Vec<_>=self.commits.iter().map(|commit|json!({
            "sha":commit["sha"],"id":commit["id"],"summary_mode":commit["summary_mode"],"coverage":commit["coverage"]
        })).collect();
        json!({"task_revision":self.task["revision"],"artifact_versions":versions,
            "accepted_change_ids":accepted,"repositories":self.heads,"linked_commits":commits})
    }

    fn markdown(&self, app: &App, project: Uuid, pack: Uuid) -> String {
        let mut output = String::new();
        let _ = write!(
            output,
            "# {} {}\n\nПакет `{pack}` · Ревизия задачи {}\n\n",
            text(&self.task["key"]),
            text(&self.task["title"]),
            self.task["revision"]
        );
        if self.task["needs_review"] == true {
            output.push_str("> Задача требует пересмотра после подтверждённого изменения.\n\n");
        }
        let _ = write!(
            output,
            "{}\n\n## Критерии приёмки\n\n{}\n\n## Версии источников\n\n",
            or_placeholder(&self.task["description"]),
            or_placeholder(&self.task["acceptance"])
        );
        if self.sections.is_empty() {
            output.push_str("К задаче пока не привязаны документы.\n\n");
        }
        for item in &self.sections {
            let id = text(&item["version_id"]);
            let version_url = format!(
                "{}/api/v1/projects/{project}/versions/{id}/download",
                app.config.origin
            );
            let _ = write!(
                output,
                "### {} · v{}\n\n[Файл Markdown]({version_url}) · SHA-256 `{}`\n\n",
                text(&item["title"]),
                item["version_no"],
                text(&item["sha256"])
            );
            if let Some(sections) = item["sections"].as_array() {
                if sections.is_empty() {
                    let _ = write!(
                        output,
                        "Раздел `{}` отсутствует в этой версии.\n\n",
                        text(&item["section_key"])
                    );
                }
                for section in sections {
                    let _ = write!(
                        output,
                        "**{}** (строки {}–{})\n\n",
                        text(&section["title"]),
                        section["from_line"],
                        section["to_line"]
                    );
                    quote(&mut output, text(&section["text"]));
                }
            }
        }
        output.push_str("## Подтверждённые изменения\n\n");
        if self.changes.is_empty() {
            output.push_str("Подтверждённых изменений пока нет.\n\n");
        }
        for change in &self.changes {
            let _ = writeln!(
                output,
                "- {} · {}",
                text(&change["section_key"]),
                text(&change["summary"])
            );
        }
        output.push_str("\n## Связанные коммиты\n\n");
        if self.commits.is_empty() {
            output.push_str("С коммитами пока нет связей.\n");
        }
        for commit in &self.commits {
            let sha = text(&commit["sha"]);
            let _ = writeln!(
                output,
                "- [`{}`](https://github.com/{}/commit/{sha}) {}",
                sha.get(..8).unwrap_or(sha),
                text(&commit["full_name"]),
                commit["summary"]
                    .as_str()
                    .unwrap_or_else(|| text(&commit["message"]))
            );
        }
        if !self.heads.is_empty() {
            output.push_str("\n### Наблюдаемые ветки\n\n");
            for head in &self.heads {
                let coverage = match text(&head["coverage"]) {
                    "observed" => "SHA из подписанного push",
                    "imported" => "SHA из импорта GitHub",
                    "partial" => "частичная история",
                    _ => "SHA пока неизвестен",
                };
                let _ = writeln!(
                    output,
                    "- {} / `{}` · {} {}",
                    text(&head["full_name"]),
                    text(&head["branch"]),
                    coverage,
                    head["head"].as_str().unwrap_or("")
                );
            }
        }
        output
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}
fn or_placeholder(value: &Value) -> &str {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .unwrap_or("Пока не заполнено.")
}

fn quote(out: &mut String, value: &str) {
    for line in value.lines() {
        let _ = writeln!(out, "> {line}");
    }
    out.push('\n');
}

async fn sources(db: &mut PgConnection, project: Uuid, task: Uuid) -> Result<Sources> {
    let record = tasks::load(db, project, task).await?;
    let sections=sqlx::query_scalar(
        "SELECT jsonb_build_object('artifact_id',a.id,'title',a.title,'version_id',v.id,'version_no',v.version_no,
          'sha256',v.sha256,'section_key',l.section_key,'sections',CASE WHEN l.section_key='' THEN v.sections ELSE
              coalesce((SELECT jsonb_agg(s) FROM jsonb_array_elements(v.sections) s WHERE s->>'key'=l.section_key),'[]'::jsonb) END)
         FROM task_links l JOIN artifacts a ON a.id=l.artifact_id
         JOIN LATERAL (SELECT * FROM versions WHERE artifact_id=a.id ORDER BY version_no DESC LIMIT 1) v ON true
         WHERE l.project_id=$1 AND l.task_id=$2 ORDER BY a.id,l.section_key",
    ).bind(project).bind(task).fetch_all(&mut *db).await?;
    let changes=sqlx::query_scalar(
        "SELECT jsonb_build_object('id',c.id,'section_key',c.section_key,'summary',c.summary,'significant',c.significant,
          'old_quote',c.old_quote,'new_quote',c.new_quote,'from_version_id',x.from_version_id,'to_version_id',x.to_version_id)
         FROM changes c JOIN comparisons x ON x.id=c.comparison_id JOIN versions v ON v.id=x.to_version_id
         WHERE c.project_id=$1 AND c.review_status='accepted'
           AND EXISTS(SELECT 1 FROM task_links l WHERE l.task_id=$2 AND l.artifact_id=v.artifact_id AND (l.section_key='' OR l.section_key=c.section_key))
         ORDER BY c.reviewed_at DESC,c.id DESC LIMIT 50",
    ).bind(project).bind(task).fetch_all(&mut *db).await?;
    let commits=sqlx::query_scalar(
        "SELECT to_jsonb(c) || jsonb_build_object('full_name',r.full_name,'branch',c.first_branch)
         FROM task_commits tc JOIN commits c ON c.id=tc.commit_id JOIN repositories r ON r.id=c.repository_id
         WHERE tc.project_id=$1 AND tc.task_id=$2 ORDER BY c.created_at DESC,c.id DESC LIMIT 30",
    ).bind(project).bind(task).fetch_all(&mut *db).await?;
    let heads=sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'full_name',full_name,'branch',branch,'head',head,'coverage',coverage)
         FROM git_repository_state WHERE project_id=$1 ORDER BY id",
    ).bind(project).fetch_all(db).await?;
    Ok(Sources {
        task: record,
        sections,
        changes,
        commits,
        heads,
    })
}

pub async fn make(
    app: &App,
    db: &mut PgConnection,
    project: Uuid,
    task: Uuid,
    actor: Uuid,
) -> Result<Value> {
    let snapshot = sources(db, project, task).await?;
    if snapshot.task["archived"] == true {
        return Err(ApiError::conflict(
            "Задача в архиве. Сохранённые пакеты доступны в истории.",
        ));
    }
    let id = Uuid::new_v4();
    let revision = snapshot.task["revision"]
        .as_i64()
        .ok_or_else(ApiError::missing)? as i32;
    let manifest = snapshot.manifest();
    let markdown = snapshot.markdown(app, project, id);
    let payload = json!({"schema_version":1,"id":id,"project_id":project,
        "task":snapshot.task,"generated_at":chrono::Utc::now(),"sources":snapshot.sections,
        "accepted_changes":snapshot.changes,"git_commits":snapshot.commits,"manifest":manifest});
    sqlx::query("INSERT INTO context_packs(id,project_id,task_id,task_revision,manifest,payload,markdown) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(id).bind(project).bind(task).bind(revision).bind(&manifest).bind(&payload).bind(&markdown)
        .execute(&mut *db).await?;
    event(
        db,
        project,
        Some(actor),
        "context.exported",
        json!({"pack_id":id,"task_id":task,
        "task_key":payload["task"]["key"],"title":payload["task"]["title"]}),
    )
    .await?;
    Ok(json!({"id":id,"manifest":manifest,"markdown":markdown,"payload":payload,"fresh":true}))
}

async fn create(
    State(app): State<App>,
    Path((project, task)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<(StatusCode, Json<Value>)> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    let pack = make(&app, &mut tx, project, task, session.id).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(pack)))
}

async fn list(
    State(app): State<App>,
    Path((project, task)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Viewer).await?;
    let manifest = sources(&mut tx, project, task).await?.manifest();
    let packs = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'created_at',created_at,'task_revision',task_revision,
             'manifest',manifest,'fresh',manifest=$3) FROM context_packs
         WHERE project_id=$1 AND task_id=$2 ORDER BY created_at DESC LIMIT 50",
    )
    .bind(project)
    .bind(task)
    .bind(manifest)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(packs))
}

async fn get_pack(
    State(app): State<App>,
    Path((project, pack)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Json<Value>> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Viewer).await?;
    let (task, manifest, payload, markdown) = sqlx::query_as::<_, (Uuid, Value, Value, String)>(
        "SELECT task_id,manifest,payload,markdown FROM context_packs WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(pack)
    .fetch_one(&mut *tx)
    .await?;
    let current = sources(&mut tx, project, task).await?.manifest();
    tx.commit().await?;
    Ok(Json(
        json!({"id":pack,"manifest":manifest,"payload":payload,"markdown":markdown,"fresh":manifest==current}),
    ))
}

async fn download(
    State(app): State<App>,
    Path((project, pack, format)): Path<(Uuid, Uuid, String)>,
    session: Session,
) -> Result<Response> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let (payload, markdown) = sqlx::query_as::<_, (Value, String)>(
        "SELECT payload,markdown FROM context_packs WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(pack)
    .fetch_one(&mut *db)
    .await?;
    let (media, content) = match format.as_str() {
        "md" => ("text/markdown; charset=utf-8", markdown),
        "json" => ("application/json", serde_json::to_string_pretty(&payload)?),
        _ => return Err(ApiError::missing()),
    };
    Ok((
        [
            (header::CONTENT_TYPE, media.into()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"context-{pack}.{format}\""),
            ),
        ],
        content,
    )
        .into_response())
}

pub async fn for_agent(db: &mut PgConnection, project: Uuid, key: &str) -> Result<Value> {
    let key = crate::validate_text(key, 30, "Ключ задачи")?.to_ascii_uppercase();
    let task=sqlx::query_scalar::<_,Uuid>(
        "SELECT t.id FROM tasks t JOIN projects p ON p.id=t.project_id
         WHERE t.project_id=$1 AND NOT t.archived AND p.key || '-' || lpad(t.task_no::text,greatest(3,length(t.task_no::text)),'0')=$2",
    ).bind(project).bind(key).fetch_one(&mut *db).await?;
    let snapshot = sources(db, project, task).await?;
    let manifest = snapshot.manifest();
    let documents: Vec<_> = snapshot
        .sections
        .into_iter()
        .take(6)
        .map(|mut source| {
            if let Some(sections) = source["sections"].as_array_mut() {
                sections.truncate(6);
                for section in sections {
                    if let Some(text) = section["text"].as_str() {
                        section["text"] = json!(text.chars().take(900).collect::<String>());
                    }
                }
            }
            source
        })
        .collect();
    Ok(json!({"task":snapshot.task,"documents":documents,
        "accepted_changes":snapshot.changes.into_iter().take(12).collect::<Vec<_>>(),
        "git_commits":snapshot.commits.into_iter().take(10).collect::<Vec<_>>(),
        "manifest":manifest}))
}
