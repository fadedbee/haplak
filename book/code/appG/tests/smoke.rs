//! The shop on one node, in this process: every page answers, and so do the
//! stylesheet and the logo; the catalogue is seeded once, and listed
//! cheapest first; and the brewing guide answers a click.

use haplak::testing::{LiveClient, http};

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

#[tokio::test(flavor = "multi_thread")]
async fn every_page_and_asset_answers() {
    let cluster =
        haplak::testing::cluster("ch03", 1, app, shop::router).await;
    let addr = cluster.addr(0);

    let home = http(addr, "GET", "/", None, &[]).await.unwrap();
    assert_eq!(home.status, 200);
    assert!(
        home.body.contains("Welcome to Kettle &amp; Crumb"),
        "{}",
        home.body
    );
    for asset in ["rel=\"stylesheet\" href=\"", "<img src=\""] {
        let path = home
            .body
            .split(asset)
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        assert_eq!(
            http(addr, "GET", path, None, &[]).await.unwrap().status,
            200,
            "{path}"
        );
    }
    let about = http(addr, "GET", "/about", None, &[]).await.unwrap();
    assert!(
        about.body.contains("About Kettle &amp; Crumb"),
        "{}",
        about.body
    );

    cluster.stop().await;
}

// ANCHOR: catalogue
#[tokio::test(flavor = "multi_thread")]
async fn the_catalogue_is_seeded_once_and_listed_cheapest_first() {
    let cluster =
        haplak::testing::cluster("ch03-catalogue", 1, app, shop::router)
            .await;
    let addr = cluster.addr(0);

    let list = http(addr, "GET", "/products", None, &[])
        .await
        .unwrap()
        .body;
    let at = |name: &str| {
        list.find(name).unwrap_or_else(|| panic!("{name}: {list}"))
    };
    assert!(at("Linen tea towel") < at("Baking at Home"));
    assert!(!list.contains("Cast-iron kettle")); // on a later page

    let teapot = http(addr, "GET", "/products/1", None, &[]).await.unwrap();
    assert!(
        teapot.body.contains("£24.00")
            && teapot.body.contains("6 in stock"),
        "{}",
        teapot.body
    );
    for missing in ["/products/99", "/products/coffee-maker"] {
        let missing = http(addr, "GET", missing, None, &[]).await.unwrap();
        assert_eq!(missing.status, 404);
    }

    // The node seeded the catalogue as it started; seeding again writes
    // nothing.
    assert_eq!(shop::seed(&cluster.nodes[0].context.db).unwrap(), 0);
    cluster.stop().await;
}
// ANCHOR_END: catalogue

#[tokio::test(flavor = "multi_thread")]
async fn the_brewing_guide_answers_a_click() {
    let cluster =
        haplak::testing::cluster("ch03-live", 1, app, shop::router).await;
    let mut page = LiveClient::connect(cluster.addr(0), "/", None)
        .await
        .unwrap();
    page.click("choose", &[("tea", "green")]).await.unwrap();
    assert!(
        page.html()
            .contains("Green tea: brew it at 80 °C for 2 minutes."),
        "{}",
        page.html()
    );
    cluster.stop().await;
}
