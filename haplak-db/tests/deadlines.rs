//! Deadlines: `#[deadline]` fields, and the handlers that run once they have passed, on one
//! node, whichever is there.

mod common;

use common::{single_node, stop_node, temp_dir, three, wait_until};
use haplak_db::{ClusterTime, Database, DbConfig, Error, Freshness, Models, Tx};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Basket {
    #[primary_key]
    id: u64,
    #[deadline]
    empty_at: ClusterTime,
}

#[haplak_db::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Task {
    #[primary_key]
    name: String,
    #[deadline]
    next_at: Option<ClusterTime>,
    runs: u32,
}

/// What was done, so that a test can see it was done once.
#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Done {
    #[primary_key(serial)]
    id: u64,
    basket: u64,
    #[not_a_time]
    late_ms: u64,
}

fn models() -> Models {
    Models::new().define::<Basket>().unwrap().define::<Task>().unwrap().define::<Done>().unwrap()
}

fn empty(tx: &mut Tx, b: Basket, now: ClusterTime) -> Result<(), Error> {
    assert!(now >= b.empty_at, "never before the deadline");
    tx.delete::<Basket, _>(&b.id)?;
    tx.insert_serial(|id| Done { id, basket: b.id, late_ms: now.since(b.empty_at).as_millis() as u64 })?;
    Ok(())
}

