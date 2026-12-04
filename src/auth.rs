use axum::{
    Json,
    extract::{FromRequestParts, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Redirect, Response},
};
use openidconnect::{
    AccessTokenHash, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet,
    EndpointNotSet, EndpointSet, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
    core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{ApiError, App, Result, secret, sha};

const COOKIE: &str = "continuum_session";
const FLOW_COOKIE: &str = "continuum_oidc";

#[derive(sqlx::FromRow)]
pub struct Session {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub csrf: String,
    session_hash: String,
}

impl Session {
    pub async fn active(&self, db: &mut sqlx::PgConnection) -> Result<()> {
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id_hash=$1
             AND expires_at>now() AND last_used_at>now()-interval '2 hours')",
        )
        .bind(&self.session_hash)
        .fetch_one(db)
        .await?;
        if !active {
            return Err(ApiError::unauthenticated());
        }
        Ok(())
    }
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|value| value.trim().split_once('='))
        .find_map(|(key, value)| {
            (key == name && value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .then(|| value.to_owned())
        })
}

fn set_cookie(app: &App, response: &mut Response, name: &str, value: &str, age: u32) {
    let secure = if app.config.public_url.scheme() == "https" {
        "; Secure"
    } else {
        ""
    };
    let value = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{secure}");
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&value).expect("fixed cookie format"),
    );
}

impl FromRequestParts<App> for Session {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let session_hash =
            sha(cookie(&parts.headers, COOKIE).ok_or_else(ApiError::unauthenticated)?);
        let session = sqlx::query_as::<_, Session>(
            "SELECT u.id, u.name, u.email, s.csrf, s.id_hash AS session_hash
             FROM sessions s JOIN users u ON u.id=s.user_id
             WHERE s.id_hash=$1 AND s.expires_at>now() AND s.last_used_at>now()-interval '2 hours'
               AND (u.issuer<>'continuum:demo' OR
                    ($2 AND (($3 AND u.subject<>'local') OR (NOT $3 AND u.subject='local'))))",
        )
        .bind(&session_hash)
        .bind(app.config.demo)
        .bind(app.config.sample)
        .fetch_optional(&app.db)
        .await?
        .ok_or_else(ApiError::unauthenticated)?;
        if !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS)
            && parts
                .headers
                .get("x-csrf-token")
                .and_then(|value| value.to_str().ok())
                != Some(&session.csrf)
        {
            return Err(ApiError::forbidden());
        }
        sqlx::query("UPDATE sessions SET last_used_at=now() WHERE id_hash=$1 AND last_used_at<now()-interval '5 minutes'")
            .bind(session_hash).execute(&app.db).await?;
        Ok(session)
    }
}

async fn establish(
    app: &App,
    previous: Option<String>,
    user_id: Uuid,
    response: &mut Response,
) -> Result<()> {
    let token = secret();
    let mut tx = app.db.begin().await?;
    if let Some(previous) = previous {
        sqlx::query("DELETE FROM sessions WHERE id_hash=$1")
            .bind(sha(previous))
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM sessions WHERE expires_at<now()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO sessions(id_hash,user_id,csrf,expires_at) VALUES($1,$2,$3,now()+interval '8 hours')")
        .bind(sha(&token)).bind(user_id).bind(secret()).execute(&mut *tx).await?;
    tx.commit().await?;
    set_cookie(app, response, COOKIE, &token, 8 * 60 * 60);
    Ok(())
}

pub async fn settings(State(app): State<App>) -> Json<Value> {
    Json(
        json!({"demo": app.config.demo, "sample": app.config.sample, "oidc": app.config.oidc_issuer.is_some()}),
    )
}

pub async fn logout(State(app): State<App>, session: Session) -> Result<Response> {
    sqlx::query("DELETE FROM sessions WHERE id_hash=$1")
        .bind(session.session_hash)
        .execute(&app.db)
        .await?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    set_cookie(&app, &mut response, COOKIE, "", 0);
    Ok(response)
}

#[derive(Deserialize)]
pub struct DemoLogin {
    account: String,
}

pub async fn demo_login(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<DemoLogin>,
) -> Result<Response> {
    if !app.config.demo {
        return Err(ApiError::missing());
    }
    let id = if app.config.sample {
        crate::fixture::account_id(&body.account).ok_or_else(ApiError::unauthenticated)?
    } else {
        if body.account != "local" {
            return Err(ApiError::unauthenticated());
        }
        sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO users(id,issuer,subject,name) VALUES($1,'continuum:demo','local','Локальный пользователь')
             ON CONFLICT (issuer, subject) DO UPDATE SET name=excluded.name RETURNING id",
        )
        .bind(Uuid::new_v4())
        .fetch_one(&app.db)
        .await?
    };
    let mut response = StatusCode::NO_CONTENT.into_response();
    establish(&app, cookie(&headers, COOKIE), id, &mut response).await?;
    Ok(response)
}

