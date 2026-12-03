use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    ApiError, App, Result,
    auth::Session,
    event, sha, validate_text, worker,
    workspace::{Project, Role},
};

pub const MAX_DOCUMENT: usize = 128 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Section {
    pub key: String,
    pub title: String,
    pub from_line: usize,
    pub to_line: usize,
    pub text: String,
}

fn heading(line: &str) -> Option<&str> {
    let count = line.bytes().take_while(|byte| *byte == b'#').count();
    ((1..=6).contains(&count) && line.as_bytes().get(count) == Some(&b' '))
        .then(|| line[count + 1..].trim())
        .filter(|title| !title.is_empty())
}

pub fn parse(content: &str) -> Result<Vec<Section>> {
    if content.len() > MAX_DOCUMENT || content.trim().is_empty() || content.contains('\0') {
        return Err(ApiError::bad(
            "Добавьте непустой текст в UTF-8 размером до 128 КиБ.",
        ));
    }
    let mut sections = Vec::new();
    let mut keys = BTreeMap::<String, usize>::new();
    let mut explicit = BTreeSet::new();
    let mut key = String::from("intro");
    let mut title = String::from("Текст документа");
    let mut from_line = 1;
    let mut body = Vec::new();
    let mut fence = None;
    for (index, line) in content.lines().enumerate() {
        let marker = line.trim_start();
        if let Some((character, length)) = fence {
            if marker.bytes().take_while(|byte| *byte == character).count() >= length
                && marker
                    .trim_start_matches(char::from(character))
                    .trim()
                    .is_empty()
            {
                fence = None;
            }
        } else if marker.starts_with("```") || marker.starts_with("~~~") {
            let first = marker.as_bytes()[0];
            fence = Some((
                first,
                marker.bytes().take_while(|byte| *byte == first).count(),
            ));
        } else if let Some(candidate) = heading(line) {
            push_section(&mut sections, &key, &title, from_line, &body);
            body.clear();
            from_line = index + 2;
            if candidate.chars().count() > 160 {
                return Err(ApiError::bad(
                    "Сократите заголовки Markdown до 160 символов.",
                ));
            }
            if let Some((id, label)) = candidate
                .strip_prefix('[')
                .and_then(|value| value.split_once(']'))
                .filter(|(id, label)| {
                    !id.is_empty()
                        && id.len() <= 40
                        && !label.trim().is_empty()
                        && id
                            .bytes()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'-')
                })
            {
                if !explicit.insert(id) {
                    return Err(ApiError::bad(format!("Ключ раздела {id} повторяется.")));
                }
                key = id.into();
                title = label.trim().into();
            } else {
                let base = format!(
                    "h:{}",
                    candidate
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase()
                );
                let count = keys.entry(base.clone()).or_default();
                *count += 1;
                key = if *count == 1 {
                    base
                } else {
                    format!("{base}#{count}")
                };
                title = candidate.into();
            }
            continue;
        }
        body.push(line);
    }
    push_section(&mut sections, &key, &title, from_line, &body);
    if sections.is_empty() || sections.len() > 120 {
        return Err(ApiError::bad(
            "Документ должен содержать от 1 до 120 непустых разделов.",
        ));
    }
    Ok(sections)
}

