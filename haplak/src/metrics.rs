//! `/metrics`, every app's figures in Prometheus's text format (see
//! [`crate::pure::metrics`]). It answers only requests from this machine (a monitoring
//! agent on each host, or an ssh tunnel); others get 404, as if it weren't there.

use crate::pure::metrics::{self, Responses};
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use haplak_db::Database;
use haplak_view::OpenPages;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The path.
pub const PATH: &str = "/metrics";

/// The HTTP responses a node has given, by class, counted as they go.
#[derive(Default)]
pub struct Counters([AtomicU64; 5]);

impl Counters {
    /// Counts a response with this status code.
    pub fn count(&self, code: u16) {
        if let Some(i) = metrics::class(code) {
            self.0[i].fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn now(&self) -> Responses {
        std::array::from_fn(|i| self.0[i].load(Ordering::Relaxed))
    }
}

/// The route, for merging into an app's router (`haplak::App` does): the node's database,
/// its file (for its size), and the responses counted.
pub fn router(db: Arc<Database>, db_path: PathBuf, counters: Arc<Counters>) -> Router {
    Router::new().route(PATH, get(serve)).with_state((db, Arc::new(db_path), counters, None))
}

/// As [`router`], with the app's live pages' figures too (`haplak::App` gives them).
pub fn router_with(db: Arc<Database>, db_path: PathBuf, counters: Arc<Counters>, pages: OpenPages) -> Router {
    Router::new().route(PATH, get(serve)).with_state((db, Arc::new(db_path), counters, Some(pages)))
}

type Served = (Arc<Database>, Arc<PathBuf>, Arc<Counters>, Option<OpenPages>);

async fn serve(State((db, db_path, counters, pages)): State<Served>, request: Request) -> Response {
    if !crate::up::is_local(&request) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let status = db.node().status().snapshot();
    let health = crate::up::judge(&status, &db);
    let db_bytes = std::fs::metadata(db_path.as_path()).ok().map(|m| m.len());
    let figures = pages.as_ref().map(|p| (p.open(), p.figures()));
    let text = metrics::render_with(&status, &health, db_bytes, &counters.now(), figures.as_ref().map(|(open, f)| (*open, f)));
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], text).into_response()
}

/// `router`, counting every response it gives in `counters`.
pub fn counted(router: Router, counters: Arc<Counters>) -> Router {
    router.layer(axum::middleware::map_response(move |response: Response| {
        counters.count(response.status().as_u16());
        async move { response }
    }))
}
