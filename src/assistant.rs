use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    ApiError, App, Result,
    auth::Session,
    git,
    intelligence::{self, Failure},
    sources::{self, Source},
    validate_text, worker,
    workspace::{Project, Role},
};

const PROMPT: &str = include_str!("../prompts/answer-v1.txt");

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/projects/{project}/assistant/turns",
            get(history).post(ask),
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
                    NULL::jsonb AS draft,NULL::integer AS revision,NULL::uuid AS task_id
             FROM assistant_turns t JOIN jobs j ON j.kind='answer' AND j.input_id=t.id
             WHERE t.project_id=$1 AND t.user_id=$2
             UNION ALL
             SELECT d.id,d.message,NULL,NULL,'[]'::jsonb,d.created_at,coalesce(j.status,'succeeded'),j.last_error,
                    d.content,d.revision,d.task_id
             FROM task_drafts d LEFT JOIN jobs j ON j.kind='task_draft' AND j.input_id=d.id
             WHERE d.project_id=$1 AND d.user_id=$2
           ) chat ORDER BY created_at DESC,id DESC LIMIT 50
         ) o ORDER BY o.created_at,o.id",
    ).bind(project).bind(session.id).fetch_all(&mut *db).await?;
    Ok(Json(turns))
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
}

async fn ask(
    State(app): State<App>,
    Path(project): Path<Uuid>,
    session: Session,
    Json(body): Json<Question>,
) -> Result<(StatusCode, Json<Value>)> {
    let question = validate_text(&body.question, 1200, "Вопрос")?;
    let file = body
        .file_path
        .as_deref()
        .map(|path| git::file_path(path, false))
        .transpose()?;
    if file.is_some() != body.repository_id.is_some() {
        return Err(ApiError::bad("Для файла укажите репозиторий и путь."));
    }
    let mut tx = app.db.begin().await?;
    let access = Project::access(&mut tx, project, session.id, Role::Viewer).await?;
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
    sqlx::query("INSERT INTO assistant_turns(id,project_id,user_id,question,repository_id,file_path) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(id).bind(project).bind(session.id).bind(question).bind(body.repository_id).bind(file)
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

async fn git_source(app: &App, project: Uuid, question: &str) -> Vec<Source> {
    let Ok(mut db) = app.db.acquire().await else {
        return Vec::new();
    };
    let Ok(repos) = git::project_repositories(&mut db, project).await else {
        return Vec::new();
    };
    drop(db);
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
    let mut result = vec![Source {
        kind: "repository".into(),
        title: repo["full_name"].as_str().unwrap_or("GitHub").into(),
        href: "#overview/git".into(),
        text: format!("Ветка {branch}. Наблюдаемый SHA: {head}"),
        truncated: false,
    }];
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

pub async fn answer(
    app: &App,
    project: Uuid,
    job: Uuid,
    turn: Uuid,
) -> std::result::Result<Answer, Failure> {
    let mut db = app.db.acquire().await?;
    let (user,question,repo,path)=sqlx::query_as::<_,(Uuid,String,Option<Uuid>,Option<String>)>(
        "SELECT user_id,question,repository_id,file_path FROM assistant_turns WHERE project_id=$1 AND id=$2",
    ).bind(project).bind(turn).fetch_one(&mut *db).await?;
    let access = Project::access(&mut db, project, user, Role::Viewer)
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
    let prior=sqlx::query_scalar::<_,Value>(
        "SELECT jsonb_build_object('question',left(previous.question,350),'answer',left(previous.answer,550))
         FROM assistant_turns previous JOIN assistant_turns current ON current.id=$3
         WHERE previous.project_id=$1 AND previous.user_id=$2 AND previous.answer IS NOT NULL
           AND (previous.created_at,previous.id)<(current.created_at,current.id)
         ORDER BY previous.created_at DESC,previous.id DESC LIMIT 2",
    ).bind(project).bind(user).bind(turn).fetch_all(&mut *db).await?;
    let description = describe(&mut db, app, &access).await?;
    drop(db);
    if let Some((repo, path)) = repo.zip(path) {
        let file=git::repository_file(app,project,repo,&path).await
            .map_err(|_|Failure::permanent("Не удалось прочитать выбранный файл GitHub. Проверьте путь и доступ к репозиторию."))?;
        items.insert(0, file);
    } else {
        items.extend(git_source(app, project, &question).await);
    }
    items.retain(|item| !intelligence::looks_sensitive(&item.text));
    items.push(Source {
        kind: "assistant_capabilities".into(),
        title: "Возможности ассистента в этом проекте".into(),
        href: "#assistant".into(),
        text: description,
        truncated: false,
    });
    for source in &mut items {
        let limit = if source.kind == "repository_file" {
            2400
        } else {
            1150
        };
        source.truncated |= source.text.chars().count() > limit;
        source.text = source.text.chars().take(limit).collect();
    }
    let excerpt: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(index, source)| {
            json!({
                "number":index+1,"kind":source.kind,"title":source.title,"text":source.text,"truncated":source.truncated
            })
        })
        .collect();
    let response: Reply = intelligence::live(
        app,
        project,
        job,
        "answer-v1",
        PROMPT,
        &json!({"question":question,"sources":excerpt,"recent_turns":prior}),
    )
    .await?;
    combine(response, &items)
}
