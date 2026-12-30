//! The typed API on a three-node cluster in one process: opening concurrently, read-your-
//! writes across nodes with `AtLeast` tokens, refusals never caused by a lagging node, and
//! writers on every node contending for one row.

mod common;

use haplak_db::{refused, Database, DbConfig, Error, Freshness, Models, Outcome};
use common::{free_port, temp_dir};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Account {
    #[primary_key]
    id: u64,
    #[index(unique)]
    email: String,
    balance_pence: i64,
}

fn cluster(name: &str) -> (std::path::PathBuf, Vec<Database>) {
    let (dir, dbs, _) = cluster_with_peers(name);
    (dir, dbs)
}

fn config(dir: &std::path::Path, i: u16) -> DbConfig {
    DbConfig { path: dir.join(format!("n{i}.redb")), max_retries: 1_000, write_timeout_ms: 60_000, ..DbConfig::default() }
}

fn node(dir: &std::path::Path, i: u16, peers: Vec<haplak_consensus::Peer>) -> haplak_consensus::NodeHandle {
    haplak_consensus::spawn(haplak_consensus::NodeConfig { id: i, peers, data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..haplak_consensus::NodeConfig::default() }).unwrap()
}

fn cluster_with_peers(name: &str) -> (std::path::PathBuf, Vec<Database>, Vec<haplak_consensus::Peer>) {
    cluster_configured(name, config)
}

