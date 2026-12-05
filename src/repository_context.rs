use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::LazyLock,
};

use regex::Regex;
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{ApiError, Result, git, source_index, sources};
use sources::Source;

const FILE_CONTEXT: usize = 6800;

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
struct Branch {
    repository_id: Uuid,
    full_name: String,
    branch: String,
    head: String,
    indexed_files: i32,
}

#[derive(sqlx::FromRow)]
struct Hit {
    repository_id: Uuid,
    branch: String,
    path: String,
    first_line: i32,
    last_line: i32,
    score: f32,
}

#[derive(Serialize)]
pub(crate) struct SearchHit {
    #[serde(flatten)]
    source: Source,
    repository_id: Uuid,
    branch: String,
    commit_sha: String,
    path: String,
    start_line: usize,
    end_line: usize,
}

#[derive(sqlx::FromRow)]
struct Entry {
    path: String,
    symbols: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct File {
    path: String,
    content: String,
}

async fn branches(db: &mut PgConnection, project: Uuid) -> Result<Vec<Branch>> {
    Ok(sqlx::query_as(
        "SELECT b.repository_id,r.full_name,b.branch,b.head,b.indexed_files
         FROM repository_code_branches b JOIN repositories r ON r.id=b.repository_id
         LEFT JOIN repository_branches observed ON observed.repository_id=b.repository_id AND observed.name=b.branch
         WHERE r.project_id=$1 AND (r.track_all OR r.branch=b.branch) AND b.indexed_files>0
           AND observed.deleted IS DISTINCT FROM true
         ORDER BY b.committed_at DESC NULLS LAST,r.full_name,b.branch",
    ).bind(project).fetch_all(db).await?)
}

fn named_branch(question: &str, branch: &str) -> bool {
    question.contains(&format!("`{branch}`"))
        || question.contains(&format!("refs/heads/{branch}"))
        || ((branch.contains('/')
            || question.to_lowercase().contains("ветк")
            || question.to_lowercase().contains("branch"))
            && git::names_branch(question, branch))
}

pub(crate) fn overview_question(question: &str) -> bool {
    let lower = question.to_lowercase();
    [
        "архитектур",
        "структур",
        "как устроен проект",
        "как устроен код",
        "общая реализац",
        "полный проект",
        "весь проект",
        "architecture",
        "project overview",
        "project structure",
    ]
    .iter()
    .any(|clue| lower.contains(clue))
}

async fn matches(
    db: &mut PgConnection,
    branches: &[Branch],
    terms: String,
    exact_path: Option<&str>,
    limit: Option<i64>,
) -> Result<Vec<Hit>> {
    if branches.is_empty() || (terms.is_empty() && exact_path.is_none()) {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_as(
        "WITH scope AS (SELECT DISTINCT repository_id,branch FROM jsonb_to_recordset($1)
            AS s(repository_id uuid,branch text)),
         terms AS (SELECT CASE WHEN $2='' THEN ''::tsquery
            ELSE to_tsquery('pg_catalog.english',$2) || to_tsquery('pg_catalog.russian',$2) END AS query),
         body AS (
            SELECT DISTINCT ON (c.repository_id,c.sha) c.repository_id,c.sha,c.first_line,c.last_line,
              ts_rank(c.search,terms.query,32) AS score
            FROM repository_code_chunks c CROSS JOIN terms
            WHERE c.repository_id IN (SELECT repository_id FROM scope) AND c.search @@ terms.query
            ORDER BY c.repository_id,c.sha,score DESC,c.ordinal
         ), hits AS (
            SELECT p.repository_id,p.branch,p.path,coalesce(body.first_line,1) AS first_line,
              coalesce(body.last_line,15) AS last_line,
              (CASE WHEN p.path ~* '\\.(asset|unity|mat|prefab)$' THEN 0.65
                     WHEN p.path ~* '(^|/)(tests?|specs?)/' THEN 0.82 ELSE 1 END
              * (1.8*ts_rank(p.search,terms.query,32)+coalesce(body.score,0)) + path_match.score)::real AS score
            FROM scope s JOIN repository_code_paths p USING(repository_id,branch)
            JOIN repository_code_blobs b USING(repository_id,sha) CROSS JOIN terms
            CROSS JOIN LATERAL (SELECT CASE WHEN lower(p.path)=lower($3) THEN 6
                WHEN lower(right(p.path,length($3)+1))='/' || lower($3) THEN 5 ELSE 0 END AS score) path_match
            LEFT JOIN body ON body.repository_id=p.repository_id AND body.sha=p.sha
            WHERE b.content IS NOT NULL AND (p.search @@ terms.query OR body.sha IS NOT NULL OR path_match.score>0)
         ), ranked AS (
            SELECT *,row_number() OVER (PARTITION BY repository_id,branch ORDER BY score DESC,path) AS hit
            FROM hits
         )
         SELECT repository_id,branch,path,first_line,last_line,score FROM ranked WHERE hit<=5
         ORDER BY score DESC,path,repository_id,branch LIMIT $4",
    ).bind(sqlx::types::Json(branches)).bind(terms).bind(exact_path).bind(limit).fetch_all(db).await?)
}