fn push_section(items: &mut Vec<Section>, key: &str, title: &str, from_line: usize, body: &[&str]) {
    if body.iter().any(|line| !line.trim().is_empty()) {
        items.push(Section {
            key: key.into(),
            title: title.into(),
            from_line,
            to_line: from_line + body.len() - 1,
            text: body.join("\n"),
        });
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{project}/artifacts", get(list).post(create))
        .route(
            "/projects/{project}/artifacts/{artifact}/versions",
            get(versions).post(publish),
        )
        .route("/projects/{project}/versions/{version}", get(version))
        .route(
            "/projects/{project}/versions/{version}/download",
            get(download),
        )
        .route("/projects/{project}/comparisons", get(comparisons))
        .route(
            "/projects/{project}/comparisons/{comparison}",
            get(comparison),
        )
        .route("/projects/{project}/changes/{change}/review", post(review))
}

async fn list(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let items = sqlx::query_scalar(
        "SELECT to_jsonb(a) || jsonb_build_object('latest',to_jsonb(v))
         FROM artifacts a LEFT JOIN LATERAL
           (SELECT id,version_no,sha256,created_at,octet_length(content) AS size
            FROM versions WHERE artifact_id=a.id ORDER BY version_no DESC LIMIT 1) v ON true
         WHERE a.project_id=$1 ORDER BY a.created_at DESC LIMIT 200",
    )
    .bind(project)
    .fetch_all(&mut *db)
    .await?;
    Ok(Json(items))
}

#[derive(Deserialize)]
struct NewArtifact {
    title: String,
    content: String,
}

async fn create(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
    Json(body): Json<NewArtifact>,
) -> Result<(StatusCode, Json<Value>)> {
    let title = validate_text(&body.title, 120, "Название")?;
    let sections = parse(&body.content)?;
    let id = Uuid::new_v4();
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    sqlx::query("INSERT INTO artifacts(id,project_id,title) VALUES($1,$2,$3)")
        .bind(id)
        .bind(project)
        .bind(title)
        .execute(&mut *tx)
        .await?;
    let (version_no, version_id, _) =
        publish_version(&mut tx, project, id, session.id, &body.content, &sections).await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":id,"version_id":version_id,"version_no":version_no})),
    ))
}

#[derive(Deserialize)]
struct Publish {
    content: String,
}

async fn publish(
    State(app): State<App>,
    Path((project, artifact)): Path<(Uuid, Uuid)>,
    session: Session,
    Json(body): Json<Publish>,
) -> Result<(StatusCode, Json<Value>)> {
    let sections = parse(&body.content)?;
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Member).await?;
    Project::lock(&mut tx, project).await?;
    let (version_no, version_id, comparison) = publish_version(
        &mut tx,
        project,
        artifact,
        session.id,
        &body.content,
        &sections,
    )
    .await?;
    tx.commit().await?;
    let status = if comparison.is_some() {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(json!({"version_id":version_id,"version_no":version_no,"comparison_id":comparison})),
    ))
}

pub async fn publish_version(
    db: &mut PgConnection,
    project: Uuid,
    artifact: Uuid,
    actor: Uuid,
    content: &str,
    sections: &[Section],
) -> Result<(i32, Uuid, Option<Uuid>)> {
    let title = sqlx::query_scalar::<_, String>(
        "SELECT title FROM artifacts WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(artifact)
    .fetch_one(&mut *db)
    .await?;
    let previous = sqlx::query_as::<_, (Uuid,i32,String)>(
        "SELECT id,version_no,sha256 FROM versions WHERE project_id=$1 AND artifact_id=$2 ORDER BY version_no DESC LIMIT 1",
    ).bind(project).bind(artifact).fetch_optional(&mut *db).await?;
    let digest = sha(content);
    if let Some((id, number, hash)) = &previous
        && hash == &digest
    {
        return Ok((*number, *id, None));
    }
    let number = previous.as_ref().map_or(1, |(_, n, _)| n + 1);
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO versions(id,project_id,artifact_id,version_no,sha256,content,sections,created_by)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(id).bind(project).bind(artifact).bind(number).bind(digest).bind(content)
        .bind(serde_json::to_value(sections)?).bind(actor).execute(&mut *db).await?;
    let comparison = if let Some((previous, _, _)) = previous {
        let comparison = Uuid::new_v4();
        sqlx::query("INSERT INTO comparisons(id,project_id,from_version_id,to_version_id) VALUES($1,$2,$3,$4)")
            .bind(comparison).bind(project).bind(previous).bind(id).execute(&mut *db).await?;
        worker::enqueue(db, project, "compare", comparison).await?;
        Some(comparison)
    } else {
        None
    };
    event(
        db,
        project,
        Some(actor),
        "artifact.published",
        json!({"artifact_id":artifact,"title":title,"version":number}),
    )
    .await?;
    Ok((number, id, comparison))
}

async fn versions(
    State(app): State<App>,
    Path((project, artifact)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let versions = sqlx::query_scalar(
        "SELECT to_jsonb(v)-'content'-'sections' || jsonb_build_object('author',u.name,'size',octet_length(v.content))
         FROM versions v JOIN users u ON u.id=v.created_by WHERE v.project_id=$1 AND v.artifact_id=$2
         ORDER BY v.version_no DESC LIMIT 200",
    ).bind(project).bind(artifact).fetch_all(&mut *db).await?;
    Ok(Json(versions))
}

async fn version(
    State(app): State<App>,
    Path((project, version)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Json<Value>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let value = sqlx::query_scalar(
        "SELECT to_jsonb(v) || jsonb_build_object('title',a.title,'author',u.name) FROM versions v
         JOIN artifacts a ON a.id=v.artifact_id JOIN users u ON u.id=v.created_by WHERE v.project_id=$1 AND v.id=$2",
    ).bind(project).bind(version).fetch_one(&mut *db).await?;
    Ok(Json(value))
}

async fn download(
    State(app): State<App>,
    Path((project, version)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Response> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let (number, content) = sqlx::query_as::<_, (i32, String)>(
        "SELECT version_no,content FROM versions WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(version)
    .fetch_one(&mut *db)
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/markdown; charset=utf-8".into()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"document-v{number}.md\""),
            ),
        ],
        content,
    )
        .into_response())
}

