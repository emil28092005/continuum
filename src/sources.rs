use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{ApiError, Result, validate_text};

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Source {
    pub kind: String,
    pub title: String,
    pub href: String,
    pub text: String,
    pub truncated: bool,
}

#[derive(Serialize, sqlx::FromRow)]
pub(crate) struct SearchHit {
    #[serde(flatten)]
    #[sqlx(flatten)]
    source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_id: Option<Uuid>,
}

pub fn keywords(query: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for word in query.split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_' | '.')) {
        let term = word.to_lowercase();
        if (3..=46).contains(&term.chars().count()) && !keys.contains(&term) {
            keys.push(term);
        }
        if keys.len() == 12 {
            break;
        }
    }
    keys
}

pub async fn search(
    db: &mut PgConnection,
    project: Uuid,
    query: &str,
    limit: i64,
) -> Result<Vec<Source>> {
    Ok(search_entries(db, project, query, limit)
        .await?
        .into_iter()
        .map(|entry| entry.source)
        .collect())
}

pub(crate) async fn search_entries(
    db: &mut PgConnection,
    project: Uuid,
    query: &str,
    limit: i64,
) -> Result<Vec<SearchHit>> {
    let query = validate_text(query, 1200, "Поиск по проекту")?;
    let terms = keywords(&query);
    let entries=sqlx::query_as::<_,SearchHit>(
        "WITH candidates AS (
           SELECT 'document'::text AS kind, a.title || ' · ' || (s->>'title') || ' (v' || v.version_no::text || ')' AS title,
                  '#documents/' || a.id::text || '/' || v.id::text || '/' || (s->>'from_line') AS href,
                  s->>'text' AS text, v.created_at AS touched, NULL::uuid AS file_id
           FROM artifacts a
           JOIN LATERAL (SELECT id,version_no,sections,created_at FROM versions WHERE artifact_id=a.id ORDER BY version_no DESC LIMIT 1) v ON true
           CROSS JOIN LATERAL jsonb_array_elements(v.sections) s WHERE a.project_id=$1
           UNION ALL
           SELECT 'task',p.key || '-' || lpad(t.task_no::text,greatest(3,length(t.task_no::text)),'0') || ' ' || t.title,
                  '#tasks/' || t.id::text, concat_ws(E'\n',t.description,t.acceptance,'Статус: ' || t.status),t.created_at,NULL
           FROM tasks t JOIN projects p ON p.id=t.project_id WHERE t.project_id=$1 AND NOT t.archived
           UNION ALL
           SELECT 'context_file',f.filename,'#assistant/context/' || f.id::text,f.content,f.created_at,f.id
           FROM (
             SELECT DISTINCT ON (lower(filename)) id,filename,content,created_at
             FROM assistant_context_files WHERE project_id=$1
             ORDER BY lower(filename),created_at DESC,id DESC
           ) f
           WHERE EXISTS(SELECT 1 FROM unnest($2::text[]) term
             WHERE strpos(lower(f.filename),term)>0 OR strpos(lower(f.content),term)>0)
           UNION ALL
           SELECT 'commit',r.full_name || ' ' || left(c.sha,8),
                  CASE WHEN p.demo THEN '#overview/git' ELSE 'https://github.com/' || r.full_name || '/commit/' || c.sha END,
                  concat_ws(E'\n',c.message,c.summary),coalesce(c.committed_at,c.created_at),NULL
           FROM commits c JOIN repositories r ON r.id=c.repository_id JOIN projects p ON p.id=c.project_id WHERE c.project_id=$1
        )
        SELECT kind,title,href,left(text,1800) AS text,char_length(text)>1800 AS truncated,file_id FROM candidates
        ORDER BY (kind='context_file' AND lower(title)=ANY($2::text[])) DESC,
            (SELECT count(*) FROM unnest($2::text[]) term
            WHERE strpos(lower(title),term)>0 OR strpos(lower(text),term)>0) DESC,
            CASE kind WHEN 'document' THEN 0 WHEN 'task' THEN 1 WHEN 'context_file' THEN 2 ELSE 3 END,touched DESC,href
        LIMIT $3",
    ).bind(project).bind(terms).bind(limit.clamp(1,12)).fetch_all(db).await?;
    Ok(entries)
}

