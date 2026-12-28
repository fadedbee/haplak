//! Discontinuing a product: only once the shop has none left, on the shelf
//! or in a basket; then it leaves the catalogue, its page says it's no longer sold,
//! and no stock can be added until it's brought back.

mod common;

use haplak::db::Freshness;
use haplak::testing::{LiveClient, http};
use shop::pure::models::Product;
use std::time::Duration;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// The id of a book, as a page gives it: there's one in stock.
const BOOK: &str = "6";

/// Clicks a button on the stock page, for the book, and waits for `then`.
async fn click(page: &mut LiveClient, event: &str, by: &str, then: &str) {
    let fields = [("product", BOOK), ("by", by)];
    page.click(event, &fields).await.unwrap();
    let shown = page
        .wait_until(Duration::from_secs(5), |html| html.contains(then))
        .await;
    assert!(shown.is_ok(), "wanted '{then}' in {}", page.html());
}

// ANCHOR: discontinued
#[tokio::test(flavor = "multi_thread")]
async fn a_product_is_discontinued_only_when_none_is_left_anywhere() {
    let cluster =
        haplak::testing::cluster("ch13-discontinue", 1, app, shop::router)
            .await;
    let addr = cluster.addr(0);
    let staff = common::admin(&cluster, 0, "staff").await;
    let mut stock = LiveClient::connect(addr, "/admin/stock", Some(&staff))
        .await
        .unwrap();

    // One on the shelf: refused.
    let has_one = "The shop still has one";
    click(&mut stock, "discontinue", "", has_one).await;

    // The last one in a basket: the shop still has it, so it can't be
    // taken away, or the book discontinued.
    let book = [("product", BOOK)];
    let added = common::post(addr, "/basket/add", None, &book).await;
    let basket = common::cookie(&added);
    click(&mut stock, "adjust", "-1", "Baskets hold the rest").await; // <1>
    click(&mut stock, "discontinue", "", has_one).await;

    // Put back, and taken off the shelf by an admin: none left.
    let mut page = LiveClient::connect(addr, "/basket", Some(&basket))
        .await
        .unwrap();
    page.click("remove", &book).await.unwrap();
    click(&mut stock, "adjust", "-1", ">0 in the shop").await;
    click(&mut stock, "discontinue", "", "Discontinued").await; // <2>

    // Gone from the catalogue; its page says so, with no basket button.
    let list = http(addr, "GET", "/products", None, &[]).await.unwrap();
    assert!(!list.body.contains("Baking at Home"), "{}", list.body);
    let path = format!("/products/{BOOK}");
    let own = http(addr, "GET", &path, None, &[]).await.unwrap().body;
    assert!(own.contains("No longer sold"), "{own}"); // <3>
    assert!(!own.contains("Put one in the basket"), "{own}");

    // No stock until it's brought back.
    click(&mut stock, "adjust", "1", "bring it back before").await; // <4>
    click(&mut stock, "bring-back", "", ">0 in the shop").await;
    click(&mut stock, "adjust", "1", ">1 in the shop").await;
    let db = &cluster.nodes[0].context.db;
    let book = db
        .read(Freshness::Local, |tx| tx.get::<Product, _>(&6))
        .unwrap()
        .unwrap();
    assert!(!book.discontinued && book.stock == 1);
    cluster.stop().await;
}
// ANCHOR_END: discontinued
