//! Compaction on a three-node cluster in one process: the
//! nodes compact their logs once their databases are durable and agreed; a node stopped
//! for longer than the retained tail, restarted, installs a peer's snapshot and agrees;
//! and a node whose database file was deleted rebuilds it the same way. Large commands
//! compact the log by bytes, however few slots they take.

mod common;

use haplak_db::{Database, DbConfig, Models};
use common::{free_port, temp_dir};
use haplak_consensus::{CompactionConfig, NodeHandle, Peer};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, Instant};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Account {
    #[primary_key]
    id: u64,
    balance_pence: i64,
}

fn models() -> Models {
    Models::new().define::<Account>().unwrap()
}

/// Small thresholds, as the demo uses: compact every 32 slots, keeping 10.
fn config(dir: &Path, i: u16) -> DbConfig {
    DbConfig { path: dir.join(format!("n{i}.redb")), max_retries: 1_000, write_timeout_ms: 60_000, durable_every_ms: 50, compact_every_slots: 32, ..DbConfig::default() }
}

fn node(dir: &Path, i: u16, peers: &[Peer]) -> NodeHandle {
    haplak_consensus::spawn(haplak_consensus::NodeConfig {
        id: i,
        peers: peers.to_vec(),
        data_dir: Some(dir.join(format!("n{i}"))),
        quiet: true,
        timing: haplak_consensus::Timing { heartbeat_ms: 100, ..haplak_consensus::Timing::default() },
        compaction: CompactionConfig { keep_slots: 10, keep_minutes: 0, segment_bytes: 4096, ..CompactionConfig::default() },
        secret: Some(haplak_consensus::TEST_SECRET.into()),
        ..haplak_consensus::NodeConfig::default()
    })
    .unwrap()
}

fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn dump(db: &Database) -> Vec<u8> {
    let mut out = Vec::new();
    db.dump(&mut out).unwrap();
    out
}

/// Waits until every database has applied the same slots, then checks their dumps (and so
/// their full-state hashes) are identical.
fn agree(dbs: &[&Database]) {
    let target = dbs.iter().map(|d| d.node().status().known_decided()).max().unwrap();
    for d in dbs {
        d.wait_applied(target, Duration::from_secs(30)).unwrap();
    }
    let first = dump(dbs[0]);
    for (i, d) in dbs.iter().enumerate().skip(1) {
        assert!(dump(d) == first, "database {i} differs from database 0 at slot {target}");
    }
}

/// Adds `pence` to account `id`'s balance, on `db`.
fn pay(db: &Database, id: u64, pence: i64) {
    db.write(|tx| {
        let mut a = tx.get::<Account, _>(&id)?.unwrap_or(Account { id, balance_pence: 0 });
        a.balance_pence += pence;
        tx.put(a)?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn a_node_left_behind_the_compacted_log_installs_a_snapshot() {
    let dir = temp_dir("compaction");
    let peers: Vec<Peer> = (0..3).map(|i| Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    let mut dbs: Vec<Database> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..3u16).map(|i| s.spawn({ let (dir, peers) = (dir.clone(), peers.clone()); move || Database::open(node(&dir, i, &peers), models(), config(&dir, i)).unwrap() })).collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for id in 0..10 {
        pay(&dbs[0], id, 100);
    }
    agree(&[&dbs[0], &dbs[1], &dbs[2]]);

    // Node 2 stops; the others write on, and compact their logs past it.
    let n2 = dbs.pop().unwrap();
    let left_at = n2.applied().0;
    n2.shutdown().unwrap();
    for k in 0..150u64 {
        pay(&dbs[(k % 2) as usize], k % 10, 1);
    }
    for db in &dbs {
        eventually("the log is compacted past node 2", || db.node().status().snapshot().log_base > left_at);
    }

    // Restarted, node 2 finds the log compacted past its database, and installs a snapshot.
    // (Opening catches up only as far as the node knew the log to be decided when it began, which
    // may be before it has heard from its peers, so the snapshot can arrive just after.)
    let n2 = Database::open(node(&dir, 2, &peers), models(), config(&dir, 2)).unwrap();
    eventually("node 2 installed a snapshot", || n2.node().status().snapshot().snapshots_installed >= 1);
    eventually("node 2 applied past where it stopped", || n2.applied().0 > left_at);
    pay(&n2, 3, 1_000);
    agree(&[&dbs[0], &dbs[1], &n2]);
    let total: i64 = n2.read(haplak_db::Freshness::Local, |tx| Ok((0..10).map(|id| tx.get::<Account, _>(&id).unwrap().unwrap().balance_pence).sum())).unwrap();
    assert_eq!(total, 10 * 100 + 150 + 1_000);

    // Its database file deleted, node 2 rebuilds it from a snapshot and the retained log.
    n2.shutdown().unwrap();
    for k in 0..40u64 {
        pay(&dbs[(k % 2) as usize], k % 10, 1);
    }
    std::fs::remove_file(dir.join("n2.redb")).unwrap();
    let n2 = Database::open(node(&dir, 2, &peers), models(), config(&dir, 2)).unwrap();
    eventually("the deleted file was rebuilt from a snapshot", || n2.node().status().snapshot().snapshots_installed >= 1);
    agree(&[&dbs[0], &dbs[1], &n2]);

    n2.shutdown().unwrap();
    for db in dbs {
        db.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn large_commands_compact_by_bytes() {
    let dir = temp_dir("compaction-bytes");
    let peers = vec![Peer::new(0, ([127, 0, 0, 1], free_port()).into())];
    // Never by slots: only once the log has grown by 64 KiB.
    let config = DbConfig { compact_every_slots: 0, compact_every_bytes: 64 << 10, ..config(&dir, 0) };
    let db = Database::open(node(&dir, 0, &peers), models(), config).unwrap();
    // Each write is a few hundred bytes of log, so 300 of them pass 64 KiB.
    for k in 0..100u64 {
        db.write(|tx| tx.put(Account { id: k, balance_pence: k as i64 })).unwrap();
    }
    let before = db.node().status().snapshot().log_base;
    for k in 0..200u64 {
        pay(&db, k % 5, 1);
    }
    eventually("the log is compacted by bytes", || db.node().status().snapshot().log_base > before);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