pub(crate) async fn search_mcp(
    db: &PgPool,
    project: Uuid,
    query: &str,
    repository: Option<Uuid>,
    branch: Option<&str>,
) -> Result<Vec<SearchHit>> {
    let mut tx = db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut scope = branches(&mut tx, project).await?;
    scope.retain(|item| {
        repository.is_none_or(|id| id == item.repository_id)
            && branch.is_none_or(|name| name == item.branch)
    });
    let hits = matches(
        &mut tx,
        &scope,
        source_index::query_terms(query),
        Some(query.trim_matches('`')),
        Some(5),
    )
    .await?;
    let mut results = Vec::with_capacity(hits.len());
    for hit in hits {
        let branch = scope
            .iter()
            .find(|item| item.repository_id == hit.repository_id && item.branch == hit.branch)
            .ok_or_else(ApiError::missing)?;
        let file = files(&mut tx, branch, &[&hit.path])
            .await?
            .into_iter()
            .next()
            .ok_or_else(ApiError::missing)?;
        let start = hit.first_line as usize;
        let text = sources::line_range(&file.content, start, Some(hit.last_line as usize))
            .ok_or_else(ApiError::missing)?;
        let snippet: String = text.chars().take(2400).collect();
        let end = start + snippet.lines().count().saturating_sub(1);
        let mut url = href(branch, Some(&file.path));
        url.set_fragment(Some(&format!("L{start}-L{end}")));
        results.push(SearchHit {
            source: Source {
                kind: "repository_code".into(),
                title: format!("{}:{start}–{end} · {}", file.path, scope_title(branch)),
                href: url.into(),
                truncated: snippet.len() < file.content.len(),
                text: snippet,
            },
            repository_id: branch.repository_id,
            branch: branch.branch.clone(),
            commit_sha: branch.head.clone(),
            path: file.path,
            start_line: start,
            end_line: end,
        });
    }
    tx.commit().await?;
    Ok(results)
}

pub(crate) async fn pinned_file(
    db: &PgPool,
    project: Uuid,
    repository: Uuid,
    commit: &str,
    path: &str,
) -> Result<Option<(String, String)>> {
    let (allowed, blob, content) = sqlx::query_as::<_, (bool, Option<String>, Option<String>)>(
        "WITH tracked AS (
            SELECT b.branch,b.head FROM repository_code_branches b JOIN repositories r ON r.id=b.repository_id
            LEFT JOIN repository_branches observed ON observed.repository_id=b.repository_id AND observed.name=b.branch
            WHERE r.project_id=$1 AND r.id=$2 AND (r.track_all OR r.branch=b.branch)
                AND observed.deleted IS DISTINCT FROM true
         ), found AS (
            SELECT p.sha,b.content FROM tracked t JOIN repository_code_paths p USING(branch)
            JOIN repository_code_blobs b USING(repository_id,sha)
            WHERE t.head=$3 AND p.repository_id=$2 AND p.path=$4 AND b.content IS NOT NULL LIMIT 1
         )
         SELECT EXISTS(SELECT 1 FROM tracked WHERE head=$3 UNION ALL
            SELECT 1 FROM project_context_changes c JOIN tracked t ON t.branch=c.details->>'branch'
            WHERE c.project_id=$1 AND c.kind='branch.indexed' AND c.details->>'repository_id'=$2::uuid::text
              AND c.details->>'commit_sha'=$3),
            (SELECT sha FROM found),(SELECT content FROM found)",
    )
    .bind(project)
    .bind(repository)
    .bind(commit)
    .bind(path)
    .fetch_one(db)
    .await?;
    if !allowed {
        return Err(ApiError::missing());
    }
    Ok(blob.zip(content))
}