fn one(name: &str) -> (std::path::PathBuf, Arc<Database>) {
    let dir = temp_dir(name);
    let db = Database::open(single_node(&dir, common::free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    (dir, Arc::new(db))
}

fn done(db: &Database) -> Vec<Done> {
    db.read(Freshness::Local, |tx| tx.all::<Done>()).unwrap()
}

#[test]
fn a_deadline_runs_once_on_one_node_while_the_cluster_is_idle() {
    let (dir, _, dbs) = three("deadline-cluster", models());
    let ran: Vec<Arc<AtomicUsize>> = (0..3).map(|_| Arc::default()).collect();
    for (db, ran) in dbs.iter().zip(&ran) {
        assert_eq!(db.unhandled_deadlines(), ["Basket.empty_at", "Task.next_at"]);
        let ran = ran.clone();
        db.on_deadline(BasketIndex::empty_at, move |tx, b, now| { ran.fetch_add(1, Ordering::SeqCst); empty(tx, b, now) }).unwrap();
        assert_eq!(db.unhandled_deadlines(), ["Task.next_at"]);
    }
    let at = dbs[0].now() + Duration::from_secs(1);
    dbs[0]
        .write(|tx| {
            (0..30).try_for_each(|id| tx.insert(Basket { id, empty_at: at }))?;
            tx.insert(Basket { id: 99, empty_at: at + Duration::from_secs(3600) })
        })
        .unwrap();
    // Nothing more is written, so only the cluster's clocks move agreed time.
    wait_until(20, "every deadline to run", || done(&dbs[0]).len() == 30);
    std::thread::sleep(Duration::from_millis(1_500));
    for db in &dbs {
        db.catch_up(Freshness::Latest).unwrap();
        let mut baskets: Vec<u64> = done(db).iter().map(|d| d.basket).collect();
        baskets.sort();
        assert_eq!(baskets, (0..30).collect::<Vec<_>>(), "each once, and not the one due in an hour");
        assert_eq!(db.read(Freshness::Local, |tx| tx.count::<Basket>()).unwrap(), 1);
        assert!(db.failing_deadlines().is_empty());
    }
    let ran: Vec<usize> = ran.iter().map(|r| r.load(Ordering::SeqCst)).collect();
    assert!(ran.iter().all(|n| *n > 0), "shared out among the nodes: {ran:?}");
    dbs.iter().for_each(|db| stop_node(db));
    let _ = std::fs::remove_dir_all(dir);
}

/// A node that has died some time ago is passed over, one that dies in the middle leaves its
/// rows to the others, and without a majority deadlines wait.
#[test]
fn other_nodes_take_over_from_dead_ones() {
    let (dir, peers, dbs) = three("deadline-dead", models());
    // Node 0 is slow: each of its handlers sleeps, long enough for the test to stop it before
    // it commits anything.
    let slow = Arc::new(AtomicUsize::new(0));
    let s = slow.clone();
    dbs[0]
        .on_deadline(BasketIndex::empty_at, move |tx, b, now| {
            s.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(3_000));
            empty(tx, b, now)
        })
        .unwrap();
    for db in &dbs[1..] {
        db.on_deadline(BasketIndex::empty_at, empty).unwrap();
    }
    let at = dbs[1].now();
    dbs[1].write(|tx| (0..20).try_for_each(|id| tx.insert(Basket { id, empty_at: at }))).unwrap();
    wait_until(20, "node 0 to begin one", || slow.load(Ordering::SeqCst) > 0);
    dbs[0].node().stop().unwrap();
    let start = Instant::now();
    wait_until(30, "the others to run node 0's", || done(&dbs[1]).len() == 20);
    assert!(start.elapsed() < Duration::from_secs(15), "one turn, or as long as it takes to see that it has gone: {:?}", start.elapsed());

    // Node 0 is known to be gone: its rows don't wait for a turn.
    wait_until(20, "node 0's silence to be noticed", || dbs[1..].iter().all(|db| !db.node().status().snapshot().nodes[0].functioning));
    let at = dbs[1].now();
    dbs[1].write(|tx| (100..120).try_for_each(|id| tx.insert(Basket { id, empty_at: at }))).unwrap();
    wait_until(4, "every row, without waiting for node 0", || done(&dbs[1]).len() == 40);

    // No majority: nothing can commit. Once there is one again, each runs, late, and once.
    let at = dbs[1].now() + Duration::from_secs(1);
    dbs[1].write(|tx| tx.insert(Basket { id: 200, empty_at: at })).unwrap();
    stop_node(&dbs[2]);
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(done(&dbs[1]).len(), 40);
    assert!(dbs[1].failing_deadlines().is_empty(), "waiting isn't failing: {:?}", dbs[1].failing_deadlines());
    let _ = dbs[0].stop();
    let mut dbs = dbs;
    drop(dbs.remove(0));
    let mut back = None;
    wait_until(20, "node 0's file", || {
        back = std::panic::catch_unwind(|| common::start_node(&dir, 0, &peers, &models())).ok();
        back.is_some()
    });
    wait_until(30, "the deadline, with a majority back", || done(&dbs[0]).len() == 41);
    assert_eq!(done(&dbs[0]).last().unwrap().basket, 200);
    assert!(done(&dbs[0]).last().unwrap().late_ms > 1_000);
    stop_node(&back.unwrap());
    stop_node(&dbs[0]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_moved_deadline_moves_and_a_deleted_row_has_none() {
    let (dir, db) = one("deadline-moved");
    db.on_deadline(BasketIndex::empty_at, empty).unwrap();
    let at = db.now() + Duration::from_millis(1_500);
    db.write(|tx| (0..3).try_for_each(|id| tx.insert(Basket { id, empty_at: at }))).unwrap();
    // Just as they fall due, one is moved and one deleted, over and over with the runner.
    while db.now() < at - Duration::from_millis(50) {
        std::thread::sleep(Duration::from_millis(5));
    }
    db.write(|tx| tx.upsert(Basket { id: 0, empty_at: at + Duration::from_secs(3600) })).unwrap();
    db.write(|tx| tx.delete::<Basket, _>(&1).map(|_| ())).unwrap();
    wait_until(20, "the third", || done(&db).len() == 1);
    std::thread::sleep(Duration::from_millis(1_500));
    assert_eq!(done(&db).iter().map(|d| d.basket).collect::<Vec<_>>(), [2]);
    assert_eq!(db.read(Freshness::Local, |tx| tx.all::<Basket>()).unwrap().iter().map(|b| b.id).collect::<Vec<_>>(), [0]);
    stop_node(&db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_failing_handler_is_tried_again_and_holds_up_nobody() {
    let (dir, db) = one("deadline-failing");
    let tries = Arc::new(AtomicUsize::new(0));
    let t = tries.clone();
    db.on_deadline(BasketIndex::empty_at, move |tx, b, now| match b.id {
        1 => Err(haplak_db::refused("no")),
        2 => Ok(()), // leaves itself due
        3 => panic!("a bug in the app"),
        4 if t.fetch_add(1, Ordering::SeqCst) < 2 => Err(haplak_db::refused("not-yet")),
        _ => empty(tx, b, now),
    })
    .unwrap();
    let at = db.now();
    db.write(|tx| (1..=20).try_for_each(|id| tx.insert(Basket { id, empty_at: at }))).unwrap();
    wait_until(20, "the rest", || done(&db).len() == 17);
    let failing = db.failing_deadlines();
    assert_eq!(failing.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["1", "2", "3"], "{failing:?}");
    assert!(failing.iter().all(|f| f.attempts >= 1 && f.model == "Basket" && f.field == "empty_at"));
    assert!(failing[1].error.contains("still") || failing[1].error.contains("left Basket's empty_at due"), "{}", failing[1].error);
    // Deleting the row ends it.
    db.write(|tx| (1..=3).try_for_each(|id| tx.delete::<Basket, _>(&id).map(|_| ()))).unwrap();
    wait_until(20, "the failures to be forgotten", || db.failing_deadlines().is_empty());
    stop_node(&db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_repeating_task_runs_once_after_an_outage_and_none_means_never() {
    let (dir, db) = one("deadline-task");
    // As if every day for a month had been missed.
    let start = db.now();
    let day = Duration::from_secs(86_400);
    db.write(|tx| {
        tx.insert(Task { name: "report".into(), next_at: Some(start - day * 30), runs: 0 })?;
        tx.insert(Task { name: "paused".into(), next_at: None, runs: 0 })
    })
    .unwrap();
    db.on_deadline(TaskIndex::next_at, move |tx, task, now| tx.update(Task { next_at: Some(now + day), runs: task.runs + 1, ..task }).map(|_| ())).unwrap();
    let task = |name: &str| db.read(Freshness::Local, |tx| tx.get::<Task, _>(name)).unwrap().unwrap();
    wait_until(20, "the report", || task("report").runs == 1);
    std::thread::sleep(Duration::from_millis(1_500));
    assert_eq!((task("report").runs, task("paused").runs), (1, 0));
    assert!(task("report").next_at.unwrap() >= start + day);
    stop_node(&db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mistakes_are_refused_as_the_app_starts() {
    let (dir, db) = one("deadline-mistakes");
    db.on_deadline(BasketIndex::empty_at, empty).unwrap();
    let twice = db.on_deadline(BasketIndex::empty_at, empty);
    assert!(matches!(&twice, Err(Error::Invalid(e)) if e.contains("already")), "{twice:?}");
    let plain = db.on_deadline(haplak_db::Index::<Done, ClusterTime>::new("basket"), |_, _, _| Ok(()));
    assert!(matches!(&plain, Err(Error::Invalid(e)) if e.contains("isn't marked #[deadline]")), "{plain:?}");
    stop_node(&db);
    let _ = std::fs::remove_dir_all(&dir);

    // Agreed time that stands still while nothing is written.
    let dir = temp_dir("deadline-no-floor");
    let mut config = haplak_consensus::NodeConfig {
        id: 0,
        peers: vec![haplak_consensus::Peer::new(0, ([127, 0, 0, 1], common::free_port()).into())],
        data_dir: Some(dir.join("node")),
        quiet: true,
        secret: Some(haplak_consensus::TEST_SECRET.into()),
        ..haplak_consensus::NodeConfig::default()
    };
    config.timing.floor_margin_ms = 0;
    let db = Arc::new(Database::open(haplak_consensus::spawn(config).unwrap(), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap());
    let refused = db.on_deadline(BasketIndex::empty_at, empty);
    assert!(matches!(&refused, Err(Error::Invalid(e)) if e.contains("floor_margin_ms")), "{refused:?}");
    stop_node(&db);
    let _ = std::fs::remove_dir_all(dir);
}

/// A handler may hold the database (as one made in an app's router does): stopping lets go.
#[test]
fn a_handler_holding_the_database_does_not_keep_it_open() {
    let (dir, db) = one("deadline-cycle");
    let held = db.clone();
    db.on_deadline(BasketIndex::empty_at, move |tx, b, now| { let _ = held.now(); empty(tx, b, now) }).unwrap();
    stop_node(&db);
    assert!(Arc::try_unwrap(db).is_ok());
    let _ = std::fs::remove_dir_all(dir);
}
