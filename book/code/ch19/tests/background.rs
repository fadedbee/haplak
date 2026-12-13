//! Background work: an idle basket emptied by its node, or after a grace by
//! any node, and its products put back; and the daily low-stock report
//! sent once a day, by one node of three.

mod common;

use haplak::auth::{User, UserIndex};
use haplak::db::{Database, Freshness};
use haplak::testing::Cluster;
use shop::background::{low_stock_report, sweep_idle};
use shop::core::daily::at;
use shop::core::idle::{GRACE_MS, IDLE_MS, owner};
use shop::models::Product;
use shop::settings::Settings;
use std::time::Duration;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// Node `i`'s database, brought up to date (sweeps read their own node's
/// copy, which a test mustn't race).
fn fresh(cluster: &Cluster, i: u16) -> &Database {
    let db = &cluster.nodes[i as usize].context.db;
    db.catch_up(Freshness::Latest).unwrap();
    db
}

// ANCHOR: idle
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_basket_is_emptied_once_by_its_node_or_after_a_grace() {
    let cluster =
        haplak::testing::cluster("ch10-idle", 3, app, shop::router).await;
    let t = 1_800_000_000_000; // when the basket last changed
    let db0 = &cluster.nodes[0].context.db;
    let teapot = "brown-betty-4".to_string();
    shop::baskets::add(db0, "b1".into(), teapot, t)
        .await
        .unwrap();
    let mine = owner("b1", 3);
    let other = (mine + 1) % 3;

    let swept = |i, now| sweep_idle(fresh(&cluster, i), i, 3, now).unwrap();
    assert_eq!(swept(mine, t + IDLE_MS - 1), 0); // not idle yet
    assert_eq!(swept(other, t + IDLE_MS), 0); // its own node's turn
    assert_eq!(swept(other, t + IDLE_MS + GRACE_MS), 1); // anyone's
    assert_eq!(swept(mine, t + IDLE_MS + GRACE_MS), 0); // gone already

    let stock = fresh(&cluster, 2).read(Freshness::Local, |tx| {
        Ok(tx.get::<Product, _>("brown-betty-4")?.unwrap().stock)
    });
    assert_eq!(stock.unwrap(), 6); // back on the shelf
    cluster.stop().await;
}
// ANCHOR_END: idle

// ANCHOR: daily
#[tokio::test(flavor = "multi_thread")]
async fn the_low_stock_report_is_sent_once_a_day_by_one_node() {
    let cluster =
        haplak::testing::cluster("ch10-daily", 3, app, shop::router).await;
    common::admin(&cluster, 0, "staff").await;
    cluster.nodes[0]
        .context
        .db
        .write(|tx| {
            let found = tx.get_by(UserIndex::username, "staff")?;
            let mut staff: User = found.unwrap();
            staff.email = Some("staff@example.com".into());
            tx.update(staff)
        })
        .unwrap();

    let report = |i: u16, now| {
        let c = &cluster.nodes[i as usize].context;
        let settings = Settings::default();
        let db = fresh(&cluster, i);
        low_stock_report(db, &c.auth, &c.i18n, &settings, now).unwrap()
    };
    // All three nodes at once, each sure no node has sent it today.
    let morning = at(20_000, 7, 30);
    let sent: Vec<bool> = std::thread::scope(|s| {
        let tries: Vec<_> = (0..3)
            .map(|i| s.spawn(move || report(i, morning)))
            .collect();
        tries.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(sent.iter().filter(|s| **s).count(), 1, "{sent:?}");
    assert!(!report(0, at(20_000, 18, 0))); // later that day: done
    assert!(report(2, at(20_001, 7, 0))); // the next day

    let mut mail = Vec::new();
    for _ in 0..100 {
        mail = cluster.mail.sent();
        if mail.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(mail.len(), 2, "{mail:?}");
    assert_eq!(mail[0].to, "staff@example.com");
    assert!(
        mail[0].text.contains("Baking at Home: one left"),
        "{}",
        mail[0].text
    );
    cluster.stop().await;
}
// ANCHOR_END: daily
