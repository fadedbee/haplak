//! `/up`, every app's health check (as Rails'). It answers **200** when the node serves, a
//! quorum of the cluster is functioning, and it has caught up with the decided log, and
//! **503** otherwise; load balancers and rolling restarts wait on it. A request from this
//! machine (a loopback address) also gets the figures, as JSON, for `shop status`; others
//! get only the code.
//!
//! `/up/holds` says what the node's database holds ([`haplak_db::pure::upgrade::Inventory`]: its
//! formats and models, no rows), to this machine only: `shop check-upgrade` judges it.

use crate::pure::health::Health;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use haplak_db::Database;
use std::sync::Arc;

/// The path.
pub const PATH: &str = "/up";
/// Where the node says what its database holds. Don't rename it: `check-upgrade` in a newer
/// program asks this of an older one.
pub const HOLDS: &str = "/up/holds";

/// The route, for merging into an app's router (`haplak::App` does).
pub fn router(db: Arc<Database>) -> Router {
    Router::new().route(PATH, get(up)).route(HOLDS, get(holds)).with_state(db)
}

/// This node's health now.
pub fn health(db: &Database) -> Health {
    judge(&db.node().status().snapshot(), db)
}

/// This node's health, from its view of the cluster (`status`) and what it has applied.
pub fn judge(status: &haplak_consensus::Status, db: &Database) -> Health {
    let functioning = status.nodes.iter().filter(|n| n.functioning).count();
    let health = Health::judge(status.id, functioning, status.nodes.len(), db.applied().0, status.known_decided);
    if db.stopped().is_some() { health.stopped() } else { health }
}

/// Whether a request came from this machine: a loopback address, including an IPv4 one
/// reaching a listener on `[::]` (as `::ffff:127.0.0.1`).
pub fn is_local(request: &Request) -> bool {
    haplak_view::client_addr(request.extensions()).is_some_and(|a| a.ip().to_canonical().is_loopback())
}

async fn up(State(db): State<Arc<Database>>, request: Request) -> Response {
    let health = health(&db);
    let code = if health.is_up() { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    let local = is_local(&request);
    let no_store = [(header::CACHE_CONTROL, "no-store")];
    if local { (code, no_store, axum::Json(health)).into_response() } else { (code, no_store).into_response() }
}

async fn holds(State(db): State<Arc<Database>>, request: Request) -> Response {
    if !is_local(&request) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match db.inventory() {
        Ok(inventory) => ([(header::CACHE_CONTROL, "no-store")], axum::Json(inventory)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
