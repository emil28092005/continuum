use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::LazyLock,
    time::Duration,
};

use base64::Engine;
use chrono::{DateTime, Utc};
use futures_util::{StreamExt, TryStreamExt, stream};
use regex::Regex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    App, Result, fixture, git, git_import,
    intelligence::{Failure, looks_sensitive},
};

type IndexResult<T> = std::result::Result<T, Failure>;

pub(crate) const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 3000;
const MAX_TREE_BYTES: usize = 8 * 1024 * 1024;
const CHUNK_CHARS: usize = 2000;
const CHUNK_LINES: usize = 55;

#[derive(Serialize)]
struct BlobText {
    sha: String,
    content: Option<String>,
    symbols: Vec<String>,
    chunks: Vec<Chunk>,
}

#[derive(Serialize)]
struct Chunk {
    ordinal: i32,
    first_line: i32,
    last_line: i32,
    body_terms: String,
}

#[derive(Serialize)]
struct FilePath {
    path: String,
    sha: String,
    path_terms: String,
}

struct Update {
    branch: String,
    head: String,
    committed_at: Option<DateTime<Utc>>,
    paths: Vec<FilePath>,
    blobs: Vec<BlobText>,
    indexed: i32,
    skipped: i32,
}

pub(crate) struct Snapshot {
    branches: Vec<String>,
    update: Option<Update>,
    pub(crate) more: bool,
}

#[derive(Deserialize)]
struct Tree {
    tree: Vec<Entry>,
    truncated: bool,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    mode: String,
    sha: String,
    size: Option<usize>,
}

#[derive(Deserialize)]
struct Blob {
    sha: String,
    encoding: String,
    content: String,
}

struct Repository<'a> {
    app: &'a App,
    project: Uuid,
    name: String,
}

impl Repository<'_> {
    async fn get<T: DeserializeOwned>(&self, path: &[&str]) -> IndexResult<T> {
        let url = git::github_endpoint(self.app, &self.name, path);
        Ok(git_import::read(self.app, self.project, &self.name, url)
            .await?
            .0)
    }

    async fn tree(&self, sha: &str, recursive: bool) -> IndexResult<Tree> {
        let mut url = git::github_endpoint(self.app, &self.name, &["git", "trees", sha]);
        if recursive {
            url.query_pairs_mut().append_pair("recursive", "1");
        }
        Ok(
            git_import::read_limited(self.app, self.project, &self.name, url, MAX_TREE_BYTES)
                .await?
                .0,
        )
    }

    async fn entries(&self, sha: &str) -> IndexResult<Vec<Entry>> {
        let tree = self.tree(sha, true).await?;
        if !tree.truncated {
            return Ok(tree.tree);
        }

        // GitHub bounds its recursive listing. Walk individual trees when it is incomplete.
        let mut pending = VecDeque::from([(String::new(), sha.to_owned())]);
        let mut entries = Vec::new();
        let mut visited = 0;
        while let Some((directory, sha)) = pending.pop_front() {
            let tree = self.tree(&sha, false).await?;
            visited += 1;
            if tree.truncated || visited > 1200 {
                return Err(Failure::permanent(
                    "Дерево GitHub слишком велико для полного обхода.",
                ));
            }
            for mut item in tree.tree {
                item.path = format!("{directory}{}", item.path);
                if item.mode == "040000" {
                    if git::oid(&item.sha) && allowed_path(&item.path) {
                        pending.push_back((format!("{}/", item.path), item.sha));
                    }
                } else if source_file(&item) {
                    entries.push(item);
                }
            }
        }
        Ok(entries)
    }

    async fn branches(
        &self,
        configured: &str,
        track_all: bool,
    ) -> IndexResult<Vec<git_import::RemoteBranch>> {
        if !track_all {
            return Ok(vec![self.get(&["branches", configured]).await?]);
        }
        let mut branches = BTreeMap::new();
        for page in 1.. {
            let mut url = git::github_endpoint(self.app, &self.name, &["branches"]);
            url.query_pairs_mut()
                .append_pair("per_page", "100")
                .append_pair("page", &page.to_string());
            let (items, more) = git_import::read::<Vec<git_import::RemoteBranch>>(
                self.app,
                self.project,
                &self.name,
                url,
            )
            .await?;
            for item in items {
                if git::branch_name(&item.name) && git::oid(&item.commit.sha) {
                    branches.insert(item.name.clone(), item);
                }
            }
            if !more {
                break;
            }
        }
        Ok(branches.into_values().collect())
    }

    async fn read_blob(&self, entry: Entry) -> IndexResult<BlobText> {
        let blob: Blob = self.get(&["git", "blobs", &entry.sha]).await?;
        if blob.sha != entry.sha || blob.encoding != "base64" {
            return Err(Failure::retry("GitHub вернул некорректный исходный файл."));
        }
        let encoded = blob
            .content
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect::<Vec<_>>();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| Failure::retry("GitHub вернул повреждённый исходный файл."))?;
        if Some(bytes.len()) != entry.size {
            return Err(Failure::retry(
                "Размер исходного файла изменился при чтении GitHub.",
            ));
        }
        let content = String::from_utf8(bytes).ok().filter(|text| {
            !text.trim().is_empty()
                && !text.contains('\0')
                && !looks_sensitive(text)
                && !text.starts_with("version https://git-lfs.github.com/spec/")
        });
        let (symbols, chunks) = content.as_deref().map_or_else(
            || (Vec::new(), Vec::new()),
            |text| (symbols(text), chunk_file(text)),
        );
        Ok(BlobText {
            sha: entry.sha,
            content,
            symbols,
            chunks,
        })
    }
}

