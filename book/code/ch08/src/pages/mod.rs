//! The pages, one module each.

mod about;
mod basket;
mod home;
mod product;
mod product_form;
mod product_list;
mod stock;

use crate::App;
use crate::pure::paths;
use haplak::prelude::*;
use haplak::view::LiveSession;

// haplak: pages

// ANCHOR: routes
/// Every page, at its URL.
pub fn routes(pages: LiveSession<App>) -> LiveSession<App> {
    pages
        .live::<home::Home>(paths::HOME)
        .live::<about::About>(paths::ABOUT)
        .live::<product_list::ProductList>(paths::PRODUCTS)
        .live::<product::ProductPage>(paths::PRODUCT)
        .live::<basket::BasketPage>(paths::BASKET)
    // haplak: routes
}
// ANCHOR_END: routes

// ANCHOR: admin
/// The admins' pages, at their URLs.
pub fn admin_routes(pages: LiveSession<App>) -> LiveSession<App> {
    pages
        .live::<stock::StockPage>(paths::STOCK)
        .live::<product_form::ProductForm>(paths::NEW_PRODUCT)
        .live::<product_form::ProductForm>(paths::EDIT_PRODUCT)
}
// ANCHOR_END: admin

// ANCHOR: unavailable
/// The page to show when the database can't be read: 503, Service
/// Unavailable.
fn unavailable(_: haplak::db::Error) -> Refusal {
    Refusal::Status(503, msg!("app-unavailable"))
}
// ANCHOR_END: unavailable