pub(crate) async fn search(
    db: &PgPool,
    project: Uuid,
    question: &str,
    query: &str,
    include_overview: bool,
) -> Result<Vec<Source>> {
    let mut tx = db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let scope = branches(&mut tx, project).await?;
    let named = scope
        .iter()
        .filter(|branch| named_branch(question, &branch.branch))
        .cloned()
        .collect::<Vec<_>>();
    let scope = if named.is_empty() {
        scope
    } else {
        named.clone()
    };
    if scope.is_empty() {
        return Ok(Vec::new());
    }
    let query = scope
        .iter()
        .filter(|branch| named_branch(question, &branch.branch))
        .fold(query.to_owned(), |query, branch| {
            query.replace(&branch.branch, " ")
        });
    let hits = matches(
        &mut tx,
        &scope,
        source_index::query_terms(&query),
        None,
        None,
    )
    .await?;
    if hits.is_empty() && !include_overview && named.is_empty() {
        return Ok(Vec::new());
    }
    let by_scope = |branch: &Branch| {
        hits.iter()
            .filter(|hit| hit.repository_id == branch.repository_id && hit.branch == branch.branch)
            .collect::<Vec<_>>()
    };
    let score = |branch: &Branch| {
        hits.iter()
            .find(|hit| hit.repository_id == branch.repository_id && hit.branch == branch.branch)
            .map_or(0.0, |hit| hit.score)
    };
    let mut selected = scope.iter().collect::<Vec<_>>();
    if named.is_empty() {
        selected.sort_by(|a, b| score(b).total_cmp(&score(a)));
        let mut seen = BTreeSet::new();
        selected.retain(|branch| seen.insert(branch.repository_id));
    }
    selected.truncate(4);
    let mut sources = Vec::new();
    let mut maps = Vec::new();
    let file_budget = if selected.len() == 1 { 4 } else { 2 };
    for branch in selected {
        let hits = by_scope(branch);
        let (files, map) = branch_context(&mut tx, branch, &hits, file_budget).await?;
        sources.extend(files);
        maps.push(map);
    }
    sources.extend(maps);
    tx.commit().await?;
    Ok(sources)
}

async fn catalog(db: &mut PgConnection, branch: &Branch) -> Result<Vec<Entry>> {
    Ok(sqlx::query_as(
        "SELECT p.path,b.symbols FROM repository_code_paths p JOIN repository_code_blobs b USING(repository_id,sha)
         WHERE p.repository_id=$1 AND p.branch=$2 AND b.content IS NOT NULL ORDER BY p.path",
    ).bind(branch.repository_id).bind(&branch.branch).fetch_all(db).await?)
}

async fn files(db: &mut PgConnection, branch: &Branch, paths: &[&str]) -> Result<Vec<File>> {
    Ok(sqlx::query_as(
        "SELECT p.path,b.content FROM repository_code_paths p JOIN repository_code_blobs b USING(repository_id,sha)
         WHERE p.repository_id=$1 AND p.branch=$2 AND p.path=ANY($3) AND b.content IS NOT NULL",
    ).bind(branch.repository_id).bind(&branch.branch).bind(paths).fetch_all(db).await?)
}

