use std::{convert::Infallible, sync::LazyLock, time::Duration};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::sse::{Event, KeepAlive, Sse},
    routing::get,
};
use futures_util::{Stream, StreamExt, stream};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    ApiError, App, Result,
    auth::Session,
    context_bank, git,
    intelligence::{self, Failure, StreamingPrompt},
    repository_context,
    sources::{self, Source},
    validate_text, worker,
    workspace::{Project, Role},
};

const PROMPT: &str = include_str!("../prompts/answer-v2.txt");
static CONTEXT_REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?iu)^(?:пожалуйста[, ]+|please +)?(?:(?:создай|сделай|собери|подготовь|сохрани)\s+(?:(?:новый|новую)\s+)?(?:контекст(?:ный\s+(?:файл|артефакт))?|(?:файл|артефакт)(?:\s+контекста)?)|(?:create|write|generate|save)\s+(?:(?:a|the)\s+)?(?:context\s+)?(?:file|artifact))(?:[^\p{L}\p{N}_]|$)",
).expect("static context command")
});

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/projects/{project}/assistant/turns",
            get(history).post(ask),
        )
        .route(
            "/projects/{project}/assistant/turns/{turn}/stream",
            get(turn_stream),
        )
        .route(
            "/projects/{project}/assistant/capabilities",
            get(capabilities),
        )
}

async fn history(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Vec<Value>>> {
    let mut db = app.db.acquire().await?;
    Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let turns=sqlx::query_scalar(
        "SELECT to_jsonb(o) FROM (
           SELECT * FROM (
             SELECT t.id,t.question,t.file_path,t.answer,t.citations,t.created_at,j.status,j.last_error,
                    CASE WHEN p.ai_enabled AND j.status='running' AND j.lease_until>now()
                         AND j.lease_token=t.preview_lease THEN t.preview END AS preview,
                    CASE WHEN f.id IS NOT NULL THEN jsonb_build_object('id',f.id,'filename',f.filename) END AS context_file,
                    NULL::jsonb AS draft,NULL::integer AS revision,NULL::uuid AS task_id
             FROM assistant_turns t JOIN jobs j ON j.kind='answer' AND j.input_id=t.id
             JOIN projects p ON p.id=t.project_id
             LEFT JOIN assistant_context_files f ON f.id=t.id AND f.project_id=t.project_id
             WHERE t.project_id=$1 AND t.user_id=$2
             UNION ALL
             SELECT d.id,d.message,NULL,NULL,'[]'::jsonb,d.created_at,coalesce(j.status,'succeeded'),j.last_error,
                    NULL,NULL,d.content,d.revision,d.task_id
             FROM task_drafts d LEFT JOIN jobs j ON j.kind='task_draft' AND j.input_id=d.id
             WHERE d.project_id=$1 AND d.user_id=$2
           ) chat ORDER BY created_at DESC,id DESC LIMIT 50
         ) o ORDER BY o.created_at,o.id",
    ).bind(project).bind(session.id).fetch_all(&mut *db).await?;
    Ok(Json(turns))
}

async fn turn_state(app: &App, session: &Session, project: Uuid, turn: Uuid) -> Result<Value> {
    let mut db = app.db.begin().await?;
    session.active(&mut db).await?;
    let access = Project::access(&mut db, project, session.id, Role::Viewer).await?;
    let state = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',t.id,'answer',t.answer,'citations',t.citations,
            'status',j.status,'last_error',j.last_error,'preview',
              CASE WHEN $4 AND j.status='running' AND j.lease_until>now()
                   AND j.lease_token=t.preview_lease THEN t.preview END,
            'context_file',CASE WHEN f.id IS NOT NULL THEN jsonb_build_object('id',f.id,'filename',f.filename) END)
         FROM assistant_turns t JOIN jobs j ON j.kind='answer' AND j.input_id=t.id
         LEFT JOIN assistant_context_files f ON f.id=t.id AND f.project_id=t.project_id
         WHERE t.project_id=$1 AND t.user_id=$2 AND t.id=$3",
    )
    .bind(project).bind(session.id).bind(turn).bind(access.ai_enabled)
    .fetch_one(&mut *db).await?;
    db.commit().await?;
    Ok(state)
}