type DiscoveredClient = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

fn oidc_error() -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "oidc",
        "Вход через OIDC не завершился. Проверьте конфигурацию провайдера и повторите вход.",
    )
}

async fn oidc(app: &App) -> Result<DiscoveredClient> {
    let issuer = IssuerUrl::new(
        app.config
            .oidc_issuer
            .clone()
            .ok_or_else(ApiError::missing)?,
    )
    .map_err(|_| oidc_error())?;
    let metadata = CoreProviderMetadata::discover_async(issuer, &app.http)
        .await
        .map_err(|_| oidc_error())?;
    if !app.config.demo
        && (metadata.authorization_endpoint().url().scheme() != "https"
            || metadata
                .token_endpoint()
                .is_none_or(|endpoint| endpoint.url().scheme() != "https"))
    {
        return Err(oidc_error());
    }
    let redirect = app
        .config
        .public_url
        .join("/auth/callback")
        .map_err(|_| oidc_error())?;
    Ok(CoreClient::from_provider_metadata(
        metadata,
        ClientId::new(app.config.oidc_id.clone()),
        app.config.oidc_secret.clone().map(ClientSecret::new),
    )
    .set_redirect_uri(RedirectUrl::from_url(redirect)))
}

#[derive(Deserialize)]
pub struct InviteLogin {
    invite: String,
}

pub async fn login(State(app): State<App>) -> Result<Response> {
    begin_login(&app, None).await
}

pub async fn login_invited(
    State(app): State<App>,
    Json(body): Json<InviteLogin>,
) -> Result<Response> {
    if body.invite.len() != 64 || !body.invite.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(crate::workspace::invalid_invitation());
    }
    let hash = sha(body.invite);
    let active = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM invitations WHERE token_hash=$1 AND consumed_at IS NULL AND expires_at>now())",
    )
    .bind(&hash)
    .fetch_one(&app.db)
    .await?;
    if !active {
        return Err(crate::workspace::invalid_invitation());
    }
    begin_login(&app, Some(hash)).await
}

async fn begin_login(app: &App, invite_hash: Option<String>) -> Result<Response> {
    let client = oidc(app).await?;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let (url, state, nonce) = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .add_scope(Scope::new("profile".into()))
        .add_scope(Scope::new("email".into()))
        .set_pkce_challenge(challenge)
        .url();
    let browser = secret();
    let mut tx = app.db.begin().await?;
    sqlx::query("DELETE FROM oidc_flows WHERE expires_at<now()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO oidc_flows(state_hash,browser_hash,nonce,verifier,invite_hash) VALUES($1,$2,$3,$4,$5)")
        .bind(sha(state.secret())).bind(sha(&browser)).bind(nonce.secret()).bind(verifier.secret())
        .bind(&invite_hash)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    let mut response = if invite_hash.is_some() {
        Json(json!({"url":url.as_str()})).into_response()
    } else {
        Redirect::to(url.as_str()).into_response()
    };
    set_cookie(app, &mut response, FLOW_COOKIE, &browser, 600);
    Ok(response)
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    state: String,
    code: Option<String>,
}

