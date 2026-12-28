//! A rolling upgrade: three nodes running version 1 of `Product`, with
//! products in it, upgraded one at a time to code with version 2, which
//! migrates every product and builds the new indexes.

use haplak::db::{Error, Freshness, Models};
use shop::pure::models::old::ProductV1;
use shop::pure::models::{Product, ProductIndex};
use std::time::Duration;

/// The shop as it was: version 1 of `Product`, and no pages.
fn old_app() -> haplak::App {
    haplak::App::new(Models::new().define::<ProductV1>().unwrap())
}

fn old_router(_: &haplak::Context) -> Result<haplak::axum::Router, String> {
    Ok(haplak::axum::Router::new())
}

fn new_app() -> haplak::App {
    shop::app().expect("the shop's models")
}

fn v1(id: u64, code: &str, stock: u32) -> ProductV1 {
    let (code, name) = (code.to_string(), code.to_uppercase());
    let description = String::new();
    ProductV1 {
        id,
        code,
        name,
        price_pence: 100,
        stock,
        description,
        picture: None,
        discontinued: false,
    }
}

/// Reads the products by stock on node `i`, once its new index is built:
/// waits up to ten seconds.
async fn by_stock(
    cluster: &haplak::testing::Cluster,
    i: usize,
) -> Vec<Product> {
    let db = &cluster.nodes[i].context.db;
    for _ in 0..100 {
        let read = db.read(Freshness::Latest, |tx| {
            tx.range_by(ProductIndex::stock, ..)
        });
        if let Ok(products) = read {
            return products;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("node {i}'s stock index wasn't built");
}

// ANCHOR: rolling
#[tokio::test(flavor = "multi_thread")]
async fn a_rolling_upgrade_migrates_once_every_node_can() {
    let mut cluster =
        haplak::testing::cluster("ch14-upgrade", 3, old_app, old_router)
            .await;
    cluster.nodes[0]
        .context
        .db
        .write(|tx| {
            for (code, stock) in [("kettle", 5), ("mug", 1), ("pot", 3)] {
                tx.insert_serial(|id| v1(id, code, stock))?;
            }
            Ok(())
        })
        .unwrap();

    // Node 0 runs version 2. Nodes 1 and 2 don't yet, so it waits.
    cluster.restart(0, new_app, shop::router).await; // <1>
    tokio::time::sleep(Duration::from_secs(2)).await;
    let n0 = &cluster.nodes[0].context.db;
    let building = n0
        .read(Freshness::Latest, |tx| tx.range_by(ProductIndex::stock, ..));
    assert!(matches!(building, Err(Error::IndexBuilding { .. }))); // <2>

    // So a node on version 1 can still write.
    let n1 = &cluster.nodes[1].context.db;
    n1.write(|tx| {
        let mut mug: ProductV1 = tx.get(&2)?.unwrap();
        mug.stock += 1;
        tx.update(mug)
    })
    .unwrap(); // <3>

    // The rest, one at a time: then it migrates.
    cluster.restart(1, new_app, shop::router).await;
    cluster.restart(2, new_app, shop::router).await;
    let products = by_stock(&cluster, 2).await; // <4>
    let order: Vec<(&str, u32)> = products
        .iter()
        .map(|p| (p.code.as_str(), p.stock))
        .collect();
    assert_eq!(order, [("mug", 2), ("pot", 3), ("kettle", 5)]);
    assert!(products.iter().all(|p| p.added_at.is_none()));
    cluster.stop().await;
}
// ANCHOR_END: rolling