async fn turn_stream(
    State(app): State<App>,
    Path((project, turn)): Path<(Uuid, Uuid)>,
    session: Session,
) -> Result<(
    HeaderMap,
    Sse<impl Stream<Item = std::result::Result<Event, Infallible>>>,
)> {
    let initial = turn_state(&app, &session, project, turn).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let updates = stream::unfold(
        (app, session, Some(initial), None),
        move |(app, session, first, last): (_, _, _, Option<Value>)| async move {
            if last.as_ref().is_some_and(|state| {
                matches!(state["status"].as_str(), Some("succeeded" | "failed"))
            }) {
                return None;
            }
            let next = match first {
                Some(initial) => initial,
                None => loop {
                    tokio::time::sleep(Duration::from_millis(240)).await;
                    if tokio::time::Instant::now() >= deadline {
                        return None;
                    }
                    let state = turn_state(&app, &session, project, turn).await.ok()?;
                    if last.as_ref() != Some(&state) {
                        break state;
                    }
                },
            };
            Some((
                Ok(Event::default().data(next.to_string())),
                (app, session, None, Some(next)),
            ))
        },
    );
    let mut headers = HeaderMap::new();
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok((headers, Sse::new(updates).keep_alive(KeepAlive::default())))
}

async fn capabilities(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
) -> Result<Json<Value>> {
    let mut db = app.db.acquire().await?;
    let access = Project::access(&mut db, project, session.id, Role::Viewer).await?;
    Ok(Json(
        json!({"text": describe(&mut db, &app, &access).await?}),
    ))
}

async fn describe(
    db: &mut PgConnection,
    app: &App,
    access: &Project,
) -> std::result::Result<String, sqlx::Error> {
    let git = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM repositories WHERE project_id=$1)",
    )
    .bind(access.id)
    .fetch_one(db)
    .await?;
    let mut lines = vec![
        "Я ассистент проекта в Continuum. Помогаю находить информацию в опубликованных требованиях, задачах и файлах проекта. В ответах указываю источники.",
        if git {
            "Репозиторий GitHub подключён. Доступ к нему и к инструментам MCP — на чтение."
        } else {
            "Администратор может подключить GitHub во вкладке Git в обзоре проекта. Доступ к GitHub и к инструментам MCP — на чтение."
        },
    ];
    if access.role == "viewer" {
        lines.push("С вашей ролью доступны чтение проекта и вопросы ассистенту.");
    } else {
        lines.push("Из сообщения можно подготовить черновик задачи. Участник проверяет поля и сам нажимает «Сохранить задачу».");
        lines.push(
            "По просьбе участника создаю текстовый файл и сохраняю его в банке контекста проекта.",
        );
    }
    if matches!(access.role.as_str(), "admin" | "owner") {
        lines.push("Настройки GitHub находятся в «Обзор проекта → Git». Приглашения доступны в разделе «Команда» из меню проекта.");
    }
    if !access.ai_enabled || !app.config.llm_ready() {
        lines.push("DeepSeek для проекта выключен или ещё не настроен. Обычные задачи и ручные черновики доступны участникам.");
    }
    Ok(lines.join("\n\n"))
}

#[derive(Deserialize)]
struct Question {
    question: String,
    repository_id: Option<Uuid>,
    file_path: Option<String>,
    #[serde(default)]
    create_context: bool,
}

async fn ask(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
    Json(body): Json<Question>,
) -> Result<(StatusCode, Json<Value>)> {
    let question = validate_text(&body.question, 1200, "Вопрос")?;
    let create_context = body.create_context || CONTEXT_REQUEST.is_match(&question);
    let file = body
        .file_path
        .as_deref()
        .map(|path| git::file_path(path, false))
        .transpose()?;
    if file.is_some() != body.repository_id.is_some() {
        return Err(ApiError::bad("Для файла укажите репозиторий и путь."));
    }
    let mut tx = app.db.begin().await?;
    let role = if create_context {
        Role::Member
    } else {
        Role::Viewer
    };
    let access = Project::access(&mut tx, project, session.id, role).await?;
    Project::lock(&mut tx, project).await?;
    if !access.ai_enabled || !app.config.llm_ready() {
        return Err(ApiError::conflict(
            "В настройках проекта нужно разрешить обработку запросов через DeepSeek.",
        ));
    }
    if let Some(repo) = body.repository_id {
        sqlx::query("SELECT id FROM repositories WHERE project_id=$1 AND id=$2")
            .bind(project)
            .bind(repo)
            .fetch_one(&mut *tx)
            .await?;
    }
    let running=sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT 1 FROM assistant_turns a JOIN jobs j ON j.input_id=a.id AND j.kind='answer'
         WHERE a.project_id=$1 AND a.user_id=$2 AND j.status IN ('queued','running','retry_wait'))",
    ).bind(project).bind(session.id).fetch_one(&mut *tx).await?;
    if running {
        return Err(ApiError::conflict("Дождитесь ответа на предыдущий вопрос."));
    }
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO assistant_turns(id,project_id,user_id,question,repository_id,file_path,create_context) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(id).bind(project).bind(session.id).bind(question).bind(body.repository_id).bind(file).bind(create_context)
        .execute(&mut *tx).await?;
    worker::enqueue(&mut tx, project, "answer", id).await?;
    tx.commit().await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"id":id}))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    answer: String,
    insufficient: bool,
    citations: Vec<Quote>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Quote {
    source: usize,
    quote: String,
}

