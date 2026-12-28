//! Time in rows: `AgreedTime`s filled in on commit, the same on every node, wherever they are
//! in a row; and the cluster's clock (`db.now()`).

mod common;

use common::{replay_log, single_node, stop_node, temp_dir, three};
use haplak_db::pure::store::Snapshot;
use haplak_db::{AgreedTime, ClusterTime, Database, DbConfig, Envelope, Error, Freshness, IndexKey, KeyRange, Models, Outcome, Stamps, ToKey, Value, Write};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// What a user could type to look like a time that isn't known yet.
const LOOKALIKE: &str = "9999999999999 \"at\":9999999999999 9999999999998";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
enum Stage {
    New,
    Shipped { at: AgreedTime },
    Returned(AgreedTime, String),
}

#[haplak_db::embedded]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Note {
    text: String,
    written: AgreedTime,
}

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Order {
    #[primary_key]
    id: u64,
    #[index]
    placed_at: AgreedTime,
    #[index(optional)]
    paid_at: Option<AgreedTime>,
    stage: Stage,
    notes: Vec<Note>,
    text: String,
}

#[haplak_db::model(table_id = 2, version = 1, encoding = "postcard")]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Compact {
    #[primary_key]
    id: u64,
    name: String,
    #[index]
    at: AgreedTime,
    again: Vec<AgreedTime>,
}

fn models() -> Models {
    Models::new().define::<Order>().unwrap().define::<Compact>().unwrap()
}

fn order(id: u64) -> Order {
    let now = AgreedTime::on_commit;
    Order {
        id,
        placed_at: now(),
        paid_at: id.is_multiple_of(2).then(now),
        stage: match id % 3 {
            0 => Stage::New,
            1 => Stage::Shipped { at: now() },
            _ => Stage::Returned(now(), LOOKALIKE.into()),
        },
        notes: (0..id % 4).map(|i| Note { text: format!("{i} {LOOKALIKE}"), written: now() }).collect(),
        text: LOOKALIKE.into(),
    }
}

/// `o` as it is once agreed at `t`.
fn agreed(mut o: Order, t: AgreedTime) -> Order {
    o.placed_at = t;
    o.paid_at = o.paid_at.map(|_| t);
    match &mut o.stage {
        Stage::New => {}
        Stage::Shipped { at } | Stage::Returned(at, _) => *at = t,
    }
    o.notes.iter_mut().for_each(|n| n.written = t);
    o
}