pub async fn callback(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Result<Response> {
    let browser = cookie(&headers, FLOW_COOKIE).ok_or_else(ApiError::unauthenticated)?;
    let (nonce, verifier, invite_hash) = sqlx::query_as::<_, (String, String, Option<String>)>(
        "DELETE FROM oidc_flows WHERE state_hash=$1 AND browser_hash=$2 AND expires_at>now()
         RETURNING nonce, verifier, invite_hash",
    )
    .bind(sha(query.state))
    .bind(sha(browser))
    .fetch_optional(&app.db)
    .await?
    .ok_or_else(ApiError::unauthenticated)?;
    let code = query.code.ok_or_else(ApiError::unauthenticated)?;
    let client = oidc(&app).await?;
    let token = client
        .exchange_code(AuthorizationCode::new(code))
        .map_err(|_| oidc_error())?
        .set_pkce_verifier(PkceCodeVerifier::new(verifier))
        .request_async(&app.http)
        .await
        .map_err(|_| oidc_error())?;
    let id_token = token.id_token().ok_or_else(oidc_error)?;
    let claims = id_token
        .claims(&client.id_token_verifier(), &Nonce::new(nonce))
        .map_err(|_| ApiError::unauthenticated())?;
    if let Some(expected) = claims.access_token_hash() {
        let hash = AccessTokenHash::from_token(
            token.access_token(),
            id_token.signing_alg().map_err(|_| oidc_error())?,
            id_token
                .signing_key(&client.id_token_verifier())
                .map_err(|_| oidc_error())?,
        )
        .map_err(|_| oidc_error())?;
        if expected != &hash {
            return Err(ApiError::unauthenticated());
        }
    }
    let email = claims
        .email()
        .filter(|_| claims.email_verified() == Some(true))
        .map(|email| email.as_str().to_lowercase());
    let name = claims
        .name()
        .and_then(|name| name.get(None))
        .map(|name| name.as_str())
        .or(email.as_deref())
        .unwrap_or("Участник")
        .chars()
        .take(100)
        .collect::<String>();
    let issuer = claims.issuer().as_str();
    let subject = claims.subject().as_str();
    let mut tx = app.db.begin().await?;
    let known =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM users WHERE issuer=$1 AND subject=$2")
            .bind(issuer)
            .bind(subject)
            .fetch_optional(&mut *tx)
            .await?;
    let invitation = match (invite_hash.as_deref(), email.as_deref()) {
        (Some(hash), Some(email)) => crate::workspace::consume_invite(&mut tx, hash, email).await?,
        _ => None,
    };
    if invite_hash.is_some() && invitation.is_none() {
        let mut response = Redirect::to("/#invite-invalid").into_response();
        set_cookie(&app, &mut response, FLOW_COOKIE, "", 0);
        return Ok(response);
    }
    let bootstrap = email.is_some() && app.config.bootstrap_email == email;
    if known.is_none() && invitation.is_none() && !bootstrap {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "invitation_required",
            "Для первого входа откройте ссылку из приглашения.",
        ));
    }
    let id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO users (id,issuer,subject,name,email) VALUES ($1,$2,$3,$4,$5)
         ON CONFLICT(issuer,subject) DO UPDATE SET name=excluded.name,email=excluded.email RETURNING id",
    ).bind(known.unwrap_or_else(Uuid::new_v4)).bind(issuer).bind(subject).bind(name).bind(email)
        .fetch_one(&mut *tx).await?;
    if let Some(invitation) = &invitation {
        invitation.grant(&mut tx, id).await?;
    }
    tx.commit().await?;
    let redirect = invitation
        .and_then(|invite| invite.project_id)
        .map_or_else(|| "/".into(), |project| format!("/#assistant/{project}"));
    let mut response = Redirect::to(&redirect).into_response();
    set_cookie(&app, &mut response, FLOW_COOKIE, "", 0);
    establish(&app, cookie(&headers, COOKIE), id, &mut response).await?;
    Ok(response)
}
