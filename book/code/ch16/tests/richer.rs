//! Richer pages: the catalogue grows in place as the visitor asks for
//! more, the product card looks the same wherever it's shown, a quick look
//! opens in its place, orders appear on the admins' page as they come, and
//! the stock page shows what has just changed.

mod common;

use haplak::testing::{LiveClient, http};
use std::time::Duration;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// How many product cards a page shows.
fn cards(html: &str) -> usize {
    html.matches("class=\"price\"").count()
}

// ANCHOR: more
#[tokio::test(flavor = "multi_thread")]
async fn showing_more_grows_the_open_page() {
    let cluster =
        haplak::testing::cluster("ch16-more", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let mut page =
        LiveClient::connect(addr, "/products", None).await.unwrap();
    assert_eq!(cards(&page.html()), 4);

    page.patch("/products?shown=8").await.unwrap(); // the "Show more" link
    assert_eq!(cards(&page.html()), 8);
    assert!(!page.html().contains("Show more"), "all eight are shown");
    cluster.stop().await;
}
// ANCHOR_END: more

// ANCHOR: card
#[tokio::test(flavor = "multi_thread")]
async fn the_card_is_the_same_in_the_catalogue_and_in_search() {
    let cluster =
        haplak::testing::cluster("ch16-card", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let card = |html: &str| {
        let at = html.find("Linen tea towel").expect(html);
        html[at..].split(" in stock").next().unwrap().to_string()
    };
    let list = http(addr, "GET", "/products", None, &[])
        .await
        .unwrap()
        .body;
    let found = http(addr, "GET", "/search?q=linen", None, &[])
        .await
        .unwrap()
        .body;
    assert_eq!(card(&list), card(&found));
    assert!(
        card(&list).contains("£9.00") && card(&list).ends_with("20")
    );
    cluster.stop().await;
}
// ANCHOR_END: card

// ANCHOR: quick
#[tokio::test(flavor = "multi_thread")]
async fn a_quick_look_stays_open_while_the_page_around_it_changes() {
    let cluster =
        haplak::testing::cluster("ch16-quick", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let mut page =
        LiveClient::connect(addr, "/products", None).await.unwrap();
    let open = |html: &str| html.matches("class=\"quick open\"").count();
    let form = "action=\"/basket/add\"";
    assert_eq!(open(&page.html()), 0);
    assert!(!page.html().contains(form));

    page.click("toggle", &[]).await.unwrap(); // the first product's // <1>
    assert_eq!(open(&page.html()), 1, "it alone is open");
    assert!(page.html().contains(form), "with a way to buy it");

    page.patch("/products?shown=8").await.unwrap();
    assert_eq!(open(&page.html()), 1, "still open, in a longer list");

    page.click("toggle", &[]).await.unwrap();
    assert_eq!(open(&page.html()), 0);
    cluster.stop().await;
}
// ANCHOR_END: quick

// ANCHOR: recent
#[tokio::test(flavor = "multi_thread")]
async fn each_new_order_appears_at_the_top_of_the_admins_page() {
    let cluster =
        haplak::testing::cluster("ch16-recent", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let staff = common::admin(&cluster, 0, "staff").await;
    let page = LiveClient::connect(addr, "/admin/orders", Some(&staff));
    let mut page = page.await.unwrap();

    let mut ann = common::customer(&cluster, 0, "ann").await;
    for number in ["Order #1,", "Order #2,"] {
        let teapot = [("product", "1")];
        let added =
            common::post(addr, "/basket/add", Some(&ann), &teapot).await;
        if added.cookie("session").is_some() {
            ann = common::cookie(&added); // her first basket's
        }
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
        let wait = Duration::from_secs(5);
        let shown = page.wait_until(wait, |html| html.contains(number));
        assert!(shown.await.is_ok(), "{}", page.html());
    }
    let html = page.html();
    assert!(html.find("Order #2,") < html.find("Order #1,"), "{html}");

    // A page opened now reads them from the database, in the same order.
    let again = http(addr, "GET", "/admin/orders", Some(&staff), &[]);
    let html = again.await.unwrap().body;
    let (new, old) = (html.find("Order #2,"), html.find("Order #1,"));
    assert!(new.is_some() && new < old, "{html}");
    cluster.stop().await;
}
// ANCHOR_END: recent

// ANCHOR: animate
#[tokio::test(flavor = "multi_thread")]
async fn a_product_keeps_its_id_as_the_stock_page_changes() {
    let cluster =
        haplak::testing::cluster("ch16-animate", 1, app, shop::router).await;
    let staff = common::admin(&cluster, 0, "staff").await;
    let addr = cluster.addr(0);
    let page = LiveClient::connect(addr, "/admin/stock", Some(&staff));
    let mut page = page.await.unwrap();
    let ids = |html: &str| {
        let rows = html.split("<li id=\"").skip(1);
        let ids = rows.map(|row| row.split('"').next().unwrap());
        ids.map(str::to_string).collect::<Vec<_>>()
    };
    let before = ids(&page.html());
    assert_eq!(before.len(), 8);

    // The first, the fewest in stock, is given enough to go last.
    let first = before[0].rsplit('-').next().unwrap().to_string();
    let more = [("product", first.as_str()), ("by", "1000")];
    page.click("adjust", &more).await.unwrap();
    let last = |html: &str| ids(html).last() == Some(&before[0]);
    let moved = page.wait_until(Duration::from_secs(5), last).await;
    assert!(moved.is_ok(), "{}", page.html());
    cluster.stop().await;
}
// ANCHOR_END: animate
