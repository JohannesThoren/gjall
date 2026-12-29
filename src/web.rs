use crate::{db, login_limit::LoginLimiter, notify, rules::Status, session, users};
use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use axum_extra::extract::{
    cookie::{Cookie, SameSite},
    CookieJar,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{net::SocketAddr, sync::Arc, time::Instant};

pub struct App {
    pub pool: PgPool,
    pub sessions: session::SessionStore,
    pub limiter: LoginLimiter,
    pub api_key: Option<String>,
    pub cookie_secure: bool,
    pub config: Arc<notify::Config>,
    pub http: reqwest::Client,
}

pub fn hash_key(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

type Res<T> = Result<T, StatusCode>;

fn internal(e: impl std::fmt::Display) -> StatusCode {
    tracing::error!(error = %e, "database error");
    StatusCode::INTERNAL_SERVER_ERROR
}

fn bearer(headers: &HeaderMap) -> Res<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)
}

/// Comparing hashes means timing says nothing about the key itself.
fn check_api_key(app: &App, headers: &HeaderMap) -> Res<()> {
    let given = bearer(headers)?;
    match &app.api_key {
        Some(key) if hash_key(key) == hash_key(given) => Ok(()),
        _ => Err(StatusCode::UNAUTHORIZED),
    }
}

/// The signed-in user, unless the account was removed or got a new password.
async fn user(app: &App, jar: &CookieJar) -> Res<String> {
    let token = jar.get(session::SESSION_COOKIE).ok_or(StatusCode::UNAUTHORIZED)?;
    let s = app.sessions.get(token.value()).ok_or(StatusCode::UNAUTHORIZED)?;
    let stamp = users::password_hash_of(&app.pool, &s.username).await.map_err(internal)?;
    if stamp.as_deref() != Some(s.stamp.as_str()) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(s.username)
}

