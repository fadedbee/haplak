//! Blob fields on a three-node cluster: an upload streams from any node, a blob no row names
//! any more is swept away on every node, and async code uploads and reads; and a value
//! written over leaves every node's log once it is compacted.

mod common;

use common::{free_port, temp_dir};
use haplak_consensus::ItemState;
use haplak_db::{Blob, Database, DbConfig, Freshness, Models};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Patient {
    #[primary_key]
    id: u32,
    phone: String,
}

#[haplak_db::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Document {
    #[primary_key]
    id: u32,
    #[blob]
    file: Blob,
}

fn models() -> Models {
    Models::new().define::<Patient>().unwrap().define::<Document>().unwrap()
}

/// Three nodes on free ports, each with `node` changing its config and `db` its database's;
/// tests run in parallel, so a port found free may be taken before its node binds it, and
/// then the cluster starts again on others.
fn cluster(name: &str, node: impl Fn(&mut haplak_consensus::NodeConfig) + Sync, db: impl Fn(&mut DbConfig) + Sync) -> (PathBuf, Vec<Database>) {
    let dir = temp_dir(name);
    for _ in 0..10 {
        let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
        let spawned: Vec<_> = (0..3u16)
            .map(|i| {
                let mut cfg = haplak_consensus::NodeConfig { id: i, peers: peers.clone(), data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..Default::default() };
                node(&mut cfg);
                haplak_consensus::spawn(cfg)
            })
            .collect();
        if !spawned.iter().all(Result::is_ok) {
            for n in spawned.into_iter().flatten() {
                let _ = n.shutdown();
            }
            continue;
        }
        let dbs = std::thread::scope(|s| {
            let handles: Vec<_> = spawned
                .into_iter()
                .enumerate()
                .map(|(i, n)| {
                    let (dir, db) = (dir.clone(), &db);
                    s.spawn(move || {
                        let mut config = DbConfig { path: dir.join(format!("n{i}.redb")), max_retries: 1_000, write_timeout_ms: 60_000, ..DbConfig::default() };
                        db(&mut config);
                        Database::open(n.unwrap(), models(), config).unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
        });
        return (dir, dbs);
    }
    panic!("no free ports")
}

fn shutdown(dir: PathBuf, dbs: Vec<Database>) {
    for db in dbs {
        db.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Waits until every node has applied `slot`.
fn everywhere(dbs: &[Database], slot: u64) {
    for db in dbs {
        db.read(Freshness::AtLeast(slot), |_| Ok(())).unwrap();
    }
}

/// Runs a sweep of every node's blobs, and waits for it to finish.
fn sweep(dbs: &[Database]) {
    for db in dbs {
        let swept = db.node().blobs().counts().sweeps;
        db.node().sweep_blobs_now();
        let deadline = Instant::now() + Duration::from_secs(30);
        while db.node().blobs().counts().sweeps <= swept {
            assert!(Instant::now() < deadline, "a sweep finishes");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Files under `dir` holding `needle`, but for the database files (whose unused pages may
/// keep old values until they're reused: the stated limit).
fn files_containing(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if p.extension().is_none_or(|x| x != "redb") && std::fs::read(&p).is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle.as_bytes())) {
                found.push(p);
            }
        }
    }
    found
}

#[test]
fn an_upload_streams_from_another_node_and_goes_once_no_row_names_it() {
    let (dir, dbs) = cluster("blob-file", |n| n.blobs.orphan_grace_minutes = 0, |_| {});
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let file = dbs[1].upload(&data[..]).unwrap();
    assert_eq!(file.len(), data.len() as u64);
    let done = dbs[1].write(|tx| tx.insert(Document { id: 1, file: file.clone() })).unwrap();
    everywhere(&dbs, done.slot);

    let d: Document = dbs[0].read(Freshness::AtLeast(done.slot), |tx| tx.get(&1)).unwrap().unwrap();
    let (len, mut f) = dbs[0].open_blob(&d.file).unwrap();
    let mut got = Vec::new();
    f.read_to_end(&mut got).unwrap();
    assert_eq!((len, got == data), (data.len() as u64, true));
    // Writing the row again (read back, so no longer new) names nothing more.
    dbs[2].write(|tx| tx.upsert(d.clone()).map(|_| ())).unwrap();

    // Replaced by another file: the sweep deletes the first on every node.
    let other = dbs[0].upload(&b"another"[..]).unwrap();
    let done = dbs[2].write(|tx| tx.update(Document { id: 1, file: other.clone() }).map(|_| ())).unwrap();
    everywhere(&dbs, done.slot);
    sweep(&dbs);
    for db in &dbs {
        assert_ne!(db.node().blobs().state(&file.commitment()), ItemState::Present, "no row names it");
        assert_eq!(db.node().blobs().state(&other.commitment()), ItemState::Present, "the row's blob stays");
    }
    // Removed with its row.
    let done = dbs[1].write(|tx| tx.delete::<Document, _>(&1).map(|_| ())).unwrap();
    everywhere(&dbs, done.slot);
    sweep(&dbs);
    for db in &dbs {
        assert_ne!(db.node().blobs().state(&other.commitment()), ItemState::Present);
        assert!(db.node().blobs().counts().orphans_deleted >= 1);
    }
    shutdown(dir, dbs);
}

#[test]
fn a_file_is_uploaded_and_read_back_from_async_code() {
    let (dir, dbs) = cluster("blob-async", |_| {}, |_| {});
    let dbs: Vec<std::sync::Arc<Database>> = dbs.into_iter().map(std::sync::Arc::new).collect();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let file = dbs[0].upload_async(std::io::Cursor::new(b"a picture".to_vec())).await.unwrap();
        let doc = Document { id: 9, file };
        dbs[0].write_async(move |tx| tx.insert(doc.clone())).await.unwrap();
        // Read on another node, which holds the file too.
        let read = dbs[2].read_async(Freshness::Latest, |tx| tx.get::<Document, _>(&9u32)).await.unwrap().unwrap();
        assert_eq!(dbs[2].read_blob_async(read.file).await.unwrap(), b"a picture");
    });
    for db in dbs {
        std::sync::Arc::try_unwrap(db).ok().unwrap().shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// With no tail kept and segments closed at once, a value written over is gone from every
/// node's log and WAL once the log is compacted (the database files aside).
#[test]
fn a_value_written_over_leaves_every_nodes_log() {
    let (dir, dbs) = cluster(
        "blob-retention",
        |n| {
            n.compaction.keep_slots = 0;
            n.compaction.keep_minutes = 0;
            n.compaction.keep_max_minutes = 0;
            n.compaction.segment_max_minutes = 0;
        },
        |db| db.compact_every_slots = 1,
    );
    let secret = "0100-SECRET-NUMBER";
    dbs[0].write(|tx| tx.insert(Patient { id: 1, phone: secret.into() })).unwrap();
    assert!(!files_containing(&dir, secret).is_empty(), "the log holds it at first");
    let done = dbs[1].write(|tx| tx.update(Patient { id: 1, phone: "0200".into() }).map(|_| ())).unwrap();
    everywhere(&dbs, done.slot);
    // Once idle, the nodes agree on their digests, and compact.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !files_containing(&dir, secret).is_empty() {
        assert!(Instant::now() < deadline, "still held: {:?}", files_containing(&dir, secret));
        std::thread::sleep(Duration::from_millis(100));
    }
    let now: Patient = dbs[2].read(Freshness::Latest, |tx| tx.get(&1)).unwrap().unwrap();
    assert_eq!(now.phone, "0200");
    shutdown(dir, dbs);
}
