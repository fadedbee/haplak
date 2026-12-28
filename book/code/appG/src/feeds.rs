//! For search engines and feed readers: a sitemap of the shop's pages,
//! and an Atom feed of its newest products.

use crate::App;
use crate::pure::models::Product;
use crate::pure::paths;
use haplak::axum::Router;
use haplak::axum::extract::State;
use haplak::axum::http::{HeaderMap, StatusCode, header};
use haplak::axum::response::{IntoResponse, Response};
use haplak::axum::routing::get;
use haplak::db::{Freshness, query};
use haplak::view::escape;
use std::sync::Arc;

/// How many products the feed lists, at most.
const NEWEST: usize = 20;

/// The routes.
pub fn routes(app: Arc<App>) -> Router {
    Router::new()
        .route(paths::SITEMAP, get(sitemap))
        .route(paths::FEED, get(feed))
        .with_state(app)
}

// ANCHOR: base
/// The shop's address: the config's `base_url`, or the address this
/// request came to.
fn base(app: &App, headers: &HeaderMap) -> String {
    if let Some(url) = &app.base_url {
        return url.trim_end_matches('/').to_string();
    }
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    format!("http://{}", host.unwrap_or("localhost"))
}
// ANCHOR_END: base

// ANCHOR: sitemap
/// Every page a search engine should know: the fixed ones, and each
/// product's.
async fn sitemap(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Response {
    let base = base(&app, &headers);
    let read = app
        .db
        .read_async(Freshness::Local, |tx| tx.all::<Product>());
    let Ok(products) = read.await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let sold = products.iter().filter(|p| !p.discontinued);
    let fixed = [paths::home(), paths::about(), paths::products()];
    let pages = fixed.into_iter().chain(sold.map(|p| paths::product(p.id)));
    let mut xml = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n"
    ));
    for page in pages {
        xml += &format!(
            "  <url><loc>{}</loc></url>\n",
            escape(&format!("{base}{page}"))
        );
    }
    xml += "</urlset>\n";
    ([(header::CONTENT_TYPE, "application/xml")], xml).into_response()
}
// ANCHOR_END: sitemap

// ANCHOR: feed
/// The last products added that are still sold, newest first, as an Atom
/// feed.
async fn feed(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let base = base(&app, &headers);
    // ANCHOR: query
    let read = app.db.read_async(Freshness::Local, |tx| {
        tx.select(&query!(
            FROM Product WHERE added_at IS NOT NULL
            ORDER BY added_at DESC LIMIT {NEWEST} // <1>
        ))
    });
    // ANCHOR_END: query
    let Ok(products) = read.await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let sold = products.iter().filter(|p| !p.discontinued); // <2>
    let newest: Vec<&Product> = sold.collect();
    let added = |p: &Product| p.added_at.map(|at| at.to_string()); // <3>
    let updated = newest.first().and_then(|p| added(p));
    let updated = updated.unwrap_or_else(|| app.db.now().to_string());
    let mut xml = format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<feed xmlns=\"http://www.w3.org/2005/Atom\">\n",
            "  <title>{shop}: new in</title>\n",
            "  <id>{base}/</id>\n",
            "  <link href=\"{base}/\"/>\n",
            "  <updated>{updated}</updated>\n"
        ),
        shop = escape(crate::NAME),
        base = escape(&base),
        updated = updated,
    );
    for p in newest {
        let url = escape(&format!("{base}{}", paths::product(p.id)));
        xml += &format!(
            concat!(
                "  <entry>\n    <title>{}</title>\n    <id>{}</id>\n",
                "    <link href=\"{}\"/>\n    <updated>{}</updated>\n",
                "    <summary>{}</summary>\n  </entry>\n"
            ),
            escape(&p.name),
            url,
            url,
            added(p).unwrap_or_default(),
            escape(&p.description),
        );
    }
    xml += "</feed>\n";
    ([(header::CONTENT_TYPE, "application/atom+xml")], xml).into_response()
}
// ANCHOR_END: feed
