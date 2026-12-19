//! JMAP over HTTP: the session (RFC 8620 §2), the API (§3), uploads and downloads (§6),
//! push by EventSource (§7.3), and JMAP over WebSocket (RFC 8887).

use crate::core::email;
use crate::core::error::RequestError;
use crate::core::request::{self, Request};
use crate::core::session::{self, Limits};
use crate::server::{self, Refused, Server, Store};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

/// How the routes are served.
#[derive(Clone, Debug)]
pub struct Config {
    pub limits: Limits,
    /// How clients reach the server (`https`, or `http` in tests), for the session's URLs.
    pub scheme: &'static str,
    /// The least time between pings on an EventSource.
    pub least_ping: Duration,
    /// How often a push connection checks that its password is still good.
    pub check_every: Duration,
}

impl Default for Config {
    fn default() -> Config {
        Config { limits: Limits::default(), scheme: "https", least_ping: Duration::from_secs(30), check_every: Duration::from_secs(60) }
    }
}

struct Shared<S> {
    server: Arc<S>,
    config: Config,
}

type Ours<S> = State<Arc<Shared<S>>>;

/// The JMAP routes: `/.well-known/jmap`, and those under `/jmap`.
pub fn routes<S: Server>(server: Arc<S>, config: Config) -> Router {
    let shared = Arc::new(Shared { server, config });
    Router::new()
        .route("/.well-known/jmap", get(|| async { Redirect::temporary("/jmap/session") }))
        .route("/jmap/session", get(session::<S>))
        .route("/jmap", post(api::<S>))
        .route("/jmap/", post(api::<S>))
        .route("/jmap/upload/{account}", post(upload::<S>))
        .route("/jmap/upload/{account}/", post(upload::<S>))
        .route("/jmap/download/{account}/{blob}/{name}", get(download::<S>))
        .route("/jmap/eventsource", get(eventsource::<S>))
        .route("/jmap/eventsource/", get(eventsource::<S>))
        .route("/jmap/ws", get(websocket::<S>))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(shared)
}

fn problem(status: StatusCode, error: &RequestError) -> Response {
    let (_, body) = error.problem();
    (status, [(header::CONTENT_TYPE, "application/problem+json")], body.to_string()).into_response()
}

fn no_cache(body: Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate")], body.to_string()).into_response()
}

/// Logs in with HTTP Basic, or says why not.
async fn login<S: Server>(shared: &Shared<S>, parts: &Parts) -> Result<S::Store, Response> {
    let ask = || (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Basic realm=\"JMAP\", charset=\"UTF-8\"")]).into_response();
    let given = parts.headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Basic ").or_else(|| h.strip_prefix("basic ")));
    let Some(given) = given else { return Err(ask()) };
    let decoded = base64::engine::general_purpose::STANDARD.decode(given.trim()).ok().and_then(|d| String::from_utf8(d).ok());
    let Some((username, password)) = decoded.as_deref().and_then(|d| d.split_once(':')) else { return Err(ask()) };
    match shared.server.login(parts, username, password).await {
        Ok(store) => Ok(store),
        Err(Refused::Wrong | Refused::LockedOut) => Err(ask()),
        Err(Refused::Unavailable) => Err(StatusCode::SERVICE_UNAVAILABLE.into_response()),
    }
}

fn base<S>(shared: &Shared<S>, headers: &HeaderMap) -> String {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).filter(|h| !h.contains(['/', ' ', '"'])).unwrap_or("localhost");
    format!("{}://{host}", shared.config.scheme)
}

async fn session<S: Server>(State(shared): Ours<S>, parts: Parts) -> Response {
    let store = match login(&shared, &parts).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    no_cache(session::session(&base(&shared, &parts.headers), &store.who(), &shared.config.limits, &email::SORTS))
}

async fn read(body: Body, limit: u64) -> Option<Bytes> {
    axum::body::to_bytes(body, limit as usize).await.ok()
}

async fn api<S: Server>(State(shared): Ours<S>, request: axum::extract::Request) -> Response {
    let (parts, body) = request.into_parts();
    let mut store = match login(&shared, &parts).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let limits = &shared.config.limits;
    let Some(bytes) = read(body, limits.max_size_request).await else { return problem(StatusCode::BAD_REQUEST, &RequestError::Limit("maxSizeRequest")) };
    let request = match request::parse(&bytes, limits.max_calls_in_request as usize) {
        Ok(r) => r,
        Err(e) => return problem(StatusCode::BAD_REQUEST, &e),
    };
    let response = server::handle(&mut store, limits, request).await;
    no_cache(serde_json::to_value(response).unwrap_or_default())
}

