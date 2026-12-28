//! The product form: checked as it's typed, refused when a code is taken,
//! and saved by the live page when it's sent.

use haplak::db::Freshness;
use haplak::testing::{LiveClient, Outcome, http};
use shop::pure::models::Product;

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

// ANCHOR: live
#[tokio::test(flavor = "multi_thread")]
async fn the_form_checks_each_field_and_saves() {
    let cluster =
        haplak::testing::cluster("ch05-live", 1, app, shop::router).await;
    let mut page =
        LiveClient::connect(cluster.addr(0), "/admin/products/new", None)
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

    let saved = page.submit("save", NEW).await.unwrap(); // <1>
    let cosy = "/products/9";
    assert_eq!(saved, Outcome::Navigated(cosy.into()));
    let html = page.html();
    assert!(html.contains("£12.50") && html.contains("8 in stock"));
    cluster.stop().await;
}
// ANCHOR_END: live

// ANCHOR: refused
#[tokio::test(flavor = "multi_thread")]
async fn a_form_with_a_problem_is_not_saved() {
    let cluster =
        haplak::testing::cluster("ch05-refused", 1, app, shop::router)
            .await;
    let addr = cluster.addr(0);
    let mut page = LiveClient::connect(addr, "/admin/products/new", None)
        .await
        .unwrap();

    let mut bad = NEW.to_vec();
    bad[2] = ("price", "lots");
    let sent = page.submit("save", &bad).await.unwrap();
    assert_eq!(sent, Outcome::Stayed); // <1>
    assert!(page.html().contains("Give the price in pounds"));

    let mut taken = NEW.to_vec();
    taken[0] = ("code", "brown-betty-4");
    let sent = page.submit("save", &taken).await.unwrap();
    assert_eq!(sent, Outcome::Stayed);
    assert!(page.html().contains("Another product has this code."));

    let cosy = http(addr, "GET", "/products/9", None, &[]);
    assert_eq!(cosy.await.unwrap().status, 404); // <2>
    cluster.stop().await;
}
// ANCHOR_END: refused

// ANCHOR: corrected
#[tokio::test(flavor = "multi_thread")]
async fn a_products_code_is_corrected_but_its_address_stays() {
    let cluster =
        haplak::testing::cluster("ch05-edit", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let path = "/admin/products/8/edit";
    let mut page = LiveClient::connect(addr, path, None).await.unwrap();
    assert!(page.html().contains("value=\"9.00\""), "{}", page.html());

    let mut changed = [
        ("code", "glass-teapot"),
        ("name", "Linen tea towel"),
        ("price", "9.50"),
        ("stock", "20"),
        ("description", "Dries a teapot without a streak."),
    ];
    let sent = page.submit("save", &changed).await.unwrap();
    assert_eq!(sent, Outcome::Stayed);
    assert!(page.html().contains("Another product has this code."));

    changed[0] = ("code", "linen-towel");
    let saved = page.submit("save", &changed).await.unwrap();
    assert_eq!(saved, Outcome::Navigated("/products/8".into()));
    assert!(page.html().contains("£9.50"), "{}", page.html());
    let form = http(addr, "GET", path, None, &[]).await.unwrap().body;
    assert!(form.contains("value=\"linen-towel\""), "{form}");
    cluster.stop().await;
}
// ANCHOR_END: corrected

// ANCHOR: kept
#[tokio::test(flavor = "multi_thread")]
async fn a_change_keeps_the_stock_there_is_now() {
    let cluster =
        haplak::testing::cluster("ch05-kept", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let path = "/admin/products/8/edit";
    let mut page = LiveClient::connect(addr, path, None).await.unwrap();

    // While the form is open, one of the twenty towels goes.
    let db = &cluster.nodes[0].context.db;
    db.write(|tx| {
        let towel = tx.get::<Product, _>(&8)?.unwrap();
        tx.update(Product { stock: 19, ..towel }) // <1>
    })
    .unwrap();

    let changed = [
        ("code", "linen-towel"),
        ("name", "Linen towel"),
        ("price", "9.00"),
        ("stock", "20"), // <2>
        ("description", "Dries a teapot without a streak."),
    ];
    page.submit("save", &changed).await.unwrap();
    let towel = db
        .read(Freshness::Latest, |tx| tx.get::<Product, _>(&8))
        .unwrap()
        .unwrap();
    assert_eq!((towel.name.as_str(), towel.stock), ("Linen towel", 19));
    cluster.stop().await;
}
// ANCHOR_END: kept
