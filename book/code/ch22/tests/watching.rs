//! Watching the shop run: the status page, for admins only, kept up to
//! date; and `/metrics`, for monitoring on the node's own machine.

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
    assert!(html.contains("agrees with the other nodes"));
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
    cluster.stop().await;
}
// ANCHOR_END: metrics