pub(crate) async fn queue(
    db: &mut PgConnection,
    project: Uuid,
    repository: Uuid,
    restart: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO jobs(id,project_id,kind,input_id)
         SELECT $1,r.project_id,'source_index',r.id FROM repositories r JOIN projects p ON p.id=r.project_id
         WHERE r.project_id=$2 AND r.id=$3 AND NOT (p.demo AND r.full_name=$4)
         ON CONFLICT(kind,input_id) DO UPDATE SET status='queued',run_at=now(),attempts=0,last_error=NULL,
             lease_token=NULL,lease_until=NULL
         WHERE $5 OR jobs.status IN ('failed','succeeded')",
    ).bind(Uuid::new_v4()).bind(project).bind(repository).bind(fixture::REPOSITORY).bind(restart)
        .execute(db).await?;
    Ok(())
}

pub(crate) async fn fetch(app: &App, project: Uuid, repository: Uuid) -> IndexResult<Snapshot> {
    tokio::time::timeout(Duration::from_secs(175), snapshot(app, project, repository))
        .await
        .map_err(|_| Failure::retry("GitHub не успел отдать исходники."))?
}

async fn snapshot(app: &App, project: Uuid, repository: Uuid) -> IndexResult<Snapshot> {
    let (name, configured, track_all) = sqlx::query_as::<_, (String, String, bool)>(
        "SELECT full_name,branch,track_all FROM repositories WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(repository)
    .fetch_one(&app.db)
    .await?;
    if !git::repo_name(&name) {
        return Err(Failure::permanent(
            "Проверьте имя подключённого репозитория GitHub.",
        ));
    }
    let remote = Repository { app, project, name };
    let branches = remote.branches(&configured, track_all).await?;
    let mut scope = Snapshot {
        branches: branches.iter().map(|item| item.name.clone()).collect(),
        update: None,
        more: false,
    };
    let previous: BTreeMap<String, String> =
        sqlx::query_as("SELECT branch,head FROM repository_code_branches WHERE repository_id=$1")
            .bind(repository)
            .fetch_all(&app.db)
            .await?
            .into_iter()
            .collect();
    let mut pending = branches.into_iter().filter(|item| {
        git::branch_name(&item.name)
            && git::oid(&item.commit.sha)
            && previous.get(&item.name) != Some(&item.commit.sha)
    });
    let Some(item) = pending.next() else {
        return Ok(scope);
    };
    scope.more = pending.next().is_some();
    scope.update = Some(read_branch(&remote, repository, item).await?);
    Ok(scope)
}

async fn read_branch(
    remote: &Repository<'_>,
    repository: Uuid,
    item: git_import::RemoteBranch,
) -> IndexResult<Update> {
    let head = item.commit.sha;
    let commit: Value = remote.get(&["git", "commits", &head]).await?;
    let tree = commit["tree"]["sha"]
        .as_str()
        .filter(|sha| git::oid(sha))
        .ok_or_else(|| Failure::retry("GitHub не вернул дерево исходников коммита."))?;
    let committed_at = commit["committer"]["date"]
        .as_str()
        .and_then(|date| date.parse::<DateTime<Utc>>().ok());
    let mut entries = remote.entries(tree).await?;
    entries.retain(source_file);
    entries.sort_unstable_by(|a, b| {
        file_priority(&a.path)
            .cmp(&file_priority(&b.path))
            .then(a.path.cmp(&b.path))
    });
    let mut items = Vec::new();
    let mut skipped = 0;
    let mut bytes = 0;
    for entry in entries {
        let size = entry.size.unwrap_or(usize::MAX);
        if size > MAX_FILE_BYTES || bytes + size > MAX_TOTAL_BYTES || items.len() >= MAX_FILES {
            skipped += 1;
        } else {
            bytes += size;
            items.push(entry);
        }
    }
    let shas = items
        .iter()
        .map(|entry| entry.sha.clone())
        .collect::<Vec<_>>();
    let mut known: BTreeMap<String, bool> = sqlx::query_as(
        "SELECT sha,content IS NOT NULL FROM repository_code_blobs WHERE repository_id=$1 AND sha=ANY($2)",
    ).bind(repository).bind(shas).fetch_all(&remote.app.db).await?.into_iter().collect();
    let paths = items
        .iter()
        .map(|item| FilePath {
            path_terms: normalized(&item.path),
            path: item.path.clone(),
            sha: item.sha.clone(),
        })
        .collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    let fetch = items
        .into_iter()
        .filter(|entry| !known.contains_key(&entry.sha) && seen.insert(entry.sha.clone()));
    let blobs = stream::iter(fetch.map(|entry| remote.read_blob(entry)))
        .buffer_unordered(8)
        .try_collect::<Vec<_>>()
        .await?;
    known.extend(
        blobs
            .iter()
            .map(|blob| (blob.sha.clone(), blob.content.is_some())),
    );
    let indexed = paths.iter().filter(|path| known[&path.sha]).count() as i32;
    Ok(Update {
        branch: item.name,
        head,
        committed_at,
        skipped: skipped + paths.len() as i32 - indexed,
        paths,
        blobs,
        indexed,
    })
}

pub(crate) async fn store(
    db: &mut PgConnection,
    repository: Uuid,
    snapshot: Snapshot,
) -> Result<()> {
    sqlx::query(
        "DELETE FROM repository_code_branches WHERE repository_id=$1 AND NOT branch=ANY($2)",
    )
    .bind(repository)
    .bind(snapshot.branches)
    .execute(&mut *db)
    .await?;
    if let Some(update) = snapshot.update {
        sqlx::query(
            "INSERT INTO repository_code_branches(repository_id,branch,head,committed_at,indexed_files,skipped_files)
             VALUES($1,$2,$3,$4,$5,$6)
             ON CONFLICT(repository_id,branch) DO UPDATE SET head=excluded.head,committed_at=excluded.committed_at,
               indexed_files=excluded.indexed_files,skipped_files=excluded.skipped_files,indexed_at=now()",
        ).bind(repository).bind(&update.branch).bind(update.head).bind(update.committed_at)
          .bind(update.indexed).bind(update.skipped).execute(&mut *db).await?;
        let blobs = sqlx::types::Json(update.blobs);
        sqlx::query(
            "INSERT INTO repository_code_blobs(repository_id,sha,content,symbols)
             SELECT $1,b.sha,b.content,b.symbols
             FROM jsonb_to_recordset($2) AS b(sha text, content text, symbols text[])
             ON CONFLICT DO NOTHING",
        )
        .bind(repository)
        .bind(&blobs)
        .execute(&mut *db)
        .await?;
        sqlx::query(
            "INSERT INTO repository_code_chunks(repository_id,sha,ordinal,first_line,last_line,body_terms)
             SELECT $1,b.sha,c.ordinal,c.first_line,c.last_line,c.body_terms
             FROM jsonb_to_recordset($2) AS b(sha text, chunks jsonb)
             CROSS JOIN LATERAL jsonb_to_recordset(b.chunks) AS c(ordinal int,first_line int,last_line int,body_terms text)
             ON CONFLICT DO NOTHING",
        ).bind(repository).bind(&blobs).execute(&mut *db).await?;
        sqlx::query("DELETE FROM repository_code_paths WHERE repository_id=$1 AND branch=$2")
            .bind(repository)
            .bind(&update.branch)
            .execute(&mut *db)
            .await?;
        sqlx::query(
            "INSERT INTO repository_code_paths(repository_id,branch,path,sha,path_terms)
             SELECT $1,$2,p.path,p.sha,p.path_terms
             FROM jsonb_to_recordset($3) AS p(path text,sha text,path_terms text)",
        )
        .bind(repository)
        .bind(update.branch)
        .bind(sqlx::types::Json(update.paths))
        .execute(&mut *db)
        .await?;
    }
    if !snapshot.more {
        sqlx::query(
            "DELETE FROM repository_code_blobs b WHERE repository_id=$1 AND NOT EXISTS (
               SELECT 1 FROM repository_code_paths p WHERE p.repository_id=b.repository_id AND p.sha=b.sha)",
        ).bind(repository).execute(db).await?;
    }
    Ok(())
}

