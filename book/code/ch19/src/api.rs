//! A JSON API for the catalogue, for other programs: the products a page
//! at a time, and each product.

use crate::App;
use crate::core::pages::{Cursor, PAGE};
use crate::core::paths;
use crate::models::Product;
use haplak::axum::Router;
use haplak::axum::extract::{Path, Query, State};
use haplak::axum::http::StatusCode;
use haplak::axum::response::{IntoResponse, Json, Response};
use haplak::axum::routing::get;
use haplak::db::Freshness;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ANCHOR: shape
/// A product, as the API shows it: what another program needs, and
/// nothing it shouldn't depend on (the shop's own fields may change).
#[derive(Serialize)]
pub struct ApiProduct {
    pub code: String,
    pub name: String,
    pub price_pence: u64,
    pub stock: u32,
    pub description: String,
    /// No longer sold (and left out of the pages of products).
    pub discontinued: bool,
    /// Its page in the shop, and its picture, if it has one.
    pub url: String,
    pub picture: Option<String>,
}

impl From<Product> for ApiProduct {
    fn from(p: Product) -> ApiProduct {
        ApiProduct {
            url: paths::product(&p.code),
            picture: p.picture_path(),
            code: p.code,
            name: p.name,
            price_pence: p.price_pence,
            stock: p.stock,
            description: p.description,
            discontinued: p.discontinued,
        }
    }
}

/// A page of products, and the address of the next page, if there is one.
#[derive(Serialize)]
pub struct ApiPage {
    pub products: Vec<ApiProduct>,
    pub next: Option<String>,
}
// ANCHOR_END: shape

// ANCHOR: routes
/// The API's routes.
pub fn routes(app: Arc<App>) -> Router {
    Router::new()
        .route(paths::API_PRODUCTS, get(products))
        .route(paths::API_PRODUCT, get(product))
        .with_state(app)
}
// ANCHOR_END: routes

/// Where a page starts, as the query gives it.
#[derive(Deserialize)]
struct Start {
    after: Option<u64>,
    #[serde(default)]
    skip: usize,
}

// ANCHOR: products
/// A page of products still sold, cheapest first: the catalogue's pages,
/// as JSON.
async fn products(
    State(app): State<Arc<App>>,
    Query(start): Query<Start>,
) -> Response {
    let cursor = start.after.map(|price| Cursor {
        price,
        skip: start.skip,
    });
    let Cursor { price, skip } = cursor.unwrap_or_default();
    let read = app.db.read_async(Freshness::Local, move |tx| {
        let rows = crate::pages::still_sold(tx, price.., skip + PAGE + 1);
        rows.map(|mut rows| rows.split_off(skip.min(rows.len())))
    });
    let Ok(mut rows) = read.await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let more = rows.len() > PAGE;
    rows.truncate(PAGE);
    let next = more.then(|| {
        let prices: Vec<u64> = rows.iter().map(|p| p.price_pence).collect();
        let next = cursor.unwrap_or_default().next(&prices);
        format!(
            "{}?after={}&skip={}",
            paths::api_products(),
            next.price,
            next.skip
        )
    });
    let products = rows.into_iter().map(ApiProduct::from).collect();
    Json(ApiPage { products, next }).into_response()
}
// ANCHOR_END: products

/// One product, or 404.
async fn product(
    State(app): State<Arc<App>>,
    Path(code): Path<String>,
) -> Response {
    let read = app.db.read_async(Freshness::Local, move |tx| {
        tx.get::<Product, _>(&code)
    });
    match read.await {
        Ok(Some(product)) => {
            Json(ApiProduct::from(product)).into_response()
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
