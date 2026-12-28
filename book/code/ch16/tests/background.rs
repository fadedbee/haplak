//! Background work: a basket left alone emptied, and what it held freed;
//! and the daily low-stock report, sent once by three nodes.

mod common;

use haplak::auth::{User, UserIndex};
use haplak::db::{Database, Freshness};
use haplak::testing::run_deadlines;
use shop::baskets::IDLE;
use shop::pure::daily::next_morning;
use shop::pure::models::{Basket, Stock};
use std::time::Duration;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

// ANCHOR: idle
#[tokio::test(flavor = "multi_thread")]
async fn a_basket_left_alone_is_emptied() {
    let cluster =
        haplak::testing::cluster("ch16-idle", 3, app, shop::router).await;
    let (n0, n1) = (&cluster.nodes[0], &cluster.nodes[1]);
    let (db0, db1) = (&n0.context.db, &n1.context.db);
    let teapot = 1; // the teapot's id
    let before = db0.now();
    shop::baskets::add(db0, "b1".into(), teapot).await.unwrap();
    let after = db0.now();

    let held = |db: &Database| {
        let read = db.read(Freshness::Latest, |tx| {
            let teapot = tx.get::<Stock, _>(&teapot)?.unwrap();
            Ok((tx.all::<Basket>()?.len(), teapot.available))
        });
        read.unwrap()
    };
    run_deadlines(db1, before + IDLE / 2).unwrap(); // <1>
    assert_eq!(held(db1), (1, 5));
    run_deadlines(db1, after + IDLE).unwrap();
    assert_eq!(held(db1), (0, 6)); // free to buy again
    cluster.stop().await;
}
// ANCHOR_END: idle

// ANCHOR: daily
#[tokio::test(flavor = "multi_thread")]
async fn the_low_stock_report_is_sent_once_a_day() {
    let cluster =
        haplak::testing::cluster("ch16-daily", 3, app, shop::router).await;
    common::admin(&cluster, 0, "staff").await;
    let db = &cluster.nodes[0].context.db;
    db.write(|tx| {
        let found = tx.get_by(UserIndex::username, "staff")?;
        let mut staff: User = found.unwrap();
        staff.email = Some("staff@example.com".into());
        tx.update(staff)
    })
    .unwrap();

    // All three nodes at once, then again later that morning.
    let morning = next_morning(db.now());
    let all_three = |now| {
        std::thread::scope(|s| {
            for node in &cluster.nodes {
                s.spawn(move || run_deadlines(&node.context.db, now));
            }
        });
    };
    all_three(morning); // <1>
    all_three(morning + Duration::from_secs(60 * 60));
    all_three(next_morning(morning)); // the next day

    let mut mail = Vec::new();
    for _ in 0..100 {
        mail = cluster.mail.sent();
        if mail.len() >= 2 {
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