fn file_priority(path: &str) -> u8 {
    match path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("asset" | "prefab" | "unity" | "mat") => 1,
        _ => 0,
    }
}

fn allowed_path(path: &str) -> bool {
    git::file_path(path, false).is_ok()
        && !path.split('/').any(|part| {
            matches!(
                part,
                "node_modules" | "vendor" | "target" | ".venv" | "dist" | ".next"
            )
        })
        && !matches!(
            path.split('/').next(),
            Some("Library" | "Temp" | "Logs" | "UserSettings" | "Builds")
        )
}

fn source_file(entry: &Entry) -> bool {
    if !matches!(entry.mode.as_str(), "100644" | "100755")
        || !git::oid(&entry.sha)
        || !allowed_path(&entry.path)
    {
        return false;
    }
    let name = entry
        .path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "package-lock.json" | "composer.lock" | "npm-shrinkwrap.json" | "pnpm-lock.yaml"
    ) || name.contains(".min.")
    {
        return false;
    }
    matches!(
        name.as_str(),
        "dockerfile" | "makefile" | "rakefile" | "gemfile"
    ) || matches!(
        name.rsplit_once('.').map(|(_, extension)| extension),
        Some(
            "asset"
                | "asmdef"
                | "asmref"
                | "cginc"
                | "c"
                | "cc"
                | "cpp"
                | "cs"
                | "css"
                | "gd"
                | "go"
                | "h"
                | "hpp"
                | "hlsl"
                | "html"
                | "ini"
                | "inputactions"
                | "java"
                | "js"
                | "json"
                | "jsx"
                | "kt"
                | "lua"
                | "markdown"
                | "mat"
                | "md"
                | "mdx"
                | "mjs"
                | "php"
                | "prefab"
                | "proto"
                | "ps1"
                | "py"
                | "rb"
                | "rs"
                | "sh"
                | "shader"
                | "sql"
                | "svelte"
                | "swift"
                | "toml"
                | "ts"
                | "tsx"
                | "txt"
                | "unity"
                | "uss"
                | "uxml"
                | "vue"
                | "wgsl"
                | "xml"
                | "yaml"
                | "yml"
        )
    )
}

