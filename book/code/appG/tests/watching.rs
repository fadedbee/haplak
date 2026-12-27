//! Watching the shop run: the status page, for admins only, kept up to
//! date; the data pages, which show no one's personal data; and
//! `/metrics`, for monitoring on the node's own machine.

mod common;

use haplak::testing::{LiveClient, http};
use std::time::Duration;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

// ANCHOR: status
#[tokio::test(flavor = "multi_thread")]
async fn admins_see_the_cluster_as_a_node_sees_it() {
    let cluster =
        haplak::testing::cluster("ch22-status", 3, app, shop::router).await;
    let staff = common::admin(&cluster, 0, "staff").await;
    let path = haplak::status::PATH;
    let mut page = LiveClient::connect(cluster.addr(0), path, Some(&staff))
        .await
        .unwrap();
    let html = page.html();
    assert!(html.contains("The cluster, as node 0 sees it"), "{html}");
    assert!(html.contains("node1") && html.contains("node2"));
    assert!(html.contains("Serving: "), "{html}");
    assert!(html.contains("agrees with the other nodes"));
    assert!(html.contains("nodes functioning (a quorum is 2)"));
    assert!(html.contains("127.0.0.1:"), "each node's address");
    // The page looks again every second: a new change appears in it.
    let applied = |html: &str| {
        let at = html.find("Applied ").unwrap() + "Applied ".len();
        html[at..].split(' ').next().unwrap().replace(',', "")
    };
    let before = applied(&html);
    common::customer(&cluster, 2, "ann").await;
    page.wait_until(Duration::from_secs(5), |html| applied(html) != before)
        .await
        .unwrap();

    // A customer may not see it; nor may anyone not logged in.
    let bob = common::customer(&cluster, 0, "bob").await;
    let refused = http(cluster.addr(0), "GET", path, Some(&bob), &[]);
    assert_eq!(refused.await.unwrap().status, 403);
    let anyone = http(cluster.addr(0), "GET", path, None, &[]).await;
    assert_eq!(anyone.unwrap().location(), Some("/login"));
    cluster.stop().await;
}
// ANCHOR_END: status

// ANCHOR: data
#[tokio::test(flavor = "multi_thread")]
async fn admins_see_the_data_but_not_what_is_hidden() {
    let cluster =
        haplak::testing::cluster("ch22-data", 1, app, shop::router).await;
    let staff = common::admin(&cluster, 0, "staff").await;
    let look = async |path: &str| {
        let page = http(cluster.addr(0), "GET", path, Some(&staff), &[]);
        page.await.unwrap().body
    };
    let tables = look("/admin/data").await;
    assert!(tables.contains("/admin/data/Product"), "{tables}");
    let dear = "/admin/data/Product?by=on_sale&range=2400..";
    let products = look(dear).await;
    assert!(products.contains("brown-betty-4"), "{products}");
    assert!(!products.contains("tea-towel"), "{products}");
    let stock = look("/admin/data/Stock").await;
    assert!(stock.contains("available"), "{stock}");
    let users = look("/admin/data/User").await;
    assert!(users.contains("staff") && users.contains("(secret)"));
    assert!(users.contains("(hidden)"), "an email address: {users}");
    assert!(!users.contains("argon2id"), "{users}");
    cluster.stop().await;
}
// ANCHOR_END: data

// ANCHOR: metrics
#[tokio::test(flavor = "multi_thread")]
async fn metrics_for_the_nodes_own_machine() {
    let cluster =
        haplak::testing::cluster("ch22-metrics", 3, app, shop::router)
            .await;
    http(cluster.addr(0), "GET", "/", None, &[]).await.unwrap();
    let reply = http(cluster.addr(0), "GET", "/metrics", None, &[]);
    let metrics = reply.await.unwrap().body;
    assert!(metrics.contains("\nhaplak_up 1\n"), "{metrics}");
    assert!(metrics.contains("\nhaplak_nodes_functioning 3\n"));
    assert!(metrics.contains("haplak_node_functioning{node=\"2\"} 1"));
    assert!(metrics.contains("haplak_http_responses_total{class=\"2xx\"}"));
    assert!(metrics.contains("\nhaplak_live_pages 0\n"));
    cluster.stop().await;
}
// ANCHOR_END: metrics
