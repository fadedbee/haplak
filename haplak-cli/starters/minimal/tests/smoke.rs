//! The app on one node, in this process: every page answers, and so does
//! the stylesheet.

use haplak::testing::http;

fn app() -> haplak::App {
    haplak_starter_minimal::app().expect("the app's models")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_home_page_and_its_stylesheet_answer() {
    let cluster = haplak::testing::cluster(
        "smoke",
        1,
        app,
        haplak_starter_minimal::router,
    )
    .await;
    let addr = cluster.addr(0);

    let home = http(addr, "GET", "/", None, &[]).await.unwrap();
    assert_eq!(home.status, 200);
    assert!(
        home.body.contains("It works")
            && home.body.contains("Served by node 0"),
        "{}",
        home.body
    );
    let css = home
        .body
        .split("rel=\"stylesheet\" href=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    assert_eq!(
        http(addr, "GET", &css, None, &[]).await.unwrap().status,
        200,
        "the stylesheet at {css}"
    );

    cluster.stop().await;
}
