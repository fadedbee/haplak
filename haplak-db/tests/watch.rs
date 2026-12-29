//! Watches: events in log order, filtered by key range and by secondary key; nothing from
//! aborted or read-only transactions; a watcher that falls behind is told so; and every node
//! sends the same events in the same order.

mod common;

use haplak_db::{refused, Database, DbConfig, Event, Freshness, Models, WATCH_CAPACITY};
use common::{free_port, single_node, temp_dir};
use serde::{Deserialize, Serialize};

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

fn models() -> Models {
    Models::new().define::<Item>().unwrap()
}

/// An event as `(kind, id, n)`.
type Seen = (&'static str, u32, i64);

/// Every event waiting, as `(kind, id, n)`.
fn drain(w: &mut haplak_db::Watch<Item>) -> Vec<(&'static str, u32, i64)> {
    let mut out = Vec::new();
    while let Some(e) = w.try_next() {
        out.push(match e.unwrap() {
            Event::Inserted { new, .. } => ("insert", new.id, new.n),
            Event::Updated { new, .. } => ("update", new.id, new.n),
            Event::Deleted { old, .. } => ("remove", old.id, old.n),
            Event::Lagged => ("lagged", 0, 0),
        });
    }
    out
}

#[test]
fn events_follow_the_log_and_the_filters() {
    let dir = temp_dir("watch");
    let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    let mut all = db.watch::<Item>(..).unwrap();
    let mut some = db.watch::<Item>(2..4).unwrap();
    let mut red = db.watch_by(ItemIndex::colour, "red".to_string()..="red".to_string()).unwrap();

    let c = db.write(|tx| {
        tx.insert(item(1, "red", 10))?;
        tx.insert(item(2, "blue", 20))?;
        tx.insert(item(3, "red", 30))
    })
    .unwrap();
    db.write(|tx| {
        tx.update(item(3, "blue", 31))?; // leaves "red"
        tx.delete::<Item, _>(&1).map(|_| ())
    })
    .unwrap();
    // An aborted transaction and a read-only one send nothing.
    assert!(db.write(|tx| -> Result<(), _> { tx.insert(item(9, "red", 0))?; Err(refused("no")) }).is_err());
    db.write(|tx| tx.count::<Item>()).unwrap();

    // Within a transaction, rows change in key order.
    assert_eq!(drain(&mut all), [("insert", 1, 10), ("insert", 2, 20), ("insert", 3, 30), ("remove", 1, 10), ("update", 3, 31)]);
    assert_eq!(drain(&mut some), [("insert", 2, 20), ("insert", 3, 30), ("update", 3, 31)]);
    assert_eq!(drain(&mut red), [("insert", 1, 10), ("insert", 3, 30), ("remove", 1, 10), ("update", 3, 31)], "a row leaving the range is seen");

    // The slot an event carries is a token for reading at least that fresh.
    let mut w = db.watch::<Item>(..).unwrap();
    let c2 = db.write(|tx| tx.put(item(5, "green", 5))).unwrap();
    let e = w.try_next().unwrap().unwrap();
    assert_eq!(e.slot(), Some(c2.slot));
    assert!(c2.slot > c.slot);

    // Dropped watches stop receiving (and are forgotten at the next delivery).
    drop((all, some, red, w));
    db.write(|tx| tx.put(item(6, "green", 6))).unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_watcher_that_falls_behind_is_told_so() {
    let dir = temp_dir("lagged");
    let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    let mut slow = db.watch::<Item>(..).unwrap();
    // More changes than the channel holds, while nobody reads it: the applier does not wait.
    let n = WATCH_CAPACITY as u32 + 100;
    db.write(|tx| (0..n).try_for_each(|i| tx.insert(item(i, "red", 0)))).unwrap();
    assert_eq!(db.read(Freshness::Local, |tx| tx.count::<Item>()).unwrap(), n as usize);
    let seen = drain(&mut slow);
    assert_eq!(seen.len(), WATCH_CAPACITY + 1);
    assert_eq!(seen.last(), Some(&("lagged", 0, 0)), "then nothing more");
    assert!(slow.try_next().is_none());
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn every_node_sends_the_same_events_in_the_same_order() {
    let dir = temp_dir("watch3");
    let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    let dbs: Vec<Database> = std::thread::scope(|s| {
        let opening: Vec<_> = (0..3u16)
            .map(|i| {
                let (dir, peers) = (dir.clone(), peers.clone());
                s.spawn(move || {
                    let node = haplak_consensus::spawn(haplak_consensus::NodeConfig { id: i, peers, data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..Default::default() }).unwrap();
                    let config = DbConfig { path: dir.join(format!("n{i}.redb")), max_retries: 1_000, write_timeout_ms: 60_000, ..DbConfig::default() };
                    Database::open(node, models(), config).unwrap()
                })
            })
            .collect();
        opening.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut watches: Vec<_> = dbs.iter().map(|d| d.watch::<Item>(..).unwrap()).collect();
    // Writers on every node, contending for a few rows.
    std::thread::scope(|s| {
        for (w, db) in dbs.iter().enumerate() {
            s.spawn(move || {
                for k in 0..20 {
                    let id = (k % 4) as u32;
                    db.write(|tx| {
                        let n = tx.get::<Item, _>(&id)?.map_or(0, |i| i.n);
                        tx.upsert(item(id, if w == 0 { "red" } else { "blue" }, n + 1)).map(|_| ())
                    })
                    .unwrap();
                }
            });
        }
    });
    let last = dbs.iter().map(|d| d.last_committed()).max().unwrap();
    for db in &dbs {
        db.read(Freshness::AtLeast(last), |_| Ok(())).unwrap();
    }
    let seen: Vec<Vec<(Option<u64>, Seen)>> = watches
        .iter_mut()
        .map(|w| {
            let mut v = Vec::new();
            while let Some(e) = w.try_next() {
                let e = e.unwrap();
                let slot = e.slot();
                v.push((slot, match e {
                    Event::Inserted { new, .. } => ("insert", new.id, new.n),
                    Event::Updated { new, .. } => ("update", new.id, new.n),
                    Event::Deleted { old, .. } => ("remove", old.id, old.n),
                    Event::Lagged => ("lagged", 0, 0),
                }));
            }
            v
        })
        .collect();
    assert_eq!(seen[0].len(), 60, "60 committed writes, one event each");
    assert!(seen.windows(2).all(|w| w[0] == w[1]), "the nodes' events differ");
    // The counters' last values add up: no increment lost.
    let total: i64 = dbs[0].read(Freshness::Local, |tx| Ok(tx.all::<Item>()?.iter().map(|i| i.n).sum())).unwrap();
    assert_eq!(total, 60);
    for db in dbs {
        db.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}
