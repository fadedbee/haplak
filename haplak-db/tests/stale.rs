//! Pages that always hear of a change: a watch misses nothing from the moment it's made, and a
//! `Stale` says that something it watches has changed, however much, and whatever it was.

mod common;

use common::{free_port, single_node, temp_dir, wait_until};
use haplak_db::testing::{before_next_commit, watches};
use haplak_db::{db_view, query, refused, Database, DbConfig, Event, Freshness, Id, Models, Ref, ViewEvent, WATCH_CAPACITY};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::channel;

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Item {
    #[primary_key]
    id: u32,
    #[index]
    colour: String,
    n: i64,
}

fn item(id: u32, colour: &str, n: i64) -> Item {
    Item { id, colour: colour.into(), n }
}

#[haplak_db::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Customer {
    #[primary_key]
    username: String,
    name: String,
}

#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Order {
    #[primary_key]
    id: u64,
    customer: Ref<Customer>,
    #[sum(by = customer)]
    pence: u32,
    note: String,
}

/// Two fields for a key, one of them another's key.
#[haplak_db::model(table_id = 4, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Shelf {
    #[primary_key]
    owner: Id<Customer>,
    #[primary_key]
    number: i32,
}

#[haplak_db::model(table_id = 5, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Book {
    #[primary_key]
    id: u64,
    shelf: Ref<Shelf>,
    #[sum(by = shelf)]
    pages: u32,
}

/// A customer, with what they've spent.
#[db_view(of = Customer)]
#[derive(Serialize, Clone, Debug, PartialEq)]
struct Spender {
    #[row]
    customer: Customer,
    #[sum(OrderSum::pence_by_customer)]
    spent: u32,
}

#[db_view(of = Shelf)]
#[derive(Serialize, Clone, Debug, PartialEq)]
struct Filled {
    #[row]
    shelf: Shelf,
    #[sum(BookSum::pages_by_shelf)]
    pages: u32,
}

fn customer(username: &str, name: &str) -> Customer {
    Customer { username: username.into(), name: name.into() }
}

fn order(id: u64, who: &str, pence: u32) -> Order {
    Order { id, customer: Ref::of(&customer(who, "")), pence, note: String::new() }
}

fn models() -> Models {
    Models::new().define::<Item>().unwrap().define::<Customer>().unwrap().define::<Order>().unwrap().define::<Shelf>().unwrap().define::<Book>().unwrap()
}

fn open(name: &str) -> (Arc<Database>, PathBuf) {
    let dir = temp_dir(name);
    let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    (Arc::new(db), dir)
}

