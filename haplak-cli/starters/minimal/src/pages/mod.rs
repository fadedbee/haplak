//! The pages, one module each.

mod home;

use crate::App;
use crate::core::paths;
use haplak::view::LiveSession;

// haplak: pages

/// Every page, at its URL.
pub fn routes(pages: LiveSession<App>) -> LiveSession<App> {
    pages.live::<home::Home>(paths::HOME)
    // haplak: routes
}