async fn upload<S: Server>(State(shared): Ours<S>, Path(account): Path<String>, request: axum::extract::Request) -> Response {
    let (parts, body) = request.into_parts();
    let mut store = match login(&shared, &parts).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    if store.who().account_id != account {
        return StatusCode::NOT_FOUND.into_response();
    }
    let kind = parts.headers.get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok()).unwrap_or("application/octet-stream").to_string();
    let Some(bytes) = read(body, shared.config.limits.max_size_upload).await else { return problem(StatusCode::PAYLOAD_TOO_LARGE, &RequestError::Limit("maxSizeUpload")) };
    let size = bytes.len();
    match store.upload(bytes.to_vec()).await {
        Ok(blob) => (StatusCode::CREATED, [(header::CONTENT_TYPE, "application/json")], json!({ "accountId": account, "blobId": blob, "type": kind, "size": size }).to_string()).into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

#[derive(Deserialize)]
struct Accept {
    accept: Option<String>,
}

/// A name as a `filename*` parameter (RFC 8187).
fn filename(name: &str) -> String {
    let mut out = String::from("UTF-8''");
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

async fn download<S: Server>(State(shared): Ours<S>, Path((account, blob, name)): Path<(String, String, String)>, Query(accept): Query<Accept>, parts: Parts) -> Response {
    let mut store = match login(&shared, &parts).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    if store.who().account_id != account {
        return StatusCode::NOT_FOUND.into_response();
    }
    let bytes = match email::split_part_blob(&blob) {
        Some((message, part)) => match store.blob(message).await {
            Ok(Some(raw)) => email::parse(&raw).and_then(|m| email::part_bytes(&m, part)),
            Ok(None) => None,
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
        None => match store.blob(&blob).await {
            Ok(found) => found,
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
    };
    let Some(bytes) = bytes else { return StatusCode::NOT_FOUND.into_response() };
    let kind = accept.accept.filter(|t| t.contains('/') && t.bytes().all(|b| b.is_ascii_graphic() || b == b' ') && !t.contains([',', '"'])).unwrap_or_else(|| "application/octet-stream".into());
    let mut response = bytes.into_response();
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&kind).unwrap_or(HeaderValue::from_static("application/octet-stream")));
    if let Ok(d) = HeaderValue::from_str(&format!("attachment; filename*={}", filename(&name))) {
        h.insert(header::CONTENT_DISPOSITION, d);
    }
    // Served where the webmail is: never run, whatever it is.
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, immutable, max-age=31536000"));
    response
}

#[derive(Deserialize)]
struct Push {
    types: Option<String>,
    closeafter: Option<String>,
    ping: Option<u64>,
}

/// A StateChange, with only the kinds asked for (`*` for all).
fn change_for(account: &str, state: &str, types: &str) -> Value {
    let mut change = server::state_change(account, state);
    if types != "*" {
        let wanted: Vec<&str> = types.split(',').collect();
        if let Some(Value::Object(kinds)) = change["changed"].get_mut(account) {
            kinds.retain(|k, _| wanted.contains(&k.as_str()));
        }
    }
    change
}

async fn eventsource<S: Server>(State(shared): Ours<S>, Query(push): Query<Push>, parts: Parts) -> Response {
    let mut store = match login(&shared, &parts).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let account = store.who().account_id;
    let types = push.types.unwrap_or_else(|| "*".into());
    let once = push.closeafter.as_deref() == Some("state");
    let ping = push.ping.filter(|p| *p > 0).map(|p| Duration::from_secs(p).max(shared.config.least_ping));
    let check_every = shared.config.check_every;
    let (tell, events) = tokio::sync::mpsc::channel::<Event>(16);
    tokio::spawn(async move {
        let mut last = store.state().await.unwrap_or_default();
        let mut checked = tokio::time::Instant::now();
        loop {
            let wait = ping.unwrap_or(check_every).min(check_every);
            tokio::select! {
                () = store.changed() => {
                    let Ok(now) = store.state().await else { continue };
                    if now == last {
                        continue;
                    }
                    last = now;
                    let event = Event::default().event("state").data(change_for(&account, &last, &types).to_string());
                    if tell.send(event).await.is_err() || once {
                        return;
                    }
                }
                () = tokio::time::sleep(wait) => {
                    if let Some(p) = ping
                        && tell.send(Event::default().event("ping").data(json!({ "interval": p.as_secs() }).to_string())).await.is_err()
                    {
                        return;
                    }
                }
                () = tell.closed() => return,
            }
            if checked.elapsed() >= check_every {
                checked = tokio::time::Instant::now();
                if !store.still().await {
                    return;
                }
            }
        }
    });
    let stream = futures_util::stream::unfold(events, |mut events| async move { events.recv().await.map(|e| (Ok::<_, Infallible>(e), events)) });
    let mut response = Sse::new(stream).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache, no-store"));
    response
}

async fn websocket<S: Server>(State(shared): Ours<S>, parts: Parts) -> Response {
    let store = match login(&shared, &parts).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let mut parts = parts;
    let upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(u) => u,
        Err(r) => return r.into_response(),
    };
    if !parts.headers.get(header::SEC_WEBSOCKET_PROTOCOL).and_then(|h| h.to_str().ok()).is_some_and(|p| p.split(',').any(|p| p.trim() == "jmap")) {
        return (StatusCode::BAD_REQUEST, "Ask for the jmap subprotocol").into_response();
    }
    upgrade.protocols(["jmap"]).on_upgrade(move |socket| over_websocket(socket, store, shared))
}

fn request_error(id: Option<&Value>, error: &RequestError) -> String {
    let (status, mut body) = error.problem();
    body["@type"] = json!("RequestError");
    body["status"] = json!(status);
    if let Some(id) = id {
        body["requestId"] = id.clone();
    }
    body.to_string()
}

async fn over_websocket<S: Server>(mut socket: WebSocket, mut store: S::Store, shared: Arc<Shared<S>>) {
    let limits = shared.config.limits.clone();
    let account = store.who().account_id;
    // What a client asked to be told of, and the state it was last told.
    let mut push: Option<(String, String)> = None;
    let mut checked = tokio::time::Instant::now();
    loop {
        let check_every = shared.config.check_every;
        let text = tokio::select! {
            got = socket.recv() => match got {
                Some(Ok(Message::Text(t))) => t,
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(Message::Binary(_))) => {
                    let _ = socket.send(Message::Text(request_error(None, &RequestError::NotJson).into())).await;
                    continue;
                }
                Some(Ok(_)) => continue,
            },
            () = store.changed(), if push.is_some() => {
                let Ok(now) = store.state().await else { continue };
                let Some((types, last)) = &mut push else { continue };
                if now != *last {
                    *last = now.clone();
                    let mut change = change_for(&account, &now, types);
                    change["pushState"] = json!(now);
                    if socket.send(Message::Text(change.to_string().into())).await.is_err() {
                        return;
                    }
                }
                continue;
            }
            () = tokio::time::sleep(check_every) => String::new().into(),
        };
        if checked.elapsed() >= check_every {
            checked = tokio::time::Instant::now();
            if !store.still().await {
                let _ = socket.send(Message::Close(None)).await;
                return;
            }
        }
        if text.is_empty() {
            continue;
        }
        if text.len() as u64 > limits.max_size_request {
            let _ = socket.send(Message::Text(request_error(None, &RequestError::Limit("maxSizeRequest")).into())).await;
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            let _ = socket.send(Message::Text(request_error(None, &RequestError::NotJson).into())).await;
            continue;
        };
        let id = value.get("id").cloned();
        let reply = match value.get("@type").and_then(Value::as_str) {
            Some("Request") => {
                let request = serde_json::from_value::<Request>(value.clone()).map_err(|e| RequestError::NotRequest(e.to_string())).and_then(|r| request::check(&r, limits.max_calls_in_request as usize).map(|_| r));
                match request {
                    Ok(r) => {
                        let mut response = serde_json::to_value(server::handle(&mut store, &limits, r).await).unwrap_or_default();
                        response["@type"] = json!("Response");
                        if let Some(id) = &id {
                            response["requestId"] = id.clone();
                        }
                        response.to_string()
                    }
                    Err(e) => request_error(id.as_ref(), &e),
                }
            }
            Some("WebSocketPushEnable") => {
                let types = match value.get("dataTypes").and_then(Value::as_array) {
                    Some(t) => t.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","),
                    None => "*".into(),
                };
                let now = store.state().await.unwrap_or_default();
                let told = value.get("pushState").and_then(Value::as_str).map(String::from);
                push = Some((types.clone(), now.clone()));
                // A client that missed changes is told at once.
                match told {
                    Some(told) if told != now => {
                        let mut change = change_for(&account, &now, &types);
                        change["pushState"] = json!(now);
                        change.to_string()
                    }
                    _ => continue,
                }
            }
            Some("WebSocketPushDisable") => {
                push = None;
                continue;
            }
            _ => request_error(id.as_ref(), &RequestError::NotRequest("@type is Request, WebSocketPushEnable or WebSocketPushDisable".into())),
        };
        if socket.send(Message::Text(reply.into())).await.is_err() {
            return;
        }
    }
}
