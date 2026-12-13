//! The shop on three nodes, in this process: a change made on one node
//! reaches pages open on another, and the shop carries on with a node
//! down, but stops changing without a majority.

mod common;

use haplak::db::Freshness;
use haplak::testing::LiveClient;
use shop::models::Product;
use std::time::{Duration, Instant};

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// The teapot's stock, as a page shows it.
const FOUR_CUPS: &str = "/products/brown-betty-4";

// ANCHOR: watch
#[tokio::test(flavor = "multi_thread")]
async fn a_change_on_one_node_reaches_a_page_on_another() {
    let cluster =
        haplak::testing::cluster("ch04-watch", 3, app, shop::router).await;
    let mut on_n2 = LiveClient::connect(cluster.addr(2), FOUR_CUPS, None)
        .await
        .unwrap();
    assert!(on_n2.html().contains("6 in stock"), "{}", on_n2.html());

    let staff = common::admin(&cluster, 0, "staff").await;
    let stock =
        LiveClient::connect(cluster.addr(0), "/admin/stock", Some(&staff));
    let mut on_n0 = stock.await.unwrap();
    let less = [("code", "brown-betty-4"), ("by", "-1")];
    on_n0.click("adjust", &less).await.unwrap();

    // Node 2's page is told, without asking.
    on_n2
        .wait_until(Duration::from_secs(5), |html| {
            html.contains("5 in stock")
        })
        .await
        .unwrap();
    cluster.stop().await;
}
// ANCHOR_END: watch

// ANCHOR: fresh
/// Writes on node 0, then reads the same row on node 2 at once: 50 times
/// for each freshness, counting the reads that missed the write, and
/// timing them.
#[tokio::test(flavor = "multi_thread")]
async fn how_fresh_each_kind_of_read_is() {
    let cluster =
        haplak::testing::cluster("ch04-fresh", 3, app, shop::router).await;
    let (n0, n2) =
        (&cluster.nodes[0].context.db, &cluster.nodes[2].context.db);
    for kind in ["Local", "AtLeast", "Latest"] {
        let (mut stale, mut reading) = (0, Duration::ZERO);
        for _ in 0..50 {
            let committed = n0
                .write(|tx| {
                    let mut kettle: Product =
                        tx.get("cast-iron-kettle")?.unwrap();
                    kettle.stock += 1;
                    let stock = kettle.stock;
                    tx.update(kettle)?;
                    Ok(stock)
                })
                .unwrap(); // <1>
            let freshness = match kind {
                "Local" => Freshness::Local,
                "AtLeast" => Freshness::AtLeast(committed.slot), // <2>
                _ => Freshness::Latest,
            };
            let started = Instant::now();
            let seen = n2
                .read(freshness, |tx| {
                    let kettle =
                        tx.get::<Product, _>("cast-iron-kettle")?;
                    Ok(kettle.unwrap().stock)
                })
                .unwrap();
            reading += started.elapsed();
            if seen != committed.value {
                stale += 1;
            }
        }
        let each = reading / 50;
        println!("{kind:>12}: {stale:>2} of 50 stale, {each:.1?} a read");
        if kind != "Local" {
            assert_eq!(stale, 0, "{kind}"); // <3>
        }
    }
    cluster.stop().await;
}
// ANCHOR_END: fresh

// ANCHOR: majority
#[tokio::test(flavor = "multi_thread")]
async fn one_node_down_is_fine_but_two_stop_changes() {
    let mut cluster =
        haplak::testing::cluster("ch04-down", 3, app, shop::router).await;
    let staff = common::admin(&cluster, 0, "staff").await;
    let stock =
        LiveClient::connect(cluster.addr(0), "/admin/stock", Some(&staff));
    let mut page = stock.await.unwrap();
    let more = [("code", "brown-betty-4"), ("by", "1")];
    let seven = |html: &str| html.contains("7 in stock");
    let soon = Duration::from_secs(5);

    cluster.nodes.remove(2).stop().await.unwrap(); // one of three
    page.click("adjust", &more).await.unwrap();
    page.wait_until(soon, seven).await.unwrap();

    cluster.nodes.remove(1).stop().await.unwrap(); // two of three
    page.click("adjust", &more).await.unwrap();
    let html = page.html();
    assert!(html.contains("enough of its") && seven(&html), "{html}");
    cluster.stop().await;
}
// ANCHOR_END: majority
