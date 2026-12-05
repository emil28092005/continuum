mod assistant;
mod auth;
mod context;
mod context_bank;
mod deepseek_stream;
mod documents;
mod drafts;
mod fixture;
mod git;
mod git_import;
mod intelligence;
mod mcp;
mod repository_context;
mod source_index;
mod sources;
mod tasks;
mod worker;
mod workspace;

use std::{env, sync::Arc, time::Duration};

use anyhow::{Context, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rand::RngCore;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tower_http::{
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
};
use url::Url;
use uuid::Uuid;

type Result<T> = std::result::Result<T, ApiError>;

#[derive(Debug)]
struct ApiError(StatusCode, &'static str, String);

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self(status, code, message.into())
    }

    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid", message)
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }

    fn unauthenticated() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "sign_in", "Войдите в Continuum.")
    }

    fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Недостаточно прав для этого действия.",
        )
    }

    fn missing() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Объект не найден.")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"code": self.1, "message": self.2, "request_id": Uuid::new_v4()})),
        )
            .into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        if matches!(error, sqlx::Error::RowNotFound) {
            return Self::missing();
        }
        if let Some(db) = error.as_database_error() {
            if db.is_unique_violation() {
                return Self::conflict("Объект с таким ключом уже существует.");
            }
            tracing::error!(code = ?db.code(), "database rejected operation");
        } else {
            tracing::error!(kind = ?std::mem::discriminant(&error), "database unavailable");
        }
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage",
            "Хранилище недоступно. Повторите позже.",
        )
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(_: serde_json::Error) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "serialization",
            "Не удалось прочитать данные.",
        )
    }
}

#[derive(Clone)]
struct App {
    db: PgPool,
    config: Arc<Config>,
    http: reqwest::Client,
}

struct Config {
    public_url: Url,
    origin: String,
    demo: bool,
    sample: bool,
    oidc_issuer: Option<String>,
    oidc_id: String,
    oidc_secret: Option<String>,
    bootstrap_email: Option<String>,
    github_secret: String,
    github_token: Option<String>,
    github_api: Url,
    llm_key: Option<String>,
    llm_model: Option<String>,
    llm_endpoint: Url,
    web_root: String,
}

fn opt(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}

impl Config {
    fn from_env() -> anyhow::Result<Self> {
        let demo = opt("CONTINUUM_DEMO").as_deref() == Some("true");
        let sample = demo && opt("CONTINUUM_SEED_SAMPLE").as_deref() == Some("true");
        let public_url =
            Url::parse(&opt("APP_BASE_URL").unwrap_or_else(|| "http://localhost:8080".into()))?;
        ensure!(
            public_url.path() == "/"
                && public_url.query().is_none()
                && public_url.fragment().is_none()
                && public_url.username().is_empty()
                && public_url.password().is_none(),
            "APP_BASE_URL must be an origin"
        );
        let local = matches!(
            public_url.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]")
        );
        ensure!(
            (demo && local && matches!(public_url.scheme(), "http" | "https"))
                || (!demo && public_url.scheme() == "https"),
            "demo requires a loopback origin; production requires HTTPS"
        );
        let oidc_issuer = opt("OIDC_ISSUER");
        if !demo {
            ensure!(
                oidc_issuer.is_some()
                    && opt("OIDC_CLIENT_ID").is_some()
                    && opt("OIDC_CLIENT_SECRET").is_some(),
                "configure OIDC_ISSUER, OIDC_CLIENT_ID and OIDC_CLIENT_SECRET for production"
            );
            ensure!(
                opt("GITHUB_WEBHOOK_KEY").is_some_and(|key| key.len() >= 32),
                "configure a random GITHUB_WEBHOOK_KEY with at least 32 characters"
            );
        }
        if let Some(issuer) = &oidc_issuer {
            let url = Url::parse(issuer)?;
            ensure!(
                url.scheme() == "https"
                    || (demo
                        && url.scheme() == "http"
                        && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))),
                "OIDC issuer requires HTTPS"
            );
        }
        let llm_endpoint = Url::parse(
            &opt("DEEPSEEK_ENDPOINT")
                .unwrap_or_else(|| "https://api.deepseek.com/chat/completions".into()),
        )?;
        ensure!(
            llm_endpoint.scheme() == "https"
                || (demo
                    && llm_endpoint.scheme() == "http"
                    && matches!(llm_endpoint.host_str(), Some("localhost" | "127.0.0.1"))),
            "DeepSeek endpoint requires HTTPS"
        );
        let github_api = Url::parse(
            &opt("GITHUB_TEST_API_BASE").unwrap_or_else(|| "https://api.github.com/".into()),
        )?;
        ensure!(
            github_api.as_str() == "https://api.github.com/"
                || (demo
                    && github_api.scheme() == "http"
                    && github_api.host_str() == Some("127.0.0.1")
                    && github_api.path() == "/"
                    && github_api.username().is_empty()
                    && github_api.password().is_none()
                    && github_api.query().is_none()
                    && github_api.fragment().is_none()),
            "GitHub API override is only available on loopback in demo mode"
        );
        Ok(Self {
            origin: public_url.origin().ascii_serialization(),
            public_url,
            demo,
            sample,
            oidc_issuer,
            oidc_id: opt("OIDC_CLIENT_ID").unwrap_or_else(|| "continuum".into()),
            oidc_secret: opt("OIDC_CLIENT_SECRET"),
            bootstrap_email: opt("OIDC_BOOTSTRAP_EMAIL").map(|email| email.to_lowercase()),
            github_secret: opt("GITHUB_WEBHOOK_KEY").unwrap_or_else(secret),
            github_token: opt("GITHUB_TOKEN"),
            github_api,
            llm_key: opt("DEEPSEEK_API_KEY"),
            llm_model: opt("DEEPSEEK_MODEL"),
            llm_endpoint,
            web_root: opt("WEB_ROOT").unwrap_or_else(|| "web/dist".into()),
        })
    }

    fn llm_ready(&self) -> bool {
        self.llm_key.is_some() && self.llm_model.is_some()
    }
}