fn cluster_configured(name: &str, config: fn(&std::path::Path, u16) -> DbConfig) -> (std::path::PathBuf, Vec<Database>, Vec<haplak_consensus::Peer>) {
    let dir = temp_dir(name);
    let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    // All three open at once: each records the same schema, and all must agree.
    let dbs = std::thread::scope(|s| {
        let handles: Vec<_> = (0..3u16)
            .map(|i| {
                let (dir, peers) = (dir.clone(), peers.clone());
                s.spawn(move || Database::open(node(&dir, i, peers), Models::new().define::<Account>().unwrap(), config(&dir, i)).unwrap())
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
    });
    (dir, dbs, peers)
}

fn shutdown(dir: std::path::PathBuf, dbs: Vec<Database>) {
    for db in dbs {
        db.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_cluster_agrees_and_reads_its_own_writes_anywhere() {
    let (dir, dbs) = cluster("cluster");
    for i in 0..30u64 {
        let (from, to) = (&dbs[(i % 3) as usize], &dbs[((i + 1) % 3) as usize]);
        let c = from.write(|tx| tx.insert(Account { id: i, email: format!("u{i}@x"), balance_pence: 0 })).unwrap();
        // The token, carried to another node (as a session cookie would), always shows the
        // write there.
        let seen = to.read(Freshness::AtLeast(c.slot), |tx| tx.get::<Account, _>(&i)).unwrap();
        assert_eq!(seen.map(|a| a.id), Some(i), "write {i} not visible on another node with its token");
    }
    // A linearisable read on any node sees everything acknowledged before it.
    for db in &dbs {
        assert_eq!(db.read(Freshness::Latest, |tx| tx.count::<Account>()).unwrap(), 30);
    }
    // Every node holds the same contents.
    let last = dbs.iter().map(|d| d.last_committed()).max().unwrap();
    let all: Vec<Vec<Account>> = dbs.iter().map(|d| d.read(Freshness::AtLeast(last), |tx| tx.all::<Account>()).unwrap()).collect();
    assert!(all.windows(2).all(|w| w[0] == w[1]));
    // A unique key taken on one node is refused on another, at its position in the log.
    assert!(matches!(dbs[2].write(|tx| tx.insert(Account { id: 99, email: "u0@x".into(), balance_pence: 0 })), Err(Error::UniqueViolation { .. })));
    shutdown(dir, dbs);
}

#[test]
fn a_lagging_node_never_refuses_on_old_data() {
    let (dir, dbs) = cluster("refusals");
    let rechecks = AtomicUsize::new(0);
    for i in 0..30u64 {
        // Created on n0, and at once required by a write on n2, whose snapshot may not have
        // it yet: the refusal check must look again before refusing.
        dbs[0].write(|tx| tx.insert(Account { id: i, email: format!("v{i}@x"), balance_pence: 100 })).unwrap();
        let mut runs = 0;
        let r = dbs[2].write(|tx| {
            runs += 1;
            let mut a: Account = tx.get(&i)?.ok_or(refused("no-such-account"))?;
            a.balance_pence -= 1;
            tx.update(a)?;
            Ok(())
        });
        assert_eq!(r.map(|c| c.value), Ok(()), "write {i} was refused on a lagging node");
        if runs > 1 {
            rechecks.fetch_add(1, Ordering::Relaxed);
        }
    }
    eprintln!("30 writes right after another node's: {} needed the linearisable recheck", rechecks.load(Ordering::Relaxed));
    shutdown(dir, dbs);
}

#[test]
fn writers_on_every_node_lose_no_update() {
    let (dir, dbs) = cluster("contention");
    dbs[0].write(|tx| tx.insert(Account { id: 1, email: "counter@x".into(), balance_pence: 0 })).unwrap();
    let runs = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for db in &dbs {
            for _ in 0..3 {
                let runs = &runs;
                s.spawn(move || {
                    for _ in 0..30 {
                        db.write(|tx| {
                            runs.fetch_add(1, Ordering::Relaxed);
                            let mut a: Account = tx.get(&1)?.ok_or(refused("missing"))?;
                            a.balance_pence += 1;
                            tx.update(a)?;
                            Ok(())
                        })
                        .unwrap();
                    }
                });
            }
        }
    });
    let total = dbs[1].read(Freshness::Latest, |tx| Ok(tx.get::<Account, _>(&1)?.unwrap().balance_pence)).unwrap();
    assert_eq!(total, 270, "9 writers on 3 nodes, 30 increments each");
    eprintln!("270 increments by 9 writers on 3 nodes: {} runs of the closure", runs.load(Ordering::Relaxed));
    // At the same slot, every node's dump is the same file (outcomes, conflicts and the
    // rolling digest included), so its trailer is the full-state hash.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let dumps: Vec<(Vec<u8>, u64)> = dbs
            .iter()
            .map(|d| {
                let mut out = Vec::new();
                let slot = d.dump(&mut out).unwrap().header.slot;
                (out, slot)
            })
            .collect();
        if dumps.windows(2).all(|w| w[0].1 == w[1].1) {
            assert!(dumps.windows(2).all(|w| w[0].0 == w[1].0), "the nodes' dumps differ at slot {}", dumps[0].1);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the nodes never reached the same slot");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    shutdown(dir, dbs);
}

/// A deployment stops one node at a time, and the others' users don't wait for it.
#[test]
fn a_node_stops_while_the_others_are_written_to() {
    let (dir, dbs) = cluster("busystop");
    dbs[0].write(|tx| tx.upsert(account(1, 0))).unwrap();
    let (done, written) = (AtomicBool::new(false), AtomicU64::new(0));
    let took = std::thread::scope(|s| {
        let (done, written) = (&done, &written);
        for (i, db) in dbs[1..].iter().enumerate() {
            s.spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    db.write(|tx| tx.upsert(account(2 + i as u64, 1))).unwrap();
                    written.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        while written.load(Ordering::Relaxed) < 50 {
            std::thread::sleep(Duration::from_millis(1));
        }
        // They write for as long as the node takes to stop, up to 5 seconds.
        s.spawn(move || {
            let began = Instant::now();
            while !done.load(Ordering::Relaxed) && began.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(10));
            }
            done.store(true, Ordering::Relaxed);
        });
        let began = Instant::now();
        dbs[0].stop().unwrap();
        done.store(true, Ordering::Relaxed);
        began.elapsed()
    });
    assert!(took < Duration::from_secs(2), "it took {took:?} to stop");
    shutdown(dir, dbs);
}

/// A node whose database has diverged (here, its stored rolling digest is corrupted) is
/// outvoted by the others' state digests, and its applier stops rather than carry on.
#[test]
fn a_diverged_node_is_outvoted_and_stops() {
    let (dir, mut dbs, peers) = cluster_with_peers("diverged");
    for i in 0..20u64 {
        dbs[0].write(|tx| tx.insert(Account { id: i, email: format!("w{i}@x"), balance_pence: 0 })).unwrap();
    }
    // Stop n2 and corrupt the rolling digest in its file.
    let n2 = dbs.pop().unwrap();
    n2.shutdown().unwrap();
    {
        let db = redb::Database::create(dir.join("n2.redb")).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(redb::TableDefinition::<&str, &[u8]>::new("haplak_db:digest")).unwrap().insert("rolling", [0xffu8; 32].as_slice()).unwrap();
        txn.commit().unwrap();
    }
    let n2 = Database::open(node(&dir, 2, peers), Models::new().define::<Account>().unwrap(), config(&dir, 2)).unwrap();
    // More slots, so every node publishes digests at the same positions.
    let start = std::time::Instant::now();
    let mut i = 100;
    let stopped = loop {
        dbs[0].write(|tx| tx.insert(Account { id: i, email: format!("w{i}@x"), balance_pence: 0 })).unwrap();
        i += 1;
        // Outvoting needs both other nodes' digests, and a follower hears the other
        // follower's only on its heartbeat (10 s by default).
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "n2 was never outvoted");
        if let Err(Error::Stopped(why)) = n2.wait_applied(u64::MAX, std::time::Duration::from_millis(1)) {
            break why;
        }
    };
    assert!(stopped.contains("differs from a quorum"), "{stopped}");
    // The other two carry on.
    let late = dbs[1].write(|tx| tx.insert(Account { id: 1_000_000, email: "late@x".into(), balance_pence: 0 }));
    assert!(late.is_ok(), "{late:?}");
    let _ = n2.shutdown();
    shutdown(dir, dbs);
}

/// The nodes of a cluster stopped, but for the first, at once.
fn leave_only_the_first(dbs: &mut Vec<Database>) {
    let others = dbs.split_off(1);
    std::thread::scope(|s| others.into_iter().for_each(|db| drop(s.spawn(move || db.shutdown().unwrap()))));
}

/// The same, but they vanish, as in a crash: node 0 finds out only from their silence.
fn crash_all_but_the_first(dbs: &mut Vec<Database>) {
    let others = dbs.split_off(1);
    others.iter().for_each(|db| db.node().crash().unwrap());
    others.into_iter().for_each(|db| db.shutdown().unwrap());
}

fn reopen(dir: &std::path::Path, i: u16, peers: Vec<haplak_consensus::Peer>) -> Database {
    Database::open(node(dir, i, peers), Models::new().define::<Account>().unwrap(), config(dir, i)).unwrap()
}

fn account(id: u64, balance_pence: i64) -> Account {
    Account { id, email: format!("q{id}@x"), balance_pence }
}

fn quorum(db: &Database) -> bool {
    db.node().status().snapshot().quorum()
}

/// Below a majority a write fails at once, and it's certain that nothing was saved.
#[test]
fn without_a_majority_a_write_fails_at_once_and_saves_nothing() {
    let (dir, mut dbs, peers) = cluster_with_peers("no-majority");
    dbs[0].write(|tx| tx.insert(account(1, 0))).unwrap();
    leave_only_the_first(&mut dbs);
    common::wait_until(10, "node 0 sees no majority", || !quorum(&dbs[0]));
    let began = std::time::Instant::now();
    assert_eq!(dbs[0].write(|tx| tx.put(account(2, 0))), Err(Error::NoMajority));
    // One that refuses would be run again on fresh data, which needs a majority too.
    assert_eq!(dbs[0].write(|tx| tx.insert(account(1, 0))), Err(Error::NoMajority));
    assert!(began.elapsed() < std::time::Duration::from_secs(1), "{:?}", began.elapsed());
    assert_eq!(dbs[0].write(|tx| tx.count::<Account>()).unwrap().value, 1, "one that writes nothing needs nobody");

    dbs.push(reopen(&dir, 1, peers));
    common::wait_until(10, "node 0 sees a majority again", || quorum(&dbs[0]));
    let after = dbs[0].write(|tx| tx.insert(account(3, 0))).expect("a majority is back");
    for db in &dbs {
        let ids: Vec<u64> = db.read(Freshness::AtLeast(after.slot), |tx| tx.all::<Account>()).unwrap().iter().map(|a| a.id).collect();
        assert_eq!(ids, [1, 3]);
    }
    shutdown(dir, dbs);
}

/// A write sent just as the majority is lost: unknown, but settled by the time anything newer
/// is written.
#[test]
fn a_write_cut_short_is_unknown_and_settled_once_a_majority_is_back() {
    let (dir, mut dbs, peers) = cluster_configured("cut-short", |dir, i| DbConfig { write_timeout_ms: 3_000, ..config(dir, i) });
    dbs[0].write(|tx| tx.insert(account(1, 0))).unwrap();
    crash_all_but_the_first(&mut dbs);
    assert!(quorum(&dbs[0]), "node 0 hasn't noticed yet");
    let key = match dbs[0].write(|tx| tx.put(account(2, 0))) {
        Err(Error::OutcomeUnknown { key }) => key,
        other => panic!("it was sent, and nobody answered: {other:?}"),
    };
    dbs.push(reopen(&dir, 1, peers));
    common::wait_until(10, "node 0 sees a majority again", || quorum(&dbs[0]));
    let after = dbs[0].write(|tx| tx.insert(account(3, 0))).expect("a majority is back");
    let settled = dbs[0].outcome(&key).unwrap().expect("decided before anything newer");
    assert!(settled.slot <= after.slot && matches!(settled.outcome, Outcome::Committed | Outcome::Expired), "{settled:?}");
    let there = dbs[1].read(Freshness::AtLeast(after.slot), |tx| tx.get::<Account, _>(&2)).unwrap().is_some();
    assert_eq!(there, settled.outcome == Outcome::Committed);
    shutdown(dir, dbs);
}

/// A write left in the queue of a node that was cut off, while the others carried on, does
/// nothing when that node is back.
#[test]
fn a_write_left_on_a_node_that_was_cut_off_never_turns_up_late() {
    let (dir, mut dbs, peers) = cluster_configured("cut-off", |dir, i| DbConfig { write_timeout_ms: 2_000, ..config(dir, i) });
    dbs[0].write(|tx| tx.put(account(1, 0))).unwrap();
    crash_all_but_the_first(&mut dbs);
    // It reads nothing, so nothing but its age can stop it.
    let Err(Error::OutcomeUnknown { key }) = dbs[0].write(|tx| tx.put(account(1, 5))) else { panic!("it was sent, and nobody answered") };

    // The others carry on, at addresses that node 0 doesn't know, nor they its.
    let mut elsewhere = peers.clone();
    for p in &mut elsewhere {
        p.addr = ([127, 0, 0, 1], free_port()).into();
    }
    let others: Vec<Database> = std::thread::scope(|s| {
        let starting: Vec<_> = [1, 2].map(|i| { let (dir, peers) = (&dir, elsewhere.clone()); s.spawn(move || reopen(dir, i, peers)) }).into_iter().collect();
        starting.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for pence in 9..30 {
        others[0].write(|tx| tx.put(account(1, pence))).expect("two of three");
    }
    common::wait_until(10, "node 0 sees no majority", || !quorum(&dbs[0]));
    assert!(dbs[0].outcome(&key).unwrap().is_none(), "still cut off");
    others.into_iter().for_each(|db| db.shutdown().unwrap());

    dbs.extend([1, 2].map(|i| reopen(&dir, i, peers.clone())));
    common::wait_until(20, "the late write is decided", || dbs[0].outcome(&key).unwrap().is_some());
    assert_eq!(dbs[0].outcome(&key).unwrap().unwrap().outcome, Outcome::Expired);
    for db in &dbs {
        assert_eq!(db.read(Freshness::Latest, |tx| tx.get::<Account, _>(&1)).unwrap().unwrap().balance_pence, 29);
    }
    shutdown(dir, dbs);
}

/// A command tried on a node without a quorum doesn't stop the cluster writing once a quorum
/// is back without the last node: it commits then, as it says no time until which it counts,
/// and later writes after it.  (It used to stop every write until the third node returned: see
/// haplak-consensus's `a_command_tried_without_a_quorum_does_not_stop_the_cluster`.)
#[test]
fn a_command_submitted_without_a_quorum_commits_once_one_is_back() {
    // Longer than the floor margin (1 s), so the returning node's floor would be above the
    // write's stamp; shorter than the default, to keep the test quick.
    let (dir, mut dbs, peers) = cluster_configured("below-quorum", |dir, i| DbConfig { write_timeout_ms: 3_000, ..config(dir, i) });
    let account = |id: u64| Account { id, email: format!("q{id}@x"), balance_pence: 0 };
    dbs[0].write(|tx| tx.insert(account(1))).unwrap();
    dbs.pop().unwrap().shutdown().unwrap();
    dbs.pop().unwrap().shutdown().unwrap();
    common::wait_until(10, "node 0 sees no quorum", || !dbs[0].node().status().snapshot().quorum());
    // (`write` wouldn't send it.)
    let key = "without-a-quorum".to_string();
    let row = account(2);
    let put = haplak_db::Write::Put {
        model: 1,
        key: haplak_db::ToKey::to_key(&row.id),
        value: haplak_db::Value::Json(serde_json::to_string(&row).unwrap()),
        indexes: vec![haplak_db::IndexKey { index: "email".into(), key: haplak_db::ToKey::to_key(&row.email) }],
        model_version: 1,
        items: vec![],
        stamps: Default::default(),
        sums: Default::default(),
    };
    match dbs[0].submit(&haplak_db::Envelope::new(vec![], vec![put]), &key) {
        Err(Error::OutcomeUnknown { .. }) => {}
        other => panic!("nothing commits without a quorum: {other:?}"),
    }
    // Still waiting, and the node still reads what it has.
    assert!(dbs[0].outcome(&key).unwrap().is_none());
    assert_eq!(dbs[0].read(Freshness::Local, |tx| tx.count::<Account>()).unwrap(), 1);

    let n1 = Database::open(node(&dir, 1, peers), Models::new().define::<Account>().unwrap(), config(&dir, 1)).unwrap();
    common::wait_until(10, "node 0 sees a quorum again", || dbs[0].node().status().snapshot().quorum());
    let started = std::time::Instant::now();
    let after = dbs[0].write(|tx| tx.insert(account(3))).expect("a quorum is back");
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    let earlier = dbs[0].outcome(&key).unwrap().expect("the write tried without a quorum was applied");
    assert!(matches!(earlier.outcome, Outcome::Committed), "{:?}", earlier.outcome);
    assert!(earlier.slot < after.slot, "it committed first");
    for db in [&dbs[0], &n1] {
        let ids: Vec<u64> = db.read(Freshness::AtLeast(after.slot), |tx| tx.all::<Account>()).unwrap().iter().map(|a| a.id).collect();
        assert_eq!(ids, [1, 2, 3]);
    }
    dbs.push(n1);
    shutdown(dir, dbs);
}