const REPORT: &str =
    "SELECT to_jsonb(c) || jsonb_build_object(
        'artifact_id',a.id,'artifact_title',a.title,'from_no',v1.version_no,'to_no',v2.version_no,
        'job_id',j.id,'status',j.status,'last_error',j.last_error,
        'superseded',EXISTS(SELECT 1 FROM versions n WHERE n.artifact_id=a.id AND n.version_no>v2.version_no),
        'pending',(SELECT count(*) FROM changes ch WHERE ch.comparison_id=c.id AND ch.review_status='pending'))
     FROM comparisons c JOIN versions v1 ON v1.id=c.from_version_id JOIN versions v2 ON v2.id=c.to_version_id
     JOIN artifacts a ON a.id=v2.artifact_id JOIN jobs j ON j.kind='compare' AND j.input_id=c.id WHERE c.project_id=$1";

async fn comparisons(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let reports = sqlx::query_scalar(&format!("{REPORT} ORDER BY c.created_at DESC LIMIT 150"))
        .bind(project)
        .fetch_all(&mut *db)
        .await?;
    Ok(Json(reports))
}

async fn comparison(
    State(app): State<App>,
    Path((project, comparison)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<Json<Value>> {
    let mut tx = app.db.begin().await?;
    Project::access(&mut tx, project, session.id, Role::Viewer).await?;
    let mut report: Value = sqlx::query_scalar(&format!("{REPORT} AND c.id=$2"))
        .bind(project)
        .bind(comparison)
        .fetch_one(&mut *tx)
        .await?;
    let from = report["from_version_id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(ApiError::missing)?;
    let to = report["to_version_id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(ApiError::missing)?;
    let (old, new): (Value, Value) = sqlx::query_as(
        "SELECT o.sections,n.sections FROM versions o,versions n WHERE o.id=$1 AND n.id=$2",
    )
    .bind(from)
    .bind(to)
    .fetch_one(&mut *tx)
    .await?;
    let changes: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(c) || jsonb_build_object(
            'affected_tasks',coalesce((SELECT jsonb_agg(jsonb_build_object('id',t.id,'key',p.key || '-' || lpad(t.task_no::text,greatest(3,length(t.task_no::text)),'0'),'title',t.title) ORDER BY t.task_no)
            FROM tasks t JOIN projects p ON t.project_id=p.id WHERE t.project_id=c.project_id AND NOT t.archived
            AND EXISTS (SELECT 1 FROM task_links l WHERE l.task_id=t.id AND l.artifact_id=v.artifact_id
                        AND (l.section_key='' OR l.section_key=c.section_key))), '[]'::jsonb))
         FROM changes c JOIN comparisons x ON x.id=c.comparison_id JOIN versions v ON v.id=x.to_version_id
         WHERE c.project_id=$1 AND c.comparison_id=$2 ORDER BY c.ordinal",
    ).bind(project).bind(comparison).fetch_all(&mut *tx).await?;
    report["changes"] = json!(changes);
    report["old_sections"] = old;
    report["new_sections"] = new;
    tx.commit().await?;
    Ok(Json(report))
}

#[derive(Deserialize)]
struct Review {
    decision: String,
    significant: bool,
}

async fn review(
    State(app): State<App>,
    Path((project, change)): Path<(Uuid, Uuid)>,
    session: Session,
    Json(body): Json<Review>,
) -> Result<Json<Value>> {
    if !matches!(body.decision.as_str(), "accepted" | "rejected")
        || (body.significant && body.decision == "rejected")
    {
        return Err(ApiError::bad("Выберите решение по изменению."));
    }
    let mut tx = app.db.begin().await?;
    let access = Project::access(&mut tx, project, session.id, Role::Admin).await?;
    Project::lock(&mut tx, project).await?;
    let (artifact, key, status, current, previous_significance, summary, comparison) = sqlx::query_as::<_,(Uuid,String,String,bool,Option<bool>,String,Uuid)>(
        "SELECT v.artifact_id,c.section_key,c.review_status,
         NOT EXISTS (SELECT 1 FROM versions newer WHERE newer.artifact_id=v.artifact_id AND newer.version_no>v.version_no),
         c.significant,c.summary,c.comparison_id FROM changes c JOIN comparisons x ON x.id=c.comparison_id
          JOIN versions v ON v.id=x.to_version_id WHERE c.project_id=$1 AND c.id=$2",
    ).bind(project).bind(change).fetch_one(&mut *tx).await?;
    if status != "pending" {
        if status == body.decision && previous_significance == Some(body.significant) {
            return Ok(Json(json!({"updated_tasks":0,"already_reviewed":true})));
        }
        return Err(ApiError::conflict(
            "По этому изменению уже принято решение. Обновите отчёт.",
        ));
    }
    if !current {
        return Err(ApiError::conflict(
            "Опубликована более свежая версия. Откройте её сравнение.",
        ));
    }
    sqlx::query("UPDATE changes SET review_status=$2,significant=$3,reviewed_by=$4,reviewed_at=now() WHERE id=$1")
        .bind(change).bind(&body.decision).bind(body.significant).bind(session.id).execute(&mut *tx).await?;
    event(
        &mut tx,
        project,
        Some(session.id),
        "change.reviewed",
        json!({"change_id":change,"comparison_id":comparison,"summary":summary,"decision":body.decision}),
    )
    .await?;
    let mut count = 0;
    if body.significant {
        let rows = sqlx::query_as::<_,(Uuid,i32,String,Option<Uuid>)>(
            "UPDATE tasks t SET needs_review=true, revision=revision+1 WHERE t.project_id=$1 AND NOT t.archived
             AND EXISTS (SELECT 1 FROM task_links l WHERE l.task_id=t.id AND l.artifact_id=$2 AND (l.section_key='' OR l.section_key=$3))
             RETURNING t.id,t.task_no,t.title,t.assignee_id",
        ).bind(project).bind(artifact).bind(key).fetch_all(&mut *tx).await?;
        count = rows.len();
        for (task, task_no, title, assignee) in rows {
            let task_key = format!("{}-{task_no:03}", access.key);
            let event_id = event(
                &mut tx,
                project,
                Some(session.id),
                "task.review_required",
                json!({"task_id":task,"task_key":task_key,"title":title,"change_id":change,"comparison_id":comparison}),
            )
            .await?;
            if let Some(assignee) = assignee {
                sqlx::query("INSERT INTO notifications(id,user_id,event_id) VALUES($1,$2,$3)")
                    .bind(Uuid::new_v4())
                    .bind(assignee)
                    .bind(event_id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(Json(json!({"updated_tasks":count})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_ids_and_line_numbers_exclude_fenced_headings() {
        let sections =
            parse("# Станция\n\n## [BUILD] Монтаж\nЖдём 12 часов.\n```md\n# inside code\n```\n")
                .unwrap();
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].key, "BUILD");
        assert_eq!((sections[0].from_line, sections[0].to_line), (4, 7));
        assert!(sections[0].text.contains("# inside code"));
    }

    #[test]
    fn invalid_documents_are_rejected() {
        assert!(parse("# Только заголовок").is_err());
        assert!(parse("## [A] Один\nТекст\n## [A] Два\nТекст").is_err());
        assert!(parse(&"x".repeat(MAX_DOCUMENT + 1)).is_err());
    }
}