fn sha(value: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(value.as_ref()))
}

fn secret() -> String {
    let mut bytes = [0; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn validate_text(value: &str, max_chars: usize, label: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_chars || trimmed.contains('\0') {
        return Err(ApiError::bad(format!(
            "Проверьте поле «{label}». Допустимо от 1 до {max_chars} символов."
        )));
    }
    Ok(trimmed.into())
}

async fn event(
    db: &mut sqlx::PgConnection,
    project: Uuid,
    actor: Option<Uuid>,
    kind: &str,
    payload: serde_json::Value,
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO events (id, project_id, kind, payload, actor_id) VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(id)
    .bind(project)
    .bind(kind)
    .bind(payload)
    .bind(actor)
    .execute(db)
    .await?;
    Ok(id)
}

async fn mutation_origin(State(app): State<App>, request: Request, next: Next) -> Result<Response> {
    let api_mutation = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    if api_mutation
        && request.uri().path() != "/mcp"
        && !request.uri().path().starts_with("/api/v1/webhooks/")
        && request
            .headers()
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            != Some(&app.config.origin)
    {
        return Err(ApiError::forbidden());
    }
    Ok(next.run(request).await)
}

async fn ready(State(app): State<App>) -> Result<StatusCode> {
    sqlx::query("SELECT 1").execute(&app.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn router(app: App) -> Router {
    let api = Router::new()
        .merge(workspace::routes())
        .merge(documents::routes())
        .merge(tasks::routes())
        .merge(context::routes())
        .merge(git::routes())
        .merge(worker::routes())
        .merge(fixture::routes())
        .merge(assistant::routes())
        .merge(context_bank::routes())
        .merge(drafts::routes())
        .merge(mcp::routes())
        .fallback(|| async { ApiError::missing() });
    let assets = ServeDir::new(&app.config.web_root).not_found_service(ServeFile::new(format!(
        "{}/index.html",
        app.config.web_root
    )));
    Router::new()
        .nest("/api/v1", api)
        .route("/health/live", get(|| async { StatusCode::NO_CONTENT }))
        .route("/health/ready", get(ready))
        .route("/auth/settings", get(auth::settings))
        .route("/mcp", post(mcp::handle))
        .route("/auth/login", get(auth::login).post(auth::login_invited))
        .route("/auth/callback", get(auth::callback))
        .route("/auth/demo", post(auth::demo_login))
        .route("/auth/logout", post(auth::logout))
        .fallback_service(assets)
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(middleware::from_fn_with_state(app.clone(), mutation_origin))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL, HeaderValue::from_static("no-store"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"),
        ))
        .with_state(app)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "continuum=info".into()),
        )
        .init();
    let config = Arc::new(Config::from_env()?);
    let db = PgPoolOptions::new()
        .max_connections(12)
        .connect(&env::var("DATABASE_URL").context("configure DATABASE_URL")?)
        .await
        .context("connect to PostgreSQL")?;
    sqlx::migrate!().run(&db).await?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(22))
        .connect_timeout(Duration::from_secs(5))
        .user_agent("Continuum/0.1")
        .build()?;
    let app = App { db, config, http };
    match env::args().nth(1).as_deref() {
        Some("worker") => worker::run(app).await,
        Some("migrate") => {}
        Some("serve") | None => {
            if app.config.sample {
                fixture::seed(&app)
                    .await
                    .map_err(|error| anyhow::anyhow!("{error:?}"))?;
            }
            let address = opt("BIND_ADDR").unwrap_or_else(|| "127.0.0.1:8080".into());
            let listener = tokio::net::TcpListener::bind(&address).await?;
            tracing::info!(%address, demo = app.config.demo, "Continuum started");
            axum::serve(listener, router(app))
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
        }
        _ => anyhow::bail!("usage: continuum [serve|worker|migrate]"),
    }
    Ok(())
}
