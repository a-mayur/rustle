//! Rustle HTTP API, shared by the Docker server and (later) the desktop app.
//!
//! Every route under `/api` except `/api/health` and `/api/login` needs either the
//! session cookie set by `/api/login` or an `Authorization: Bearer <api token>` header.
//! Password, settings and token management need the session cookie: an API token cannot
//! create more tokens, change the password or change settings.

pub mod auth;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use rustle_core::{Error, Manager, Settings};
use serde::Deserialize;
use serde_json::json;

pub use auth::Auth;

pub const SESSION_COOKIE: &str = "rustle_session";

pub struct AppState {
    pub manager: Arc<Manager>,
    pub auth: Arc<Auth>,
}

type St = State<Arc<AppState>>;

/// JSON error body: `{"error": "..."}`.
pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        let status = match e {
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Exists(_) | Error::UnknownPart(_) | Error::CannotResume(_) => {
                StatusCode::CONFLICT
            }
            Error::Status(_) | Error::Http(_) | Error::FileChanged | Error::RangeIgnored => {
                StatusCode::BAD_GATEWAY
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        ApiError(status, e.to_string())
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("database error: {e}"),
        )
    }
}

type ApiResult<T> = Result<T, ApiError>;

/// How the caller signed in.
#[derive(Clone, Debug, PartialEq)]
enum Principal {
    Session(String),
    Token,
}

pub fn router(state: Arc<AppState>) -> Router {
    let session_only = Router::new()
        .route("/api/logout", post(logout))
        .route("/api/password", post(change_password))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/tokens", get(list_tokens).post(create_token))
        .route("/api/tokens/{id}", delete(revoke_token))
        .route_layer(middleware::from_fn(require_session));
    let authed = Router::new()
        .route("/api/downloads", get(list).post(add))
        .route("/api/downloads/{id}", get(get_one).delete(remove))
        .route("/api/downloads/{id}/pause", post(pause))
        .route("/api/downloads/{id}/resume", post(resume))
        .route("/api/probe", post(probe))
        .route("/api/events", get(events))
        .merge(session_only)
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth));
    Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/login", post(login))
        .merge(authed)
        .with_state(state)
}

fn session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| {
            c.trim()
                .strip_prefix(&format!("{SESSION_COOKIE}="))
                .map(str::to_string)
        })
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// Who the request's cookie or bearer token belongs to, if it is still valid.
fn principal(auth: &Auth, headers: &HeaderMap) -> Option<Principal> {
    match (session_cookie(headers), bearer(headers)) {
        (Some(s), _) if auth.session_valid(&s).unwrap_or(false) => Some(Principal::Session(s)),
        (_, Some(t)) if auth.token_valid(t).unwrap_or(false) => Some(Principal::Token),
        _ => None,
    }
}

async fn require_auth(State(st): St, mut req: Request, next: Next) -> Response {
    match principal(&st.auth, req.headers()) {
        Some(p) => {
            req.extensions_mut().insert(p);
            next.run(req).await
        }
        None => ApiError(StatusCode::UNAUTHORIZED, "sign in required".into()).into_response(),
    }
}

async fn require_session(req: Request, next: Next) -> Response {
    match req.extensions().get::<Principal>() {
        Some(Principal::Session(_)) => next.run(req).await,
        _ => ApiError(
            StatusCode::FORBIDDEN,
            "this action needs a signed-in session, not an API token".into(),
        )
        .into_response(),
    }
}

fn set_cookie(headers: &HeaderMap, token: &str, max_age: i64) -> (header::HeaderName, String) {
    // Mark Secure when a reverse proxy tells us the browser used HTTPS.
    let https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        == Some("https");
    let secure = if https { "; Secure" } else { "" };
    (
        header::SET_COOKIE,
        format!(
            "{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{secure}"
        ),
    )
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[derive(Deserialize)]
struct LoginBody {
    password: String,
}

async fn login(State(st): St, headers: HeaderMap, Json(b): Json<LoginBody>) -> ApiResult<Response> {
    let auth = st.auth.clone();
    let token = blocking(move || auth.login(&b.password))
        .await?
        .map_err(|e| match e {
            auth::LoginError::WrongPassword => {
                ApiError(StatusCode::UNAUTHORIZED, "wrong password".into())
            }
            auth::LoginError::TooManyAttempts => ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed sign-ins; try again in 5 minutes".into(),
            ),
            auth::LoginError::Db(e) => e.into(),
        })?;
    let cookie = set_cookie(&headers, &token, auth::SESSION_DAYS * 86_400);
    Ok((StatusCode::NO_CONTENT, [cookie]).into_response())
}

async fn logout(
    State(st): St,
    headers: HeaderMap,
    axum::Extension(p): axum::Extension<Principal>,
) -> ApiResult<Response> {
    if let Principal::Session(s) = p {
        st.auth.logout(&s)?;
    }
    Ok((StatusCode::NO_CONTENT, [set_cookie(&headers, "", 0)]).into_response())
}

#[derive(Deserialize)]
struct PasswordBody {
    current: String,
    new: String,
}