pub struct Answer {
    pub text: String,
    pub citations: Value,
    pub file: Option<(Uuid, context_bank::File)>,
}

fn combine(reply: Reply, items: &[Source]) -> std::result::Result<Answer, Failure> {
    if reply.answer.trim().is_empty()
        || reply.answer.chars().count() > 5000
        || reply.citations.len() > 8
        || (!reply.insufficient && reply.citations.is_empty())
    {
        return Err(Failure::invalid());
    }
    let mut citations = Vec::new();
    for citation in reply.citations {
        let source = citation
            .source
            .checked_sub(1)
            .and_then(|index| items.get(index))
            .ok_or_else(Failure::invalid)?;
        if citation.quote.trim().is_empty()
            || citation.quote.chars().count() > 350
            || !source.text.contains(&citation.quote)
        {
            return Err(Failure::invalid());
        }
        citations.push(json!({"title":source.title,"kind":source.kind,"href":source.href,"quote":citation.quote}));
    }
    Ok(Answer {
        text: reply.answer,
        citations: json!(citations),
        file: None,
    })
}

fn likely_path(question: &str) -> Option<&str> {
    question
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| {
                matches!(
                    c,
                    '`' | '\'' | '"' | ',' | '?' | '!' | '(' | ')' | ':' | ';'
                )
            })
        })
        .find(|word| {
            word.contains('.')
                && [
                    ".md", ".txt", ".rs", ".js", ".ts", ".tsx", ".jsx", ".cs", ".py", ".toml",
                    ".yaml", ".yml", ".json", ".cpp", ".go",
                ]
                .iter()
                .any(|extension| word.ends_with(extension))
                && git::file_path(word, false).is_ok()
        })
}

fn asks_branch_head(question: &str) -> bool {
    question.contains("ветк")
        || question.to_lowercase().contains("branch")
        || question.contains("SHA")
}

