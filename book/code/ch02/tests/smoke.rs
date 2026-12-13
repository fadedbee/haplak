//! The shop on one node, in this process: every page answers, and so do the
//! stylesheet and the logo; and the brewing guide answers a click.

use haplak::testing::{LiveClient, http};

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

#[tokio::test(flavor = "multi_thread")]
async fn every_page_and_asset_answers() {
    let cluster =
        haplak::testing::cluster("ch02", 1, app, shop::router).await;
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

// ANCHOR: live
#[tokio::test(flavor = "multi_thread")]
async fn the_brewing_guide_answers_a_click() {
    let cluster =
        haplak::testing::cluster("ch02-live", 1, app, shop::router).await;
    let mut page = LiveClient::connect(cluster.addr(0), "/", None)
        .await
        .unwrap();
    assert!(!page.html().contains("brew it at"));

    page.click("choose", &[("tea", "green")]).await.unwrap();
    assert!(
        page.html()
            .contains("Green tea: brew it at 80 °C for 2 minutes."),
        "{}",
        page.html()
    );

    page.navigate("/about").await.unwrap();
    assert!(
        page.html().contains("About Kettle &amp; Crumb"),
        "{}",
        page.html()
    );
    cluster.stop().await;
}
// ANCHOR_END: live
