//! Every page's URL, listed once. `paths::HOME` is the pattern, for the
//! router, and `paths::home()` builds the path, for links.

// ANCHOR: routes
haplak::routes! {
    home = "/",
    about = "/about",
}
// ANCHOR_END: routes