/// Extra fields are ignored, so shawk's webhook fits as it is.
#[derive(Deserialize)]
struct Incoming {
    #[serde(rename = "ref")]
    reference: String,
    status: Status,
    message: String,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct Events {
    events: Vec<Incoming>,
}

fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

async fn events(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(body): Json<Events>,
) -> Res<StatusCode> {
    let source = db::source_of(&app.pool, &hash_key(bearer(&headers)?))
        .await
        .map_err(internal)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let valid = |e: &Incoming| (1..=200).contains(&e.reference.len()) && !e.message.trim().is_empty();
    if body.events.len() > 500 || !body.events.iter().all(valid) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    // In order: a source may send "open" and "cleared" in one batch.
    for e in body.events {
        let message = clean(&e.message, 1000);
        // Too much to keep is dropped rather than cut in the middle.
        let extra = serde_json::Value::Object(e.extra);
        let details = if extra.to_string().len() <= 4000 { extra } else { serde_json::json!({}) };
        db::receive(&app.pool, &source, &e.reference, e.status, &message, &details)
            .await
            .map_err(internal)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ApiAck {
    by: String,
    ticket: Option<String>,
}

#[derive(Deserialize)]
struct Which {
    source: Option<String>,
}

async fn api_ack(
    State(app): State<Arc<App>>,
    Path(reference): Path<String>,
    Query(which): Query<Which>,
    headers: HeaderMap,
    Json(body): Json<ApiAck>,
) -> Res<StatusCode> {
    check_api_key(&app, &headers)?;
    let by = clean(&body.by, 100);
    if by.is_empty() {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let ticket = body.ticket.map(|t| clean(&t, 100)).filter(|t| !t.is_empty());
    let found: Vec<db::Alarm> = db::open(&app.pool)
        .await
        .map_err(internal)?
        .into_iter()
        .filter(|a| a.reference == reference)
        .filter(|a| which.source.as_ref().is_none_or(|s| *s == a.source))
        .collect();
    match found.as_slice() {
        [] => Err(StatusCode::NOT_FOUND),
        [a] => {
            db::ack(&app.pool, a.id, &by, ticket.as_deref()).await.map_err(internal)?;
            Ok(StatusCode::NO_CONTENT)
        }
        // Two sources use the same ref: say which with ?source=
        _ => Err(StatusCode::CONFLICT),
    }
}

async fn api_open(State(app): State<Arc<App>>, headers: HeaderMap) -> Res<Json<Vec<db::Alarm>>> {
    check_api_key(&app, &headers)?;
    db::open(&app.pool).await.map(Json).map_err(internal)
}

#[derive(serde::Serialize)]
struct Board {
    user: String,
    tickets: bool,
    now: DateTime<Utc>,
    alarms: Vec<db::Alarm>,
    history: Vec<db::Entry>,
}

async fn board(State(app): State<Arc<App>>, jar: CookieJar) -> Res<Json<Board>> {
    let user = user(&app, &jar).await?;
    Ok(Json(Board {
        user,
        tickets: app.config.ticket_url.is_some(),
        now: Utc::now(),
        alarms: db::open(&app.pool).await.map_err(internal)?,
        history: db::history(&app.pool).await.map_err(internal)?,
    }))
}

async fn act(
    State(app): State<Arc<App>>,
    Path((id, action)): Path<(i64, String)>,
    jar: CookieJar,
) -> Res<StatusCode> {
    let user = user(&app, &jar).await?;
    let found = match action.as_str() {
        "ack" => db::ack(&app.pool, id, &user, None).await.map_err(internal)?,
        "close" => db::close(&app.pool, id, &user).await.map_err(internal)?,
        "ticket" => match db::get_open(&app.pool, id).await.map_err(internal)? {
            Some(a) if a.ticket_sent_at.is_some() => return Err(StatusCode::CONFLICT),
            Some(a) => {
                notify::create_ticket(&app.pool, &app.http, &app.config, &a).await.map_err(|e| {
                    tracing::error!(error = %e, "could not create a ticket");
                    StatusCode::BAD_GATEWAY
                })?;
                true
            }
            None => false,
        },
        _ => false,
    };
    if found { Ok(StatusCode::NO_CONTENT) } else { Err(StatusCode::NOT_FOUND) }
}

#[derive(Deserialize)]
struct Login {
    username: String,
    password: String,
}

/// Only an explicit `false` lets the login cookie travel over plain HTTP.
pub fn cookie_secure(setting: Option<String>) -> bool {
    !setting.is_some_and(|v| v.trim().eq_ignore_ascii_case("false"))
}

fn session_cookie(token: String, secure: bool) -> Cookie<'static> {
    Cookie::build((session::SESSION_COOKIE, token))
        .path("/")
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Strict)
        .max_age(time::Duration::hours(12))
        .build()
}

async fn login(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    jar: CookieJar,
    Json(req): Json<Login>,
) -> Res<(CookieJar, StatusCode)> {
    let name = req.username.trim().to_string();
    if name.is_empty() || name.len() > 64 || req.password.is_empty() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if !app.limiter.try_acquire(&name, peer.ip(), Instant::now()) {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let stored = users::password_hash_of(&app.pool, &name).await.map_err(internal)?;
    let (password, hash) = (req.password, stored.clone());
    let ok = tokio::task::spawn_blocking(move || users::verify(&password, hash.as_deref()))
        .await
        .unwrap_or(false);
    let stamp = stored.filter(|_| ok).ok_or(StatusCode::UNAUTHORIZED)?;
    app.limiter.succeeded(&name, peer.ip());
    let token = app.sessions.create(&name, &stamp);
    let cookie = session_cookie(token, app.cookie_secure);
    Ok((jar.add(cookie), StatusCode::NO_CONTENT))
}

async fn logout(State(app): State<Arc<App>>, jar: CookieJar) -> (CookieJar, StatusCode) {
    if let Some(c) = jar.get(session::SESSION_COOKIE) {
        app.sessions.revoke(c.value());
    }
    (jar.remove(Cookie::build(session::SESSION_COOKIE).path("/")), StatusCode::NO_CONTENT)
}

fn file(kind: &'static str, body: &'static str) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, kind),
            (header::CONTENT_SECURITY_POLICY, "default-src 'self'; frame-ancestors 'none'"),
        ],
        body,
    )
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/", get(|| async { file("text/html; charset=utf-8", include_str!("../static/index.html")) }))
        .route("/app.js", get(|| async { file("text/javascript", include_str!("../static/app.js")) }))
        .route("/app.css", get(|| async { file("text/css", include_str!("../static/app.css")) }))
        .route("/lgjt.css", get(|| async { file("text/css", include_str!("../static/lgjt.css")) }))
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/v1/events", post(events))
        .route("/api/v1/alarms", get(api_open))
        .route("/api/v1/alarms/:reference/ack", post(api_ack))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/board", get(board))
        .route("/api/alarms/:id/:action", post(act))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cookie_is_https_only_unless_switched_off() {
        for (setting, secure) in [(None, true), (Some("true"), true), (Some("typo"), true), (Some("false"), false), (Some(" FALSE "), false)] {
            let cookie = session_cookie("t".into(), cookie_secure(setting.map(String::from)));
            assert_eq!(cookie.secure(), Some(secure), "{setting:?}");
            assert_eq!(cookie.http_only(), Some(true));
        }
    }
}