async fn git_source(app: &App, project: Uuid, question: &str) -> Vec<Source> {
    let Ok(mut db) = app.db.acquire().await else {
        return Vec::new();
    };
    let Ok(repos) = git::project_repositories(&mut db, project).await else {
        return Vec::new();
    };
    drop(db);
    if asks_project_log(question) {
        if let Ok(logs) = repository_context::project_log(&app.db, project, question).await
            && !logs.is_empty()
        {
            return logs;
        }
        let candidates = repos
            .iter()
            .filter_map(|repo| repo["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()))
            .take(4);
        let scan = async {
            let logs =
                stream::iter(candidates.map(|repo| git::project_log(app, project, repo, question)))
                    .buffered(4)
                    .filter_map(std::future::ready);
            futures_util::pin_mut!(logs);
            logs.next().await.into_iter().collect()
        };
        return tokio::time::timeout(Duration::from_secs(8), scan)
            .await
            .unwrap_or_default();
    }
    let Some(repo) = repos.first() else {
        return Vec::new();
    };
    let Some(id) = repo["id"].as_str().and_then(|id| Uuid::parse_str(id).ok()) else {
        return Vec::new();
    };
    let branch = repo["branch"]
        .as_str()
        .filter(|branch| !branch.is_empty())
        .unwrap_or("основная ветка GitHub");
    let head = repo["head"]
        .as_str()
        .unwrap_or("Ветка ещё не наблюдалась через push.");
    let mut result = Vec::new();
    if asks_branch_head(question) {
        result.push(Source {
            kind: "repository".into(),
            title: repo["full_name"].as_str().unwrap_or("GitHub").into(),
            href: "#overview/git".into(),
            text: format!("Ветка {branch}. Наблюдаемый SHA: {head}"),
            truncated: false,
        });
    }
    let root = async {
        if let Some(path) = likely_path(question) {
            return git::repository_file(app, project, id, path).await.ok();
        }
        let items = git::list_files(app, project, id, "").await.ok()?;
        let path = items
            .iter()
            .filter_map(|item| item["path"].as_str())
            .find(|path| path.eq_ignore_ascii_case("readme.md"))?;
        git::repository_file(app, project, id, path).await.ok()
    };
    if let Ok(Some(file)) = tokio::time::timeout(Duration::from_secs(8), root).await {
        result.push(file);
    }
    result
}

fn asks_project_log(question: &str) -> bool {
    let lower = question.to_lowercase();
    let words = lower
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    words.contains(&"projectlog")
        || words.windows(2).any(|pair| {
            pair == ["project", "log"]
                || (pair[0].starts_with("журнал") && pair[1].starts_with("проект"))
        })
}

fn shorten_sources(items: &mut Vec<Source>, question: &str) {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\|\s*(\d{2})\.(\d{2})\.(\d{4})\s+(\d{2}:\d{2})")
            .expect("static project log date")
    });
    let terms = sources::keywords(question);
    let mut repository_remaining = 35_000usize;
    let mut project_remaining = 15_000usize;
    for source in items.iter_mut() {
        if source.kind == "project_log" && source.text.chars().count() > 5900 {
            let mut dated = source
                .text
                .lines()
                .filter_map(|line| {
                    let date = DATE.captures(line)?;
                    let lower = line.to_lowercase();
                    let relevance = terms
                        .iter()
                        .filter(|term| lower.contains(term.as_str()))
                        .count();
                    Some((
                        relevance,
                        format!("{}{}{}{}", &date[3], &date[2], &date[1], &date[4]),
                        line,
                    ))
                })
                .collect::<Vec<_>>();
            if !dated.is_empty() {
                dated.sort_unstable_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
                let header = source.text.lines().take(3).collect::<Vec<_>>().join("\n");
                let lines = dated
                    .into_iter()
                    .take(14)
                    .map(|(_, _, line)| line)
                    .collect::<Vec<_>>()
                    .join("\n");
                source.text = format!("{header}\n\n…\n\n{lines}");
                source.truncated = true;
            }
        }
        let limit = match source.kind.as_str() {
            "project_log" => 5900,
            "repository_code" => 6800,
            "repository_overview" | "repository_file" | "context_file" => 2600,
            _ => 1150,
        };
        let remaining = if matches!(
            source.kind.as_str(),
            "repository_code" | "repository_overview"
        ) {
            &mut repository_remaining
        } else {
            &mut project_remaining
        };
        let mut end = 0;
        for (offset, ch) in source.text.char_indices().take(limit) {
            let next = offset + ch.len_utf8();
            if next > *remaining {
                break;
            }
            end = next;
        }
        source.truncated |= source.text.len() > end;
        source.text.truncate(end);
        *remaining -= end;
    }
    items.retain(|source| !source.text.trim().is_empty());
}

async fn publish_preview(
    app: &App,
    job: Uuid,
    lease: Uuid,
    turn: Uuid,
    preview: String,
) -> std::result::Result<(), Failure> {
    let updated = sqlx::query(
        "UPDATE assistant_turns t SET preview=$4,preview_lease=$2
         FROM jobs j JOIN projects p ON p.id=j.project_id
         WHERE j.id=$1 AND j.lease_token=$2 AND j.lease_until>now() AND j.status='running'
           AND p.ai_enabled AND j.input_id=t.id AND t.project_id=p.id AND t.id=$3",
    )
    .bind(job)
    .bind(lease)
    .bind(turn)
    .bind(preview)
    .execute(&app.db)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Failure::permanent("Этот поток ответа больше не активен."));
    }
    Ok(())
}