fn close(db: Arc<Database>, dir: PathBuf) {
    common::stop_node(&db);
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs `then` while a write of `rows` is between being worked out and being committed.
fn during_a_write<T>(db: &Arc<Database>, rows: Vec<Item>, then: impl FnOnce() -> T) -> T {
    let ((reached, wait), (go, held)) = (channel(), channel::<()>());
    before_next_commit(db, move || {
        reached.send(()).unwrap();
        held.recv().unwrap();
    });
    std::thread::scope(|s| {
        let writing = s.spawn(|| db.write(|tx| rows.iter().try_for_each(|r| tx.put(r.clone()))).unwrap());
        wait.recv().unwrap();
        let out = then();
        go.send(()).unwrap();
        writing.join().unwrap();
        out
    })
}

#[test]
fn the_first_watch_hears_of_a_change_already_being_made() {
    let (db, dir) = open("race");
    let (mut watch, seen) = during_a_write(&db, vec![item(1, "red", 1)], || {
        let watch = db.watch::<Item>(..).unwrap();
        (watch, db.read(Freshness::Local, |tx| tx.count::<Item>()).unwrap())
    });
    assert_eq!(seen, 0, "read before the change was committed");
    assert!(matches!(watch.try_next(), Some(Ok(Event::Inserted { .. }))), "so the watch must tell of it");
    drop(watch);
    close(db, dir);
}

/// A database with three customers and three orders.
fn shop(name: &str) -> (Arc<Database>, PathBuf) {
    let (db, dir) = open(name);
    db.write(|tx| {
        ["ann", "bob", "cat"].iter().try_for_each(|c| tx.insert(customer(c, c)))?;
        tx.insert(order(1, "ann", 100))?;
        tx.insert(order(2, "bob", 200))?;
        tx.insert(order(3, "bob", 300))
    })
    .unwrap();
    (db, dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_is_told_once_however_much_has_changed() {
    let (db, dir) = open("stale-once");
    let stale = db.stale();
    stale.watch::<Item>(..10).unwrap();
    stale.watch_by(ItemIndex::colour, "red".to_string()..="red".to_string()).unwrap();
    stale.watch::<Customer>(..).unwrap();
    assert!(!stale.try_changed());
    // Many writes, of two models; and one of more rows than a watch of events could hold.
    for i in 0..5 {
        db.write(|tx| tx.put(item(1, "blue", i))).unwrap();
        db.write(|tx| tx.put(customer("ann", &i.to_string()))).unwrap();
    }
    stale.changed().await.unwrap();
    assert!(!stale.try_changed(), "one was enough");
    db.write(|tx| (100..100 + 3 * WATCH_CAPACITY as u32).try_for_each(|i| tx.insert(item(i, "red", 0)))).unwrap();
    assert!(stale.try_changed());
    db.write(|tx| tx.put(item(50, "blue", 0))).unwrap();
    assert!(!stale.try_changed(), "neither below 10 nor red");
    db.write(|tx| tx.put(item(101, "blue", 0))).unwrap();
    assert!(stale.try_changed(), "one that was red");
    // It waits for the next, and hears of the database's stopping.
    let wait = || tokio::spawn({ let stale = stale.clone(); async move { stale.changed().await.is_ok() } });
    let waiting = wait();
    db.write_async(|tx| tx.put(item(2, "blue", 0))).await.unwrap();
    assert!(waiting.await.unwrap());
    let waiting = wait();
    common::stop_node(&db);
    assert!(!waiting.await.unwrap());
    drop(db);
    assert!(stale.watch::<Item>(..).is_err(), "it doesn't keep the database open");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_dropped_stale_is_forgotten_at_once() {
    let (db, dir) = open("stale-dropped");
    let stale = db.stale();
    let other = stale.clone();
    drop(stale);
    assert_eq!(watches(&db), 1);
    drop(other);
    assert_eq!(watches(&db), 0, "with nothing written since");
    close(db, dir);
}

#[test]
fn a_read_misses_nothing_while_it_s_being_made() {
    let (db, dir) = open("stale-gap");
    let stale = db.stale();
    // Read just before a write is committed.
    let seen = during_a_write(&db, vec![item(1, "red", 1)], || stale.read(Freshness::Local, |tx| tx.count::<Item>()).unwrap());
    assert_eq!(seen, 0);
    assert!(stale.try_changed());
    // A write committed, and its watchers told, before the read's watch is made.
    let seen = stale.read(Freshness::Local, |tx| {
        let seen = tx.count::<Item>()?;
        db.write(|tx| tx.put(item(2, "red", 1)))?;
        Ok(seen)
    });
    assert_eq!(seen.unwrap(), 1);
    assert!(stale.try_changed());
    close(db, dir);
}

#[test]
fn a_query_is_watched_as_far_as_it_reads() {
    let (db, dir) = shop("stale-query");
    let stale = db.stale();
    // The latest two orders, with their customers' names: 3 and 2, both bob's.
    let latest = || stale.read(Freshness::Local, |tx| tx.select(&query!(SELECT Order.id, Customer.name FROM Order JOIN Customer ORDER BY Order.id DESC LIMIT 2))).unwrap();
    assert_eq!(latest(), [(3, "bob".to_string()), (2, "bob".to_string())]);
    db.write(|tx| tx.put(order(1, "ann", 5))).unwrap();
    db.write(|tx| tx.put(customer("ann", "Ann"))).unwrap();
    assert!(!stale.try_changed(), "neither order 1 nor ann is shown");
    db.write(|tx| tx.put(customer("bob", "Bob"))).unwrap();
    assert!(stale.try_changed(), "a joined row");
    // Two of ann's come after bob's, who's then no longer watched.
    db.write(|tx| (4..6).try_for_each(|id| tx.insert(order(id, "ann", 1)))).unwrap();
    assert!(stale.try_changed());
    assert_eq!(latest(), [(5, "Ann".to_string()), (4, "Ann".to_string())]);
    db.write(|tx| tx.put(customer("bob", "Robert"))).unwrap();
    assert!(!stale.try_changed(), "the join's old rows");
    db.write(|tx| tx.put(customer("ann", "Anna"))).unwrap();
    assert!(stale.try_changed());

    // A row that isn't there, a count and a total.
    let bob = Id::<Customer>::new("bob".to_string());
    let read = || {
        stale
            .read(Freshness::Local, |tx| Ok((tx.get::<Customer, _>("dan")?, tx.count_by(OrderIndex::customer, &bob)?, tx.sum_by(OrderSum::pence_by_customer, &bob)?)))
            .unwrap()
    };
    assert_eq!(read(), (None, 2, 500));
    db.write(|tx| tx.put(Order { note: "gift".into(), ..order(3, "bob", 300) })).unwrap();
    assert!(!stale.try_changed(), "as many, and as much");
    db.write(|tx| tx.put(order(3, "bob", 301))).unwrap();
    assert!(stale.try_changed());
    db.write(|tx| tx.put(customer("dan", "Dan"))).unwrap();
    assert!(stale.try_changed());

    // Grouped, and a read that fails: what was read before still counts.
    let totals = stale.read(Freshness::Local, |tx| tx.select(&query!(SELECT customer, SUM(pence) FROM Order GROUP BY customer)));
    assert_eq!(totals.unwrap().iter().map(|(_, pence)| *pence).collect::<Vec<_>>(), [7, 501]);
    let failed = stale.read(Freshness::Local, |tx| match tx.get::<Item, _>(&1)? {
        Some(i) => Ok(i),
        None => Err(refused("no-item")),
    });
    assert!(failed.is_err() && !stale.try_changed());
    db.write(|tx| tx.put(order(6, "cat", 1))).unwrap();
    assert!(stale.try_changed(), "the last read that worked");
    db.write(|tx| tx.put(item(1, "red", 1))).unwrap();
    assert!(stale.try_changed(), "and why this one didn't");
    close(db, dir);
}

#[test]
fn a_view_s_events_name_the_rows_that_changed() {
    let (db, dir) = shop("view-keys");
    let mut spenders = db.watch::<Spender>(..).unwrap();
    let mut ann = db.watch::<Spender>("ann".to_string()..="ann".to_string()).unwrap();
    let stale = db.stale();
    stale.watch::<Spender>("ann".to_string()..="ann".to_string()).unwrap();
    let mut keys = |slot: u64| match spenders.try_next() {
        Some(Ok(ViewEvent::Changed { slot: s, keys })) if s == slot => keys,
        other => panic!("{other:?}"),
    };
    // Several orders of one customer, and a new customer: one event, each key once.
    let c = db.write(|tx| {
        (10..60).try_for_each(|id| tx.insert(order(id, "cat", 1)))?;
        tx.insert(customer("dan", "Dan"))
    });
    assert_eq!(keys(c.unwrap().slot), ["cat", "dan"]);
    // An order moved from one to another: both.
    let c = db.write(|tx| tx.put(order(3, "ann", 300))).unwrap();
    assert_eq!(keys(c.slot), ["ann", "bob"]);
    assert!(stale.try_changed());
    assert!(matches!(ann.try_next(), Some(Ok(ViewEvent::Changed { keys, .. })) if keys == ["ann"]), "only those it watches");
    // An order's note changes no total.
    db.write(|tx| tx.put(Order { note: "gift".into(), ..order(3, "ann", 300) })).unwrap();
    assert!(spenders.try_next().is_none() && !stale.try_changed());

    // A key of two fields, one of them an `Id`.
    let mut shelves = db.watch::<Filled>(..).unwrap();
    let shelf = |number| Shelf { owner: Id::new("ann".to_string()), number };
    db.write(|tx| {
        tx.insert(shelf(-1))?;
        tx.insert(shelf(2))?;
        tx.insert(Book { id: 1, shelf: Ref::of(&shelf(2)), pages: 90 })
    })
    .unwrap();
    let ann = || Id::<Customer>::new("ann".to_string());
    assert!(matches!(shelves.try_next(), Some(Ok(ViewEvent::Changed { keys, .. })) if keys == [(ann(), -1), (ann(), 2)]));
    drop((spenders, shelves));
    close(db, dir);
}

/// A node whose database is open, and watched, when it finds that the log has been compacted
/// past it, so that a peer's snapshot replaces all it holds.
#[test]
fn a_stale_goes_on_through_a_snapshot_s_install() {
    use haplak_consensus::{CompactionConfig, NodeConfig, Peer};
    let dir = temp_dir("stale-snapshot");
    let peers: Vec<Peer> = (0..3).map(|i| Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    let start = |i: u16| {
        let compaction = CompactionConfig { keep_slots: 10, keep_minutes: 0, segment_bytes: 4096, ..CompactionConfig::default() };
        let node = NodeConfig { id: i, peers: peers.clone(), data_dir: Some(dir.join(format!("n{i}"))), quiet: true, compaction, secret: Some(haplak_consensus::TEST_SECRET.into()), ..NodeConfig::default() };
        let config = DbConfig { durable_every_ms: 50, compact_every_slots: 32, ..common::db_config(&dir, i) };
        Arc::new(Database::open(haplak_consensus::spawn(node).unwrap(), models(), config).unwrap())
    };
    let together = |ids: &[u16]| -> Vec<Arc<Database>> {
        std::thread::scope(|s| ids.iter().map(|&i| s.spawn({ let start = &start; move || start(i) })).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect())
    };
    let mut dbs = together(&[0, 1, 2]);
    dbs[0].write(|tx| tx.insert(item(1, "red", 0))).unwrap();
    let late = dbs.pop().unwrap();
    wait_until(30, "node 2 has it", || late.read(Freshness::Local, |tx| tx.count::<Item>()).unwrap() == 1);
    let left_at = late.applied().0;
    common::stop_node(&late);
    drop(late);
    for n in 1..=150 {
        dbs[n % 2].write(|tx| tx.put(item(1, "red", n as i64))).unwrap();
    }
    for db in &dbs {
        wait_until(30, "the log is compacted past node 2", || db.node().status().snapshot().log_base > left_at);
    }
    // The others stop, so node 2 opens as it was, and is watched, before it hears from them.
    dbs.iter().for_each(|db| common::stop_node(db));
    drop(dbs);
    let late = start(2);
    let mut events = late.watch::<Item>(..).unwrap();
    let (stale, reading) = (late.stale(), late.stale());
    stale.watch::<Item>(..).unwrap();
    let n = || reading.read(Freshness::Local, |tx| Ok(tx.get::<Item, _>(&1)?.unwrap().n)).unwrap();
    assert_eq!(n(), 0);
    let others = together(&[0, 1]);
    wait_until(30, "node 2 is told", || stale.try_changed());
    // (The node counts it a moment after the database has told its watchers.)
    wait_until(30, "by a snapshot", || late.node().status().snapshot().snapshots_installed >= 1);
    wait_until(30, "its read is told too", || reading.try_changed());
    assert_eq!(n(), 150);
    assert!(matches!(events.blocking_next(), Some(Ok(Event::Lagged))) && events.blocking_next().is_none(), "a watch of events ends");
    // Both go on.
    others[0].write(|tx| tx.put(item(1, "red", 151))).unwrap();
    wait_until(30, "node 2 is told again", || stale.try_changed());
    wait_until(30, "and its read", || reading.try_changed());
    assert_eq!(n(), 151);
    for db in others.iter().chain([&late]) {
        common::stop_node(db);
    }
    let _ = std::fs::remove_dir_all(dir);
}