/// Change the password. Signs out every session and returns a fresh cookie for this one.
async fn change_password(
    State(st): St,
    headers: HeaderMap,
    Json(b): Json<PasswordBody>,
) -> ApiResult<Response> {
    let auth = st.auth.clone();
    let result = blocking(move || -> Result<String, ApiError> {
        if !auth.check_password(&b.current)? {
            return Err(ApiError(
                StatusCode::UNAUTHORIZED,
                "current password is wrong".into(),
            ));
        }
        auth.set_password(&b.new)
            .map_err(|e| ApiError(StatusCode::BAD_REQUEST, e))?;
        Ok(auth.new_session()?)
    })
    .await??;
    let cookie = set_cookie(&headers, &result, auth::SESSION_DAYS * 86_400);
    Ok((StatusCode::NO_CONTENT, [cookie]).into_response())
}

async fn list_tokens(State(st): St) -> ApiResult<Json<Vec<auth::TokenInfo>>> {
    Ok(Json(st.auth.tokens()?))
}

#[derive(Deserialize)]
struct TokenBody {
    name: String,
}

async fn create_token(State(st): St, Json(b): Json<TokenBody>) -> ApiResult<Response> {
    let name = b.name.trim();
    if name.is_empty() || name.len() > 100 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "token name must be 1 to 100 characters".into(),
        ));
    }
    let (info, token) = st.auth.create_token(name)?;
    let body =
        json!({ "id": info.id, "name": info.name, "created_at": info.created_at, "token": token });
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

async fn revoke_token(State(st): St, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    if st.auth.revoke_token(id)? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError(
            StatusCode::NOT_FOUND,
            format!("no token with id {id}"),
        ))
    }
}

async fn list(State(st): St) -> ApiResult<Json<Vec<rustle_core::Job>>> {
    Ok(Json(st.manager.list()?))
}

#[derive(Deserialize)]
struct AddBody {
    url: String,
    file_name: Option<String>,
    folder: Option<String>,
    connections: Option<usize>,
}

async fn add(State(st): St, Json(b): Json<AddBody>) -> ApiResult<Response> {
    let job = st.manager.add(
        &b.url,
        b.file_name.as_deref(),
        b.folder.as_deref(),
        b.connections,
    )?;
    Ok((StatusCode::CREATED, Json(job)).into_response())
}

/// Settings plus the read-only downloads directory, so the UI can show full paths.
fn settings_json(m: &Manager) -> ApiResult<Json<serde_json::Value>> {
    let s = m.settings()?;
    Ok(Json(json!({
        "connections": s.connections,
        "folder": s.folder,
        "speed_limit": s.speed_limit,
        "downloads_dir": m.downloads_dir(),
    })))
}

async fn get_settings(State(st): St) -> ApiResult<Json<serde_json::Value>> {
    settings_json(&st.manager)
}

async fn put_settings(
    State(st): St,
    Json(s): Json<Settings>,
) -> ApiResult<Json<serde_json::Value>> {
    st.manager.set_settings(&s)?;
    settings_json(&st.manager)
}

async fn get_one(State(st): St, Path(id): Path<i64>) -> ApiResult<Json<rustle_core::Job>> {
    Ok(Json(st.manager.get(id)?))
}

/// Finish `work` also when the browser goes away. A request that is dropped half way would
/// leave a download that is shown as running and cannot be paused or resumed.
async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = Result<T, Error>> + Send + 'static,
) -> ApiResult<T> {
    let result = tokio::spawn(work).await;
    Ok(result.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??)
}

#[derive(Deserialize)]
struct PauseQuery {
    discard: Option<bool>,
}

/// 409 when the server cannot resume the download, unless `discard` allows to lose its data.
async fn pause(
    State(st): St,
    Path(id): Path<i64>,
    Query(q): Query<PauseQuery>,
) -> ApiResult<Json<rustle_core::Job>> {
    let discard = q.discard.unwrap_or(false);
    let job = to_the_end(async move { st.manager.pause(id, discard).await }).await?;
    Ok(Json(job))
}

async fn resume(State(st): St, Path(id): Path<i64>) -> ApiResult<Json<rustle_core::Job>> {
    Ok(Json(st.manager.resume(id)?))
}

#[derive(Deserialize)]
struct RemoveQuery {
    delete_file: Option<bool>,
}

async fn remove(
    State(st): St,
    Path(id): Path<i64>,
    Query(q): Query<RemoveQuery>,
) -> ApiResult<StatusCode> {
    let delete_file = q.delete_file.unwrap_or(false);
    to_the_end(async move { st.manager.remove(id, delete_file).await }).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ProbeBody {
    url: String,
}

async fn probe(State(st): St, Json(b): Json<ProbeBody>) -> ApiResult<Json<serde_json::Value>> {
    let p = st.manager.engine().probe(&b.url).await?;
    Ok(Json(json!({
        "total": p.total,
        "ranges": p.ranges,
        "resumable": p.resumable(),
        "etag": p.etag,
        "last_modified": p.last_modified,
    })))
}

/// WebSocket: checks the download list once a second and sends it as JSON when it changed,
/// until the caller is signed out.
async fn events(State(st): St, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| stream_events(socket, st, headers))
}

async fn stream_events(mut socket: WebSocket, st: Arc<AppState>, headers: HeaderMap) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut sent = String::new();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if principal(&st.auth, &headers).is_none() {
                    return;
                }
                let msg = match st.manager.list() {
                    Ok(jobs) => json!({ "downloads": jobs }),
                    Err(e) => json!({ "error": e.to_string() }),
                };
                let text = msg.to_string();
                let message = if text == sent {
                    // Keeps the connection open: proxies close one that is silent for a minute.
                    Message::Ping(Default::default())
                } else {
                    sent.clone_from(&text);
                    Message::Text(text.into())
                };
                if socket.send(message).await.is_err() {
                    return;
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
        }
    }
}