fn one(name: &str) -> (std::path::PathBuf, Database) {
    let dir = temp_dir(name);
    let db = Database::open(single_node(&dir, common::free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    (dir, db)
}

#[test]
fn every_node_fills_in_the_same_times() {
    let (dir, peers, mut dbs) = three("times-cluster", models());
    let mut want = Vec::new();
    let mut last = 0;
    for id in 0..24u64 {
        let db = &dbs[(id % 3) as usize];
        let c = db.write(|tx| { tx.insert(order(id))?; tx.insert(Compact { id, name: LOOKALIKE.into(), at: AgreedTime::on_commit(), again: vec![AgreedTime::on_commit(); 3] }) }).unwrap();
        let t = c.time.expect("it wrote");
        assert!(t.time().is_some());
        // Nothing is left of the placeholder, and what a user wrote is as they wrote it.
        want.push((agreed(order(id), t), t));
        last = c.slot;
    }
    assert!(want.windows(2).all(|w| w[0].1 <= w[1].1), "later writes have later (or equal) times, whoever took them");
    let check = |db: &Database| {
        db.read(Freshness::AtLeast(last), |tx| {
            for (o, t) in &want {
                assert_eq!(tx.get::<Order, _>(&o.id)?.as_ref(), Some(o));
                let c: Compact = tx.get(&o.id)?.unwrap();
                assert_eq!((c.at, c.again, c.name.as_str()), (*t, vec![*t; 3], LOOKALIKE));
                // And in the indexes, which are looked up by a time anyone can make.
                let at = t.time().unwrap();
                assert!(tx.all_by(OrderIndex::placed_at, &at)?.contains(o));
                assert!(tx.all_by(CompactIndex::at, &at)?.iter().any(|c| c.id == o.id));
                assert_eq!(tx.all_by(OrderIndex::paid_at, &at)?.contains(o), o.paid_at.is_some());
            }
            assert_eq!(tx.range_by(OrderIndex::placed_at, ..)?.len(), want.len());
            assert!(tx.range_by(OrderIndex::placed_at, ClusterTime::from_unix_ms(9_000_000_000_000)..)?.is_empty(), "none is still pending");
            Ok(())
        })
        .unwrap();
    };
    dbs.iter().for_each(|db| check(db));
    // Replaying the log gives the same rows, as does starting again.
    let replayed = replay_log(dbs[0].node());
    let snap = dbs[0].snapshot().unwrap();
    for m in [1, 2] {
        let rows = |s: &dyn Fn() -> Vec<(haplak_db::Key, haplak_db::pure::store::Row)>| s().into_iter().map(|(k, r)| (k, r.value)).collect::<Vec<_>>();
        assert_eq!(rows(&|| replayed.scan(m, &KeyRange::all())), rows(&|| snap.scan(m, &KeyRange::all())));
    }
    drop(snap);
    let gone = dbs.remove(2);
    stop_node(&gone);
    drop(gone);
    let again = {
        let start = std::time::Instant::now();
        loop {
            // Its file is let go of a moment after it stops.
            let opened = std::panic::catch_unwind(|| common::start_node(&dir, 2, &peers, &models()));
            match opened {
                Ok(db) => break db,
                Err(_) if start.elapsed().as_secs() < 10 => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => std::panic::resume_unwind(e),
            }
        }
    };
    check(&again);
    stop_node(&again);
    dbs.iter().for_each(|db| stop_node(db));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_time_is_pending_in_its_own_transaction_and_kept_by_an_update() {
    let (dir, db) = one("times-pending");
    let first = db
        .write(|tx| {
            tx.insert(order(6))?;
            let back: Order = tx.get(&6)?.unwrap();
            assert_eq!(back.placed_at.time(), None, "not known yet");
            assert_eq!(tx.range_by(OrderIndex::placed_at, ..)?.len(), 1);
            // Written again in the same transaction, it is still filled in.
            tx.update(Order { text: "twice".into(), ..back })
        })
        .unwrap();
    let t = first.time.unwrap();
    std::thread::sleep(Duration::from_millis(5));
    // An update that leaves the field alone keeps it; one that sets it again restamps it.
    let get = |db: &Database| db.read(Freshness::Local, |tx| tx.get::<Order, _>(&6)).unwrap().unwrap();
    assert_eq!((get(&db).placed_at, get(&db).text.as_str()), (t, "twice"));
    db.write(|tx| { let mut o: Order = tx.get(&6)?.unwrap(); o.text = "changed".into(); tx.update(o) }).unwrap();
    assert_eq!(get(&db).placed_at, t);
    let again = db.write(|tx| { let mut o: Order = tx.get(&6)?.unwrap(); o.placed_at = AgreedTime::on_commit(); tx.update(o) }).unwrap();
    assert!(again.time.unwrap() > t);
    assert_eq!((get(&db).placed_at, get(&db).paid_at), (again.time.unwrap(), Some(t)), "only what was set again moves");
    assert_eq!(db.write(|tx| tx.count::<Order>()).unwrap().time, None, "nothing written, so nothing agreed");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_time_the_database_never_agreed_to_is_refused() {
    let (dir, db) = one("times-claimed");
    // As a web request's JSON, or a file's, would be parsed.
    let mut claimed: Order = serde_json::from_value(serde_json::json!({"id": 1, "placed_at": 1_600_000_000_000u64, "paid_at": null, "stage": "New", "notes": [], "text": ""})).unwrap();
    let refused = db.write(|tx| tx.insert(claimed.clone()));
    assert!(matches!(&refused, Err(Error::Invalid(e)) if e.contains("AgreedTime")), "{refused:?}");
    claimed.placed_at = AgreedTime::on_commit();
    db.write(|tx| tx.insert(claimed.clone())).unwrap();
    // A row read here may be written back, and its times copied to another row.
    let mut o = db.read(Freshness::Local, |tx| tx.get::<Order, _>(&1)).unwrap().unwrap();
    o.paid_at = Some(o.placed_at);
    db.write(|tx| tx.update(o.clone())).unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_bad_place_is_invalid_and_stops_nothing() {
    let (dir, db) = one("times-bad-place");
    let put = |key: u64, stamps: Stamps| {
        let value = Value::Json(format!("{{\"id\":{key}}}"));
        let indexes = vec![IndexKey { index: "placed_at".into(), key: 5u64.to_key() }];
        Envelope::new(vec![], vec![Write::Put { model: 1, key: key.to_key(), value, indexes, model_version: 1, items: vec![], stamps, sums: Default::default() }])
    };
    for (n, stamps) in [(0, (vec![0], vec![])), (1, (vec![u32::MAX], vec![])), (2, (vec![], vec![(0, 0)])), (3, (vec![], vec![(9, 0)]))] {
        let got = db.submit(&put(n, Stamps { value: stamps.0, keys: stamps.1 }), &format!("bad-{n}")).unwrap();
        assert!(matches!(got.outcome, Outcome::Invalid { .. }), "{got:?}");
    }
    db.write(|tx| tx.insert(order(1))).unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn every_node_tells_much_the_same_time() {
    let (dir, _, dbs) = three("times-now", models());
    let local = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    for _ in 0..20 {
        let all: Vec<ClusterTime> = dbs.iter().map(|db| db.now()).collect();
        let (first, last) = (*all.iter().min().unwrap(), *all.iter().max().unwrap());
        assert!(last.since(first) < Duration::from_secs(1), "{all:?}");
        assert!(last.unix_ms().abs_diff(local()) < 1_000, "these nodes share this host's clock");
        std::thread::sleep(Duration::from_millis(20));
    }
    // A write is agreed at about the time it was made.
    let before = dbs[1].now();
    let t = dbs[1].write(|tx| tx.insert(order(1))).unwrap().time.unwrap().time().unwrap();
    assert!(t + Duration::from_secs(1) > before && t < dbs[1].now() + Duration::from_secs(1));
    // With no majority to ask, it carries on.
    stop_node(&dbs[0]);
    stop_node(&dbs[2]);
    let before = dbs[1].now();
    std::thread::sleep(Duration::from_millis(300));
    let passed = dbs[1].now().since(before);
    assert!(passed >= Duration::from_millis(250) && passed < Duration::from_secs(3), "{passed:?}");
    stop_node(&dbs[1]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_transaction_begins_once_however_often_it_runs() {
    let (dir, db) = one("times-began");
    db.write(|tx| tx.insert(order(1))).unwrap();
    let mut began = Vec::new();
    db.write(|tx| {
        began.push(tx.began());
        let mut o: Order = tx.get(&1)?.unwrap();
        if began.len() == 1 {
            // Another writer gets in first, so this one conflicts, and runs again.
            std::thread::sleep(Duration::from_millis(20));
            db.write(|tx| { let mut o: Order = tx.get(&1)?.unwrap(); o.text = "first".into(); tx.update(o) }).unwrap();
        }
        o.text = "second".into();
        tx.update(o)
    })
    .unwrap();
    assert_eq!(began.len(), 2);
    assert_eq!(began[0], began[1]);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
