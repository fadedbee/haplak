//! The shop to the outside world: a JSON API a page at a time, a sitemap,
//! an Atom feed of new products, and an export for admins only.

mod common;

use haplak::testing::{LiveClient, http};
use serde_json::Value;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

// ANCHOR: api
#[tokio::test(flavor = "multi_thread")]
async fn the_api_pages_through_the_catalogue() {
    let cluster =
        haplak::testing::cluster("ch16-api", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let get = |path: String| async move {
        let reply = http(addr, "GET", &path, None, &[]).await.unwrap();
        (
            reply.status,
            serde_json::from_str::<Value>(&reply.body).ok(),
        )
    };

    let (status, first) = get("/api/products".into()).await;
    let first = first.unwrap();
    assert_eq!(status, 200);
    assert_eq!(first["products"].as_array().unwrap().len(), 4);
    assert_eq!(first["products"][0]["code"], "linen-tea-towel");
    let next = first["next"].as_str().unwrap().to_string();
    let (_, second) = get(next).await;
    let second = second.unwrap();
    assert_eq!(second["products"].as_array().unwrap().len(), 4);
    assert!(second["next"].is_null());

    let (_, teapot) = get("/api/products/1".into()).await;
    let teapot = teapot.unwrap();
    assert_eq!(teapot["price_pence"], 2400);
    assert_eq!(teapot["available"], 6);
    assert_eq!(get("/api/products/99".into()).await.0, 404);
    assert_eq!(get("/api/products/coffee-maker".into()).await.0, 400);
    cluster.stop().await;
}
// ANCHOR_END: api

#[tokio::test(flavor = "multi_thread")]
async fn the_sitemap_and_feed_name_every_product_and_the_newest() {
    let cluster =
        haplak::testing::cluster("ch16-feeds", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let map = http(addr, "GET", "/sitemap.xml", None, &[])
        .await
        .unwrap()
        .body;
    let teapot = format!("<loc>http://{addr}/products/1</loc>");
    assert!(map.contains(&teapot), "{map}");

    // A new product: first in the feed.
    let staff = common::admin(&cluster, 0, "staff").await;
    let cosy = [
        ("code", "teapot-cosy"),
        ("name", "Knitted teapot cosy"),
        ("price", "12.50"),
        ("stock", "8"),
        ("description", "Keeps a pot hot."),
    ];
    let new = "/admin/products/new";
    let mut form = LiveClient::connect(addr, new, Some(&staff)).await;
    form.as_mut().unwrap().submit("save", &cosy).await.unwrap();
    let feed = http(addr, "GET", "/feed.xml", None, &[])
        .await
        .unwrap()
        .body;
    let first = feed.split("<entry>").nth(1).unwrap();
    assert!(first.contains("Knitted teapot cosy"), "{feed}");
    cluster.stop().await;
}

// ANCHOR: export
#[tokio::test(flavor = "multi_thread")]
async fn admins_can_download_an_export() {
    let cluster =
        haplak::testing::cluster("ch16-export", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let path = "/admin/export?format=postgres";
    let ann = common::customer(&cluster, 0, "ann").await;
    let refused = http(addr, "GET", path, Some(&ann), &[]).await.unwrap();
    assert_eq!(refused.status, 403);

    let staff = common::admin(&cluster, 0, "staff").await;
    let dump = http(addr, "GET", path, Some(&staff), &[]).await.unwrap();
    assert_eq!(dump.status, 200);
    assert!(dump.body.contains("CREATE TABLE"), "{}", &dump.body[..500]);
    assert!(dump.body.contains("brown-betty-4"));
    cluster.stop().await;
}
// ANCHOR_END: export
