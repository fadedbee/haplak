//! The plain HTTP routes, for what a live page can't do: set a cookie (its
//! updates travel over a WebSocket, which has no headers to put one in).
//! Anything can post here, so each route checks what's posted.

use crate::App;
use crate::baskets;
use crate::pure::basket::SESSION_KEY;
use crate::pure::paths;
use haplak::axum::Router;
use haplak::axum::extract::{Form, State};
use haplak::axum::http::{HeaderMap, StatusCode};
use haplak::axum::response::{IntoResponse, Redirect, Response};
use haplak::axum::routing::post;
use haplak::db::Error;
use haplak::view::csrf_valid;
use std::sync::Arc;

/// A posted form's fields, as sent.
type Posted = Vec<(String, String)>;

// ANCHOR: routes
/// The plain routes.
pub fn routes(app: Arc<App>) -> Router {
    Router::new()
        .route(paths::ADD_TO_BASKET, post(add_to_basket))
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

/// Back to the form, with the name of a problem for it to show.
fn back(form: &str, problem: &str) -> Response {
    Redirect::to(&format!("{form}?problem={problem}")).into_response()
}
