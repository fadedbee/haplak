//! Every page's URL, listed once. `paths::HOME` is the pattern, for the
//! router, and `paths::home()` builds the path, for links.

// ANCHOR: routes
haplak::routes! {
    home = "/",
    about = "/about",
    products = "/products",
    product = "/products/{id}",
    basket = "/basket",
    search = "/search",
    language = "/language",
    picture = "/pictures/{id}/{version}",
    // ANCHOR: outside
    api_products = "/api/products",
    api_product = "/api/products/{id}",
    sitemap = "/sitemap.xml",
    feed = "/feed.xml",
    // ANCHOR_END: outside
    // ANCHOR: orders
    checkout = "/checkout",
    orders = "/orders",
    forget = "/account/forget",
    order = "/orders/{id}",
    // ANCHOR_END: orders
    // ANCHOR: basket
    add_to_basket = "/basket/add",
    // ANCHOR_END: basket
    // ANCHOR: admin
    stock = "/admin/stock",
    recent_orders = "/admin/orders",
    edit_picture = "/admin/products/{id}/picture",
    new_product = "/admin/products/new",
    edit_product = "/admin/products/{id}/edit",
    // ANCHOR_END: admin
}
// ANCHOR_END: routes
