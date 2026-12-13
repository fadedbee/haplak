//! Richer pages: the catalogue grows in place as the visitor asks for
//! more, and the product card looks the same wherever it's shown.

use haplak::testing::{LiveClient, http};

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
        html[at..].split("</li>").next().unwrap().to_string()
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
        card(&list).contains("£9.00")
            && card(&list).contains("20 in stock")
    );
    cluster.stop().await;
}
// ANCHOR_END: card