pub async fn answer(
    app: &App,
    project: Uuid,
    job: Uuid,
    lease: Uuid,
    turn: Uuid,
) -> std::result::Result<Answer, Failure> {
    let mut db = app.db.acquire().await?;
    let (user,question,repo,path,create_context)=sqlx::query_as::<_,(Uuid,String,Option<Uuid>,Option<String>,bool)>(
        "SELECT user_id,question,repository_id,file_path,create_context FROM assistant_turns WHERE project_id=$1 AND id=$2",
    ).bind(project).bind(turn).fetch_one(&mut *db).await?;
    let role = if create_context {
        Role::Member
    } else {
        Role::Viewer
    };
    let access = Project::access(&mut db, project, user, role)
        .await
        .map_err(|_| Failure::permanent("Доступ к проекту истёк."))?;
    if !access.ai_enabled {
        return Err(Failure::permanent("AI-обработка для проекта выключена."));
    }
    let query = question.to_lowercase();
    let recent = (query.contains("последн")
        && (query.contains("изменен") || query.contains("коммит")))
        || query.contains("latest changes");
    let mut items = if recent {
        sources::recent_changes(&mut db, project).await
    } else {
        sources::search(&mut db, project, &question, 7).await
    }
    .map_err(|_| Failure::storage())?;
    let prior = if create_context {
        Vec::new()
    } else {
        sqlx::query_scalar::<_,Value>(
        "SELECT jsonb_build_object('question',left(previous.question,350),'answer',left(previous.answer,550))
         FROM assistant_turns previous JOIN assistant_turns current ON current.id=$3
         WHERE previous.project_id=$1 AND previous.user_id=$2 AND previous.answer IS NOT NULL AND NOT previous.create_context
           AND (previous.created_at,previous.id)<(current.created_at,current.id)
         ORDER BY previous.created_at DESC,previous.id DESC LIMIT 2",
    ).bind(project).bind(user).bind(turn).fetch_all(&mut *db).await?
    };
    let description = describe(&mut db, app, &access).await?;
    drop(db);
    if let Some((repo, path)) = repo.zip(path) {
        let file=git::repository_file(app,project,repo,&path).await
            .map_err(|_|Failure::permanent("Не удалось прочитать выбранный файл GitHub. Проверьте путь и доступ к репозиторию."))?;
        items.insert(0, file);
    } else {
        let mut code = if !recent
            && !asks_project_log(&question)
            && !query.contains("возможност")
            && !query.contains("what can you")
            && !items.first().is_some_and(|source| {
                source.kind == "context_file" && query.contains(&source.title.to_lowercase())
            }) {
            find_code(app, project, job, &question, create_context).await
        } else {
            Vec::new()
        };
        let mut git = if code.is_empty() || asks_branch_head(&question) {
            git_source(app, project, &question).await
        } else {
            Vec::new()
        };
        if git.iter().any(|source| source.kind == "project_log") {
            items.retain(|source| source.kind != "commit");
            git.append(&mut items);
            items = git;
        } else {
            if !code.is_empty() {
                items.retain(|source| source.kind != "commit");
                code.append(&mut items);
                items = code;
            }
            items.extend(git);
        }
    }
    items.retain(|item| !intelligence::looks_sensitive(&item.text));
    let capabilities = Source {
        kind: "assistant_capabilities".into(),
        title: "Возможности ассистента в этом проекте".into(),
        href: "#assistant".into(),
        text: description,
        truncated: false,
    };
    if query.contains("возможност") || query.contains("what can you") {
        items.insert(0, capabilities);
    } else {
        items.push(capabilities);
    }
    shorten_sources(&mut items, &question);
    let excerpt: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(index, source)| {
            json!({
                "number":index+1,"kind":source.kind,"title":source.title,"text":source.text,"truncated":source.truncated
            })
        })
        .collect();
    let input = json!({"question":question,"sources":excerpt,"recent_turns":prior,"create_context":create_context});
    let publish = |text| publish_preview(app, job, lease, turn, text);
    if create_context {
        let file: context_bank::File = intelligence::live_stream(
            app,
            project,
            job,
            StreamingPrompt {
                id: "context-file-v1",
                text: context_bank::PROMPT,
                max_tokens: 5500,
            },
            &input,
            publish,
        )
        .await?;
        return Ok(Answer {
            text: "Файл сохранён в банке контекста.".into(),
            citations: json!([]),
            file: Some((user, file.validate()?)),
        });
    }
    let response: Reply = intelligence::live_stream(
        app,
        project,
        job,
        StreamingPrompt {
            id: "answer-v2",
            text: PROMPT,
            max_tokens: 2400,
        },
        &input,
        publish,
    )
    .await?;
    combine(response, &items)
}

async fn find_code(
    app: &App,
    project: Uuid,
    job: Uuid,
    question: &str,
    create_context: bool,
) -> Vec<Source> {
    let code = repository_context::search(
        &app.db,
        project,
        question,
        question,
        repository_context::overview_question(question),
    )
    .await
    .unwrap_or_default();
    if !code.is_empty()
        || create_context
        || question.split_whitespace().count() < 3
        || !repository_context::available(&app.db, project)
            .await
            .unwrap_or(false)
    {
        return code;
    }
    #[derive(Deserialize)]
    struct Queries {
        terms: Vec<String>,
    }
    let input = json!({ "search_query": question });
    let expanded = tokio::time::timeout(
        Duration::from_secs(6),
        intelligence::live::<Queries>(
            app,
            project,
            job,
            "repository-search-v1",
            include_str!("../prompts/repository-search-v1.txt"),
            &input,
        ),
    )
    .await;
    let Ok(Ok(expanded)) = expanded else {
        return code;
    };
    let terms = expanded
        .terms
        .iter()
        .take(12)
        .map(|term| term.chars().take(60).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
    repository_context::search(&app.db, project, question, &terms, false)
        .await
        .unwrap_or_default()
}
