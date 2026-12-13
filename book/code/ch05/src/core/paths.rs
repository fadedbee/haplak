//! Every page's URL, listed once. `paths::HOME` is the pattern, for the
//! router, and `paths::home()` builds the path, for links.

// ANCHOR: routes
haplak::routes! {
    home = "/",
    about = "/about",
    products = "/products",
    product = "/products/{code}",
    // ANCHOR: admin
    new_product = "/admin/products/new",
    edit_product = "/admin/products/{code}/edit",
    // ANCHOR_END: admin
}
// ANCHOR_END: routes
