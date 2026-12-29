//! Deadlines in an app: given to the [`App`] or in its router, run on whichever node, and
//! refused as the app starts if one has no handler. And the helpers a test has for time, and
//! for a cluster of its own.

use haplak::db::{ClusterTime, Database, Error, Freshness, Models, Tx};
use haplak::testing::{agreed_time, cluster, cluster_with, run_deadlines};
use haplak::{App, Context, axum};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[haplak::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Basket {
    #[primary_key]
    id: u64,
    #[deadline]
    empty_at: ClusterTime,
}

#[haplak::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Task {
    #[primary_key]
    name: String,
    #[deadline]
    next_at: Option<ClusterTime>,
    said: String,
}

const DAY: Duration = Duration::from_secs(86_400);

fn empty_basket(tx: &mut Tx, basket: Basket, _now: ClusterTime) -> Result<(), Error> {
    tx.delete::<Basket, _>(&basket.id).map(|_| ())
}

fn app() -> App {
    App::new(Models::new().define::<Basket>().unwrap().define::<Task>().unwrap()).on_deadline(BasketIndex::empty_at, empty_basket)
}

/// A handler that needs something of the running app's is given in the router.
fn router(ctx: &Context) -> Result<axum::Router, String> {
    let words = format!("from node {}", ctx.node);
    ctx.db.on_deadline(TaskIndex::next_at, move |tx, task, now| tx.update(Task { next_at: Some(now + DAY), said: words.clone(), ..task }).map(|_| ())).map_err(|e| e.to_string())?;
    Ok(axum::Router::new())
}

fn baskets(db: &Database) -> Vec<u64> {
    db.read(Freshness::Latest, |tx| tx.all::<Basket>()).unwrap().iter().map(|b| b.id).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn deadlines_run_on_some_node_and_a_test_need_not_wait() {
    let cluster = cluster("deadlines", 3, app, router).await;
    let db = cluster.nodes[0].context.db.clone();
    tokio::task::spawn_blocking(move || {
        let now = db.now();
        db.write(|tx| {
            tx.insert(Basket { id: 1, empty_at: now })?;
            tx.insert(Basket { id: 2, empty_at: now + DAY })?;
            tx.insert(Task { name: "report".into(), next_at: Some(now + DAY), said: String::new() })
        })
        .unwrap();
        let start = std::time::Instant::now();
        while baskets(&db) != [2] {
            assert!(start.elapsed() < Duration::from_secs(20), "the first basket is emptied");
            std::thread::sleep(Duration::from_millis(20));
        }
        // A day later, without waiting for one.
        assert_eq!(run_deadlines(&db, now + DAY - Duration::from_secs(1)).unwrap(), 0);
        assert_eq!(run_deadlines(&db, now + DAY).unwrap(), 2);
        assert!(baskets(&db).is_empty());
        let task = db.read(Freshness::Latest, |tx| tx.get::<Task, str>("report")).unwrap().unwrap();
        assert_eq!((task.next_at, task.said.as_str()), (Some(now + DAY + DAY), "from node 0"));
        assert_eq!(agreed_time(5).time(), Some(ClusterTime::from_unix_ms(5)));
    })
    .await
    .unwrap();
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_with_a_deadline_and_no_handler_does_not_start() {
    let dir = std::env::temp_dir().join(format!("haplak-deadline-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("secret"), haplak::testing::SECRET).unwrap();
    let config: haplak::Config = serde_json::from_value(serde_json::json!({
        "node": {"id": 0, "quiet": true, "secret": haplak_consensus::TEST_SECRET, "data_dir": dir.join("n0"), "peers": [{"id": 0, "addr": format!("127.0.0.1:{}", haplak::testing::free_port())}]},
        "db": {"path": dir.join("n0.redb")},
        "http": "127.0.0.1:0",
        "secret_file": dir.join("secret"),
    }))
    .unwrap();
    let e = app().start(config, |_| Ok(axum::Router::new())).await.err().expect("it has no handler for Task.next_at").to_string();
    assert!(e.contains("Task.next_at") && e.contains(".on_deadline(TaskIndex::next_at"), "{e}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Test clusters share a secret, and two starting at once may be given the same port: only
/// their names keep one's nodes from taking the other's messages for their own.
#[tokio::test(flavor = "multi_thread")]
async fn each_test_cluster_has_a_name_of_its_own() {
    let names = std::sync::Mutex::new(Vec::new());
    for _ in 0..2 {
        let note = |config: &mut haplak::Config| names.lock().unwrap().push(config.node.cluster.clone());
        cluster_with("named", 3, app, router, note).await.stop().await;
    }
    let mut names = names.into_inner().unwrap();
    names.dedup();
    assert!(names.len() >= 2 && names.iter().all(|n| n.starts_with("haplak-named-")), "one for each cluster: {names:?}");
}