pub(crate) fn line_range(text: &str, start: usize, end: Option<usize>) -> Option<&str> {
    let mut breaks = text.match_indices('\n');
    let first = match start {
        0 => return None,
        1 => 0,
        _ => breaks.nth(start - 2).map(|(offset, _)| offset + 1)?,
    };
    if start > 1 && first == text.len() || end.is_some_and(|end| end < start) {
        return None;
    }
    let last = end
        .and_then(|end| breaks.nth(end - start).map(|(offset, _)| offset + 1))
        .unwrap_or(text.len());
    Some(&text[first..last])
}

pub async fn recent_changes(db: &mut PgConnection, project: Uuid) -> Result<Vec<Source>> {
    Ok(sqlx::query_as(
        "WITH recent AS (
           SELECT 'commit'::text AS kind,r.full_name || ' ' || left(c.sha,8) AS title,
                  CASE WHEN p.demo THEN '#overview/git' ELSE 'https://github.com/' || r.full_name || '/commit/' || c.sha END AS href,
                  concat_ws(E'\n',c.message,c.summary) AS text,coalesce(c.committed_at,c.created_at) AS touched
           FROM commits c JOIN repositories r ON r.id=c.repository_id JOIN projects p ON p.id=c.project_id WHERE c.project_id=$1
           UNION ALL
           SELECT 'document_change',e.payload->>'title','#documents/' || (e.payload->>'artifact_id'),
                  'Опубликована версия ' || (e.payload->>'version') || ' документа «' || (e.payload->>'title') || '».',e.created_at
           FROM events e WHERE e.project_id=$1 AND e.kind='artifact.published'
           UNION ALL
           SELECT 'review','Подтверждённое изменение','#documents/changes/' || c.comparison_id::text || '/' || c.id::text,
                  c.summary,c.reviewed_at
           FROM changes c WHERE c.project_id=$1 AND c.review_status='accepted'
         )
         SELECT kind,title,href,left(text,1800) AS text,char_length(text)>1800 AS truncated FROM recent
         WHERE title IS NOT NULL AND href IS NOT NULL AND text IS NOT NULL
         ORDER BY touched DESC,href LIMIT 7",
    ).bind(project).fetch_all(db).await?)
}

pub async fn list_documents(db: &mut PgConnection, project: Uuid) -> Result<Vec<Value>> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object('id',a.id,'title',a.title,'version_id',v.id,'version',v.version_no,'updated_at',v.created_at)
         FROM artifacts a JOIN LATERAL
          (SELECT id,version_no,created_at FROM versions WHERE artifact_id=a.id ORDER BY version_no DESC LIMIT 1) v ON true
         WHERE a.project_id=$1 ORDER BY v.created_at DESC LIMIT 100",
    ).bind(project).fetch_all(db).await?)
}

pub async fn get_document(
    db: &mut PgConnection,
    project: Uuid,
    artifact: Uuid,
    section: Option<&str>,
) -> Result<Value> {
    let (version,text)=sqlx::query_as::<_,(Value,Value)>(
        "SELECT jsonb_build_object('id',a.id,'title',a.title,'version_id',v.id,'version',v.version_no,'sha256',v.sha256),v.sections
         FROM artifacts a JOIN LATERAL
          (SELECT id,version_no,sha256,sections FROM versions WHERE artifact_id=a.id ORDER BY version_no DESC LIMIT 1) v ON true
         WHERE a.project_id=$1 AND a.id=$2",
    ).bind(project).bind(artifact).fetch_one(db).await?;
    let sections = text.as_array().ok_or_else(ApiError::missing)?;
    if let Some(key) = section {
        let selected = sections
            .iter()
            .find(|item| item["key"] == key)
            .ok_or_else(ApiError::missing)?;
        let text = selected["text"].as_str().ok_or_else(ApiError::missing)?;
        return Ok(
            json!({"document":version,"key":key,"title":selected["title"],
            "from_line":selected["from_line"],"to_line":selected["to_line"],
            "text":text.chars().take(5000).collect::<String>(),"truncated":text.chars().count()>5000}),
        );
    }
    let outline:Vec<_>=sections.iter().map(|item|json!({
        "key":item["key"],"title":item["title"],"from_line":item["from_line"],"to_line":item["to_line"]
    })).collect();
    Ok(json!({"document":version,"sections":outline}))
}
