//! The product form: for admins only, checked as it's typed, refused when a
//! code is taken, and saved by the live page when it's sent.

mod common;

use haplak::testing::{LiveClient, Outcome, http};

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

const NEW: &[(&str, &str)] = &[
    ("code", "teapot-cosy"),
    ("name", "Knitted teapot cosy"),
    ("price", "12.50"),
    ("stock", "8"),
    ("description", "Keeps a pot of tea hot for an hour."),
];

#[tokio::test(flavor = "multi_thread")]
async fn the_form_checks_each_field_and_saves() {
    let cluster =
        haplak::testing::cluster("ch08-live", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let staff = common::admin(&cluster, 0, "staff").await;
    let mut page =
        LiveClient::connect(addr, "/admin/products/new", Some(&staff))
            .await
            .unwrap();

    let code = [("code", "brown-betty-4")];
    page.change("check", &code, "code", &[]).await.unwrap();
    assert!(page.html().contains("Another product has this code."));

    let typed = [("code", "teapot-cosy"), ("price", "lots")];
    page.change("check", &typed, "price", &[]).await.unwrap();
    let html = page.html();
    assert!(html.contains("Give the price in pounds"), "{html}");
    assert!(!html.contains("Another product has this code."), "{html}");

    // The product's page is in the shop's live session, not the admins':
    // the browser loads it in full.
    let saved = page.submit("save", NEW).await.unwrap();
    let cosy = "/products/teapot-cosy";
    assert_eq!(saved, Outcome::Redirected(cosy.into()));
    let shown = http(addr, "GET", cosy, None, &[]).await.unwrap().body;
    assert!(shown.contains("£12.50") && shown.contains("8 in stock"));
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_with_a_problem_is_not_saved() {
    let cluster =
        haplak::testing::cluster("ch08-refused", 1, app, shop::router)
            .await;
    let addr = cluster.addr(0);
    let staff = common::admin(&cluster, 0, "staff").await;
    let mut page =
        LiveClient::connect(addr, "/admin/products/new", Some(&staff))
            .await
            .unwrap();

    let mut bad = NEW.to_vec();
    bad[2] = ("price", "lots");
    let sent = page.submit("save", &bad).await.unwrap();
    assert_eq!(sent, Outcome::Stayed);
    assert!(page.html().contains("Give the price in pounds"));

    let mut taken = NEW.to_vec();
    taken[0] = ("code", "brown-betty-4");
    let sent = page.submit("save", &taken).await.unwrap();
    assert_eq!(sent, Outcome::Stayed);
    assert!(page.html().contains("Another product has this code."));

    let cosy = http(addr, "GET", "/products/teapot-cosy", None, &[]);
    assert_eq!(cosy.await.unwrap().status, 404);
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_product_is_changed_but_keeps_its_code() {
    let cluster =
        haplak::testing::cluster("ch08-edit", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let staff = common::admin(&cluster, 0, "staff").await;
    let path = "/admin/products/linen-tea-towel/edit";
    let mut page =
        LiveClient::connect(addr, path, Some(&staff)).await.unwrap();
    assert!(page.html().contains("value=\"9.00\""), "{}", page.html());

    let changed = [
        ("code", "another-code"),
        ("name", "Linen tea towel"),
        ("price", "9.50"),
        ("stock", "20"),
        ("description", "Dries a teapot without a streak."),
    ];
    let saved = page.submit("save", &changed).await.unwrap();
    let towel = "/products/linen-tea-towel";
    assert_eq!(saved, Outcome::Redirected(towel.into()));
    let shown = http(addr, "GET", towel, None, &[]).await.unwrap().body;
    assert!(shown.contains("£9.50"), "{shown}");
    let other = http(addr, "GET", "/products/another-code", None, &[]);
    assert_eq!(other.await.unwrap().status, 404);
    cluster.stop().await;
}