async fn branch_context(
    db: &mut PgConnection,
    branch: &Branch,
    hits: &[&Hit],
    max_files: usize,
) -> Result<(Vec<Source>, Source)> {
    let entries = catalog(db, branch).await?;
    let mut output = Vec::new();
    let mut paths = Vec::new();
    let fallback = entries
        .iter()
        .filter(|entry| {
            let name = entry
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&entry.path)
                .to_ascii_lowercase();
            name.starts_with("readme.") || name.starts_with("architecture.")
        })
        .map(|entry| entry.path.as_str());
    for path in hits
        .iter()
        .take(if max_files > 2 { 2 } else { 1 })
        .map(|hit| hit.path.as_str())
        .chain(fallback)
    {
        if !paths.contains(&path) && paths.len() < max_files.saturating_sub(1) {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        paths.extend(
            entries
                .iter()
                .filter(|entry| !entry.symbols.is_empty())
                .take(2)
                .map(|entry| entry.path.as_str()),
        );
    }
    let loaded = files(db, branch, &paths).await?;
    let mut identifiers = HashSet::new();
    let mut explicit = Vec::new();
    for path in &paths {
        if let Some(file) = loaded.iter().find(|file| file.path == *path) {
            let line = hits
                .iter()
                .find(|hit| hit.path == file.path)
                .map_or(1, |hit| hit.first_line);
            let (source, text) = file_source(branch, file, line);
            identifiers.extend(
                text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .filter(|token| token.len() >= 4),
            );
            output.push(source);
            explicit.push(*path);
        }
    }
    let mut related = entries
        .iter()
        .filter(|entry| !explicit.contains(&entry.path.as_str()))
        .map(|entry| {
            let stem = entry
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&entry.path)
                .split('.')
                .next()
                .unwrap_or("");
            let matches = entry
                .symbols
                .iter()
                .filter(|symbol| identifiers.contains(symbol.as_str()))
                .count();
            let score = 2 * matches + usize::from(stem.len() >= 5 && identifiers.contains(stem));
            (score, entry.path.as_str())
        })
        .filter(|(score, _)| *score > 0)
        .collect::<Vec<_>>();
    related.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    let mut remaining = related
        .into_iter()
        .map(|(_, path)| path)
        .collect::<Vec<_>>();
    remaining.extend(hits.iter().map(|hit| hit.path.as_str()));
    let mut new_paths = Vec::new();
    for path in remaining {
        if !explicit.contains(&path)
            && !new_paths.contains(&path)
            && paths.len() + new_paths.len() < max_files
        {
            new_paths.push(path);
        }
    }
    let loaded = files(db, branch, &new_paths).await?;
    for path in new_paths {
        if let Some(file) = loaded.iter().find(|file| file.path == path) {
            let line = hits
                .iter()
                .find(|hit| hit.path == path)
                .map_or(1, |hit| hit.first_line);
            output.push(file_source(branch, file, line).0);
        }
    }
    Ok((output, overview(branch, &entries)))
}

fn scope_title(branch: &Branch) -> String {
    format!(
        "{} · {} · {}",
        branch.full_name,
        branch.branch,
        &branch.head[..8]
    )
}

fn href(branch: &Branch, path: Option<&str>) -> url::Url {
    let mut url = url::Url::parse("https://github.com/").expect("fixed origin");
    {
        let mut segments = url.path_segments_mut().expect("hierarchical URL");
        segments
            .extend(branch.full_name.split('/'))
            .push(if path.is_some() { "blob" } else { "tree" })
            .push(&branch.head);
        if let Some(path) = path {
            segments.extend(path.split('/'));
        }
    }
    url
}

