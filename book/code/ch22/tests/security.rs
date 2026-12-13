//! What keeps the shop's pages safe in a browser: the security headers on
//! every page and file it serves, whatever answers it; and how a shop that
//! needs a looser policy says so.

use haplak::Security;
use haplak::testing::http;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

// ANCHOR: headers
#[tokio::test(flavor = "multi_thread")]
async fn every_answer_carries_the_security_headers() {
    let cluster =
        haplak::testing::cluster("ch21-headers", 1, app, shop::router)
            .await;
    let paths = [
        "/", // a live page
        "/products/brown-betty-4",
        "/login",        // haplak-auth's
        "/api/products", // JSON
        "/feed.xml",     // Atom
        "/admin/stock",  // sent to log in
        "/no-such-page", // not found
    ];
    for path in paths {
        let reply =
            http(cluster.addr(0), "GET", path, None, &[]).await.unwrap();
        let policy = reply.header("content-security-policy");
        let policy = policy.unwrap_or_else(|| panic!("{path}: no policy"));
        assert!(policy.contains("script-src 'self';"), "{path}: {policy}");
        assert!(policy.contains("frame-ancestors 'none'"), "{path}");
        let sniff = reply.header("x-content-type-options");
        assert_eq!(sniff, Some("nosniff"), "{path}");
        assert_eq!(reply.header("x-frame-options"), Some("DENY"), "{path}");
    }
    cluster.stop().await;
}
// ANCHOR_END: headers

// ANCHOR: looser
#[tokio::test(flavor = "multi_thread")]
async fn a_shop_may_loosen_its_policy() {
    // Pictures served from elsewhere, say, as well as from the shop.
    let pictures = "https://pictures.kettle-and-crumb.example";
    let looser = || {
        let policy = Security::strict().allow("img-src", pictures);
        app().security(policy)
    };
    let cluster =
        haplak::testing::cluster("ch21-looser", 1, looser, shop::router)
            .await;
    let home = http(cluster.addr(0), "GET", "/", None, &[]).await.unwrap();
    let policy = home.header("content-security-policy").unwrap();
    let wanted = format!("img-src 'self' data: blob: {pictures};");
    assert!(policy.contains(&wanted), "{policy}");
    cluster.stop().await;
}
// ANCHOR_END: looser
