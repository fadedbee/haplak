//! The pages, one module each.

mod about;
mod home;

use crate::App;
use crate::core::paths;
use haplak::view::LiveSession;

// haplak: pages

// ANCHOR: routes
/// Every page, at its URL.
pub fn routes(pages: LiveSession<App>) -> LiveSession<App> {
    pages
        .live::<home::Home>(paths::HOME)
        .live::<about::About>(paths::ABOUT)
    // haplak: routes
}
// ANCHOR_END: routes
