//! The plain HTTP routes, for what a live page can't do: set a cookie (its
//! updates travel over a WebSocket, which has no headers to put one in),
//! and serve files. Anything can post here, so each route checks what's
//! posted.

use crate::App;
use crate::baskets;
use crate::pure::basket::SESSION_KEY;
use crate::pure::paths;
use crate::pure::picture::Kind;
use haplak::axum::Router;
use haplak::axum::extract::{Form, Path, State};
use haplak::axum::http::{HeaderMap, StatusCode, header};
use haplak::axum::response::{IntoResponse, Redirect, Response};
use haplak::axum::routing::{get, post};
use haplak::db::{Error, Freshness};
use haplak::view::{LOCALE_KEY, csrf_valid};
use std::sync::Arc;

/// A posted form's fields, as sent.
type Posted = Vec<(String, String)>;

// ANCHOR: routes
/// The plain routes.
pub fn routes(app: Arc<App>) -> Router {
    Router::new()
        .route(paths::ADD_TO_BASKET, post(add_to_basket))
        .route(paths::PICTURE, get(picture))
        .route(paths::FORGET, post(forget))
        .route(paths::LANGUAGE, post(language))
        .with_state(app)
}
// ANCHOR_END: routes

// ANCHOR: add
/// One of a product into the visitor's basket: a new basket, and a session
/// cookie naming it, if they have none.
async fn add_to_basket(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Form(posted): Form<Posted>,
) -> Response {
    let field =
        |name| posted.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    let product = field("product").and_then(|id| id.parse().ok());
    let product: u64 = product.unwrap_or(0);
    let token = field("_csrf_token").map_or("", String::as_str);
    if !csrf_valid(&app.secret, token) {
        return back(&paths::product(product), "expired");
    }
    let session = app.sessions.read(&headers); // <1>
    let (basket, new) = match session.get(SESSION_KEY) {
        Some(id) => (id.clone(), false),
        None => match baskets::new_id() {
            Ok(id) => (id, true),
            Err(_) => {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        },
    };
    let added = baskets::add(&app.db, basket.clone(), product).await;
    let to = match added {
        Ok(()) => Redirect::to(&paths::basket()),
        Err(Error::BelowSum { .. }) => Redirect::to(&format!(
            "{}?problem=sold-out",
            paths::product(product)
        )),
        Err(_) => Redirect::to(&format!(
            "{}?problem=unavailable",
            paths::product(product)
        )),
    };
    if new {
        let cookie = app
            .sessions
            .put_keeping(&session, &[(SESSION_KEY, &basket)]);
        (cookie, to).into_response() // <2>
    } else {
        to.into_response()
    }
}
// ANCHOR_END: add

// ANCHOR: picture
/// A product's picture, if `version` is its picture's: served with the
/// kind its bytes are, and kept by browsers for a year.
async fn picture(
    State(app): State<Arc<App>>,
    Path((id, version)): Path<(u64, String)>,
) -> Response {
    let read = app.db.read_async(Freshness::Local, move |tx| {
        tx.get::<crate::pure::models::Product, _>(&id)
    });
    let Ok(Some(product)) = read.await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(file) = product.picture.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !file.commitment().hex().starts_with(&version) || version.len() < 16
    {
        return StatusCode::NOT_FOUND.into_response(); // <1>
    }
    let Ok(bytes) = app.db.read_blob_async(file).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(kind) = Kind::of(&bytes) else {
        return StatusCode::NOT_FOUND.into_response(); // <2>
    };
    let forever = "public, max-age=31536000, immutable";
    let headers = [
        (header::CONTENT_TYPE, kind.media_type()),
        (header::CACHE_CONTROL, forever), // <3>
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'"), // <4>
    ];
    (headers, bytes).into_response()
}
// ANCHOR_END: picture

// ANCHOR: forget
/// Forgets the logged-in customer, if they typed their username to
/// confirm it, and ends their session.
async fn forget(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Form(posted): Form<Posted>,
) -> Response {
    let back = |problem| back(&paths::forget(), problem);
    let session = app.sessions.read(&headers);
    let Some(me) = app.auth.current(&session) else {
        return Redirect::to(&haplak::auth::paths::login()).into_response();
    };
    let field =
        |name| posted.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    let token = field("_csrf_token").map_or("", String::as_str);
    if !csrf_valid(&app.secret, token) {
        return back("expired");
    }
    let typed = field("confirm").map(|t| t.trim().to_lowercase());
    if typed != me.username {
        return back("confirm"); // <1>
    }
    match crate::customers::forget(&app.db, me.id).await {
        Ok(_) => (app.sessions.clear(), Redirect::to("/")).into_response(),
        Err(Error::Refused(_)) => back("admin"),
        Err(_) => back("unavailable"),
    }
}
// ANCHOR_END: forget

// ANCHOR: language
/// The visitor's choice of language, kept in their session; then back to
/// the page they were on.
async fn language(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Form(posted): Form<Posted>,
) -> Response {
    let field =
        |name| posted.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    let token = field("_csrf_token").map_or("", String::as_str);
    let locale = field("locale").map_or("", String::as_str);
    if !csrf_valid(&app.secret, token)
        || !app.i18n.locales().contains(&locale)
    {
        return Redirect::to("/").into_response(); // <1>
    }
    let session = app.sessions.read(&headers);
    let cookie =
        app.sessions.put_keeping(&session, &[(LOCALE_KEY, locale)]); // <2>
    (cookie, Redirect::to(&same_site_path(&headers))).into_response()
}

/// The path of the page the request came from, if it's one of the shop's
/// (its `Referer`); else the home page.
fn same_site_path(headers: &HeaderMap) -> String {
    let referer =
        headers.get(header::REFERER).and_then(|r| r.to_str().ok());
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let path = match (referer, host) {
        (Some(r), Some(h)) => r
            .strip_prefix("http://")
            .or_else(|| r.strip_prefix("https://"))
            .and_then(|rest| rest.strip_prefix(h)),
        _ => None,
    };
    match path {
        Some(p) if p.starts_with('/') && !p.starts_with("//") => {
            p.to_string()
        }
        _ => paths::home(),
    }
}
// ANCHOR_END: language

/// Back to the form, with the name of a problem for it to show.
fn back(form: &str, problem: &str) -> Response {
    Redirect::to(&format!("{form}?problem={problem}")).into_response()
}