fn symbols(text: &str) -> Vec<String> {
    static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?m)^[^\n;{}]*?\b(?:class|interface|struct|record(?:\s+(?:class|struct))?|enum|trait|type|func|fn|def|function)\s+([A-Za-z_][A-Za-z_0-9]*)\b",
    ).expect("source declaration pattern")
    });
    let mut names = BTreeSet::new();
    for capture in DECLARATION.captures_iter(text).take(80) {
        names.insert(capture[1].to_owned());
    }
    names.into_iter().collect()
}

pub(crate) fn normalized(text: &str) -> String {
    static ACRONYM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\p{Lu})(\p{Lu}\p{Ll})").unwrap());
    static CAMEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([\p{Ll}\d])(\p{Lu})").unwrap());
    let text = ACRONYM.replace_all(text, "$1 $2");
    CAMEL
        .replace_all(&text, "$1 $2")
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| (2..=80).contains(&word.chars().count()))
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn chunk_file(text: &str) -> Vec<Chunk> {
    let mut lines = Vec::new();
    for (offset, mut line) in text.lines().enumerate() {
        while let Some((end, _)) = line.char_indices().nth(CHUNK_CHARS) {
            lines.push((offset as i32 + 1, &line[..end], CHUNK_CHARS));
            line = &line[end..];
        }
        lines.push((offset as i32 + 1, line, line.chars().count()));
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        let mut end = start + 1;
        let mut chars = lines[start].2;
        while end < lines.len()
            && end - start < CHUNK_LINES
            && chars + 1 + lines[end].2 <= CHUNK_CHARS
        {
            chars += 1 + lines[end].2;
            end += 1;
        }
        let content = lines[start..end]
            .iter()
            .map(|line| line.1)
            .collect::<Vec<_>>()
            .join("\n");
        if !content.trim().is_empty() {
            chunks.push(Chunk {
                ordinal: chunks.len() as i32,
                first_line: lines[start].0,
                last_line: lines[end - 1].0,
                body_terms: normalized(&content),
            });
        }
        start = if end == lines.len() || end - start <= 5 {
            end
        } else {
            end - 4
        };
    }
    chunks
}

pub(crate) fn query_terms(question: &str) -> String {
    let words = normalized(question);
    let stop = [
        "как",
        "где",
        "это",
        "что",
        "проект",
        "игре",
        "работает",
        "какие",
        "какой",
        "можно",
        "найди",
        "код",
        "из",
        "по",
        "для",
        "при",
        "или",
        "the",
        "does",
        "game",
        "code",
        "project",
        "how",
        "where",
        "branch",
        "ветка",
        "ветке",
        "ветки",
    ];
    let mut terms = Vec::new();
    for word in words.split_whitespace().filter(|word| !stop.contains(word)) {
        if !terms.contains(&word) {
            terms.push(word);
        }
        if terms.len() == 18 {
            break;
        }
    }
    terms.join(" | ")
}
