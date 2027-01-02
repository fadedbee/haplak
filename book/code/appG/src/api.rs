//! A JSON API for the catalogue, for other programs: the products a page
//! at a time, and each product.

use crate::App;
use crate::pure::models::{ProductIndex, Stock};
use crate::pure::pages::PAGE;
use crate::pure::paths;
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
    pub id: u64,
    pub code: String,
    pub name: String,
    pub price_pence: u64,
    /// How many can be bought now.
    pub available: u32,
    pub description: String,
    /// No longer sold (and left out of the pages of products).
    pub discontinued: bool,
    /// Its page in the shop, and its picture, if it has one.
    pub url: String,
    pub picture: Option<String>,
}

impl From<Stock> for ApiProduct {
    fn from(stock: Stock) -> ApiProduct {
        let p = stock.product;
        ApiProduct {
            available: stock.available,
            url: paths::product(p.id),
            picture: p.picture_path(),
            id: p.id,
            code: p.code,
            name: p.name,
            price_pence: p.price_pence,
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

/// Where a page starts, as the query gives it: after the product with
/// this price and id.
#[derive(Deserialize)]
struct Start {
    #[serde(default)]
    after: u64,
    #[serde(default)]
    id: u64,
}

// ANCHOR: products
/// A page of products still sold, cheapest first: the catalogue's pages,
/// as JSON.
async fn products(
    State(app): State<Arc<App>>,
    Query(start): Query<Start>,
) -> Response {
    let read = app.db.read_async(Freshness::Local, move |tx| {
        let rest = ProductIndex::on_sale.after(&start.after, &start.id);
        let rows = tx.first_n_by(rest, .., PAGE + 1)?;
        tx.view_each::<Stock>(rows)
    });
    let Ok(mut rows) = read.await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let more = rows.len() > PAGE;
    rows.truncate(PAGE);
    let next = rows.last().filter(|_| more).map(|last| {
        let (after, id) = (last.price_pence, last.id);
        format!("{}?after={after}&id={id}", paths::api_products())
    });
    let products = rows.into_iter().map(ApiProduct::from).collect();
    Json(ApiPage { products, next }).into_response()
}
// ANCHOR_END: products

/// One product, or 404.
async fn product(
    State(app): State<Arc<App>>,
    Path(id): Path<u64>,
) -> Response {
    let read = app
        .db
        .read_async(Freshness::Local, move |tx| tx.get::<Stock, _>(&id));
    match read.await {
        Ok(Some(found)) => Json(ApiProduct::from(found)).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
