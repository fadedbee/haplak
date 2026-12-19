//! The stock page's sold count: how many of each product the orders hold,
//! found through the orders' index of their lines' products, and kept up to
//! date as orders are placed.

mod common;

use haplak::testing::LiveClient;
use std::time::Duration;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

// ANCHOR: sold
#[tokio::test(flavor = "multi_thread")]
async fn the_stock_page_counts_what_has_been_sold() {
    let cluster =
        haplak::testing::cluster("ch19-sold", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let staff = common::admin(&cluster, 0, "staff").await;
    let mut stock = LiveClient::connect(addr, "/admin/stock", Some(&staff))
        .await
        .unwrap();
    assert!(!stock.html().contains("2 sold"), "{}", stock.html());

    // Ann buys two teapots, in one order.
    let ann = common::customer(&cluster, 0, "ann").await;
    let teapot = [("product", "1")];
    let added =
        common::post(addr, "/basket/add", Some(&ann), &teapot).await;
    let ann = common::cookie(&added);
    common::post(addr, "/basket/add", Some(&ann), &teapot).await;
    let form = [
        ("email", "ann@example.com"),
        ("card", "4242 4242 4242 4242"),
        ("expiry", "12/40"),
        ("name", "Ann Example"),
        ("street", "1 Teapot Lane"),
        ("town", "Brewton"),
        ("postcode", "BR1 1TT"),
    ];
    common::check_out(addr, &ann, &form).await.unwrap();

    // The stock page, watching the orders, shows them sold.
    let wait = Duration::from_secs(5);
    let sold = stock.wait_until(wait, |html| html.contains("2 sold"));
    assert!(sold.await.is_ok(), "{}", stock.html());
    cluster.stop().await;
}
// ANCHOR_END: sold
