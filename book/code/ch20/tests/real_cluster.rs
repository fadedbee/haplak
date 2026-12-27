//! What check.sh can't do with curl: placing an order, on the live
//! checkout page, and discontinuing a product, on the live stock page. They
//! run against check.sh's cluster, so `cargo test` leaves them out; check.sh
//! runs each by name, with `--ignored`.

mod common;

use haplak::testing::LiveClient;
use std::time::Duration;

// ANCHOR: order
/// Places an order on the node at `$CHECK_ADDR`, as the customer whose
/// session cookie is `$CHECK_SESSION`, and prints the order's path.
#[tokio::test]
#[ignore = "run by check.sh, against its cluster"]
async fn place_an_order() {
    let var = |name| std::env::var(name).expect(name);
    let addr = var("CHECK_ADDR").parse().unwrap();
    let fields = [
        ("email", "ann@example.com"),
        ("card", "4242 4242 4242 4242"),
        ("expiry", "12/40"),
        ("name", "Ann Example"),
        ("street", "1 Teapot Lane"),
        ("town", "Brewton"),
        ("postcode", "BR1 1TT"),
    ];
    let session = var("CHECK_SESSION");
    let placed = common::check_out(addr, &session, &fields).await;
    println!("placed {}", placed.unwrap());
}
// ANCHOR_END: order

// ANCHOR: discontinue
/// Takes the last of product `$CHECK_PRODUCT` (its id) off the shelf and
/// discontinues it, on the stock page of the node at `$CHECK_ADDR`, as
/// the admin whose session cookie is `$CHECK_SESSION`; prints what it
/// discontinued.
#[tokio::test]
#[ignore = "run by check.sh, against its cluster"]
async fn discontinue_a_product() {
    let var = |name| std::env::var(name).expect(name);
    let addr = var("CHECK_ADDR").parse().unwrap();
    let (session, product) = (var("CHECK_SESSION"), var("CHECK_PRODUCT"));
    let page = LiveClient::connect(addr, "/admin/stock", Some(&session));
    let mut page = page.await.unwrap();
    let wait = Duration::from_secs(5);
    let this = [("product", product.as_str()), ("by", "-1")];
    page.click("adjust", &this).await.unwrap();
    let none =
        page.wait_until(wait, |html| html.contains(">0 in the shop"));
    none.await.unwrap();
    page.click("discontinue", &this).await.unwrap();
    let done = page.wait_until(wait, |html| html.contains("Discontinued"));
    done.await.unwrap();
    println!("discontinued {product}");
}
// ANCHOR_END: discontinue