fn overview(branch: &Branch, entries: &[Entry]) -> Source {
    let mut folders: BTreeMap<String, usize> = BTreeMap::new();
    let mut root = Vec::new();
    let mut definitions = Vec::new();
    for entry in entries {
        if !entry.symbols.is_empty() {
            definitions.push(entry);
        }
        if let Some((directory, _)) = entry.path.rsplit_once('/') {
            let prefix = directory.split('/').take(4).collect::<Vec<_>>().join("/");
            *folders.entry(prefix).or_default() += 1;
        } else {
            root.push(entry.path.as_str());
        }
    }
    let mut folders = folders.into_iter().collect::<Vec<_>>();
    folders.sort_unstable_by(|(a, x), (b, y)| y.cmp(x).then(a.cmp(b)));
    let mut text = format!(
        "В репозитории проиндексировано {} текстовых файлов.",
        branch.indexed_files
    );
    if !root.is_empty() {
        text.push_str(&format!(
            "\nКорень: {}",
            root.into_iter().take(24).collect::<Vec<_>>().join(", ")
        ));
    }
    for (dir, count) in folders.into_iter().take(22) {
        text.push_str(&format!("\n{dir} ({count})"));
    }
    definitions.sort_by_key(|entry| {
        if entry.path.contains("/Runtime/") || entry.path.starts_with("src/") {
            0
        } else if entry.path.contains("/Editor/") || entry.path.contains("/Tests/") {
            2
        } else {
            1
        }
    });
    if !definitions.is_empty() {
        text.push_str("\nТипы и точки входа:");
        for entry in definitions.into_iter().take(12) {
            let row = format!(
                "\n{} — {}",
                entry.path,
                entry
                    .symbols
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            if text.len() + row.len() > 2400 {
                break;
            }
            text.push_str(&row);
        }
    }
    Source {
        kind: "repository_overview".into(),
        title: format!("Структура репозитория · {}", scope_title(branch)),
        href: href(branch, None).into(),
        text,
        truncated: false,
    }
}

fn file_source<'a>(branch: &Branch, file: &'a File, matched: i32) -> (Source, &'a str) {
    let full = file.content.len() <= FILE_CONTEXT;
    let first = if full {
        1
    } else {
        matched.saturating_sub(14).max(1)
    };
    let (start, end, last) = line_window(&file.content, first as usize, FILE_CONTEXT);
    let text = &file.content[start..end];
    let mut url = href(branch, Some(&file.path));
    url.set_fragment(Some(&format!("L{first}-L{last}")));
    let source = Source {
        kind: "repository_code".into(),
        title: format!("{}:{first}–{last} · {}", file.path, scope_title(branch)),
        href: url.into(),
        text: text.into(),
        truncated: !full,
    };
    (source, text)
}

fn line_window(content: &str, first: usize, budget: usize) -> (usize, usize, usize) {
    let skip = first.saturating_sub(1);
    let start = content
        .match_indices('\n')
        .take(skip)
        .last()
        .map_or(0, |(index, _)| index + 1);
    let end = content[start..]
        .char_indices()
        .take_while(|(offset, _)| *offset <= budget)
        .map(|(offset, ch)| offset + ch.len_utf8())
        .last()
        .unwrap_or(0)
        + start;
    let last = first
        + content[start..end]
            .trim_end_matches('\n')
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
    (start, end, last)
}

pub(crate) async fn project_log(db: &PgPool, project: Uuid, question: &str) -> Result<Vec<Source>> {
    static LOG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^project[-_ ]?log\.(md|txt|markdown)$").expect("log path")
    });
    let mut tx = db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut branches = branches(&mut tx, project).await?;
    let named = branches
        .iter()
        .any(|branch| named_branch(question, &branch.branch));
    if named {
        branches.retain(|branch| named_branch(question, &branch.branch));
    }
    let mut logs = Vec::new();
    for branch in branches {
        let entries = catalog(&mut tx, &branch).await?;
        if let Some(path) = entries
            .iter()
            .map(|entry| entry.path.as_str())
            .find(|path| LOG.is_match(path.rsplit('/').next().unwrap_or(path)))
            && let Some(file) = files(&mut tx, &branch, &[path]).await?.into_iter().next()
        {
            logs.push(Source {
                kind: "project_log".into(),
                title: format!("{path} · {}", scope_title(&branch)),
                href: href(&branch, Some(path)).into(),
                text: file.content,
                truncated: false,
            });
            if !named || logs.len() == 4 {
                break;
            }
        }
    }
    tx.commit().await?;
    Ok(logs)
}

pub(crate) async fn available(db: &PgPool, project: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM repository_code_branches b JOIN repositories r ON r.id=b.repository_id
            WHERE r.project_id=$1 AND (r.track_all OR r.branch=b.branch) AND b.indexed_files>0)",
    ).bind(project).fetch_one(db).await?)
}
