//! Benchmarks for haplak-db's typed API (`db.write`, `db.read`), on haplak-consensus nodes in this
//! process:
//!
//! - **write latency:** one writer, one new row per transaction, waiting for each;
//! - **throughput:** several writers at once, each writing its own rows;
//! - **local read latency:** a snapshot and one point read;
//! - **replay:** a fresh database file on a node with a long log, until it has caught up.
//!
//! ```text
//! cargo run --release -p haplak-db --example db-bench -- --nodes 3
//! ```
//!
//! The plan's provisional targets (3 nodes, localhost, haplak-consensus's fsync off): write latency
//! median under 5 ms, apply throughput over 10 000 transactions a second, replay over
//! 50 000 a second, a local read under 50 µs.

use clap::Parser;
use haplak_db::{Database, DbConfig, Freshness, Models};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Parser)]
struct Args {
    /// Nodes in the cluster (1, 3 or 5), all in this process.
    #[arg(long, default_value_t = 3)]
    nodes: u16,
    /// Writes in the latency test.
    #[arg(long, default_value_t = 1_000)]
    writes: u64,
    /// Concurrent writers in the throughput test.
    #[arg(long, default_value_t = 32)]
    writers: u64,
    /// Writes per writer in the throughput test.
    #[arg(long, default_value_t = 500)]
    per_writer: u64,
    /// Where to put the nodes' data [default: a new temporary directory].
    #[arg(long)]
    dir: Option<std::path::PathBuf>,
}

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize)]
struct Row {
    #[primary_key]
    k: u64,
    payload: String,
}

fn models() -> Models {
    Models::new().define::<Row>().unwrap()
}

fn free_port() -> u16 {
    loop {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = udp.local_addr().unwrap().port();
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// Writes row `k` (a new row, so it never conflicts) with the typed API, and waits until
/// it is committed and applied here.
fn write(db: &Database, k: u64) -> Duration {
    let start = Instant::now();
    db.write(|tx| tx.insert(Row { k, payload: "0123456789abcdef0123456789abcdef".into() })).expect("committed");
    start.elapsed()
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    sorted[((sorted.len() - 1) as f64 * p) as usize]
}

fn main() {
    let args = Args::parse();
    let dir = args.dir.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("haplak-db-bench-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir);
    let peers: Vec<haplak_consensus::Peer> = (0..args.nodes).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    // Opening records the schema, which needs a quorum, so the nodes open at once (as
    // separate processes would), not one after another.
    let dbs: Vec<Arc<Database>> = std::thread::scope(|s| {
        let opening: Vec<_> = (0..args.nodes)
            .map(|i| {
                let (dir, peers) = (&dir, peers.clone());
                s.spawn(move || {
                    let node = haplak_consensus::spawn(haplak_consensus::NodeConfig {
                        id: i,
                        peers,
                        data_dir: Some(dir.join(format!("n{i}"))),
                        quiet: true,
                        secret: Some(haplak_consensus::TEST_SECRET.into()),
                        ..haplak_consensus::NodeConfig::default()
                    })
                    .unwrap();
                    let config = DbConfig { path: dir.join(format!("n{i}.redb")), ..DbConfig::default() };
                    Arc::new(Database::open(node, models(), config).unwrap())
                })
            })
            .collect();
        opening.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let db = &dbs[0];
    println!("haplak-db bench: {} node(s), localhost, fsync off, data in {}", args.nodes, dir.display());
    // Warm up (and let the nodes find each other).
    for k in 0..50 {
        write(db, 10_000_000 + k);
    }

    // Write latency.
    let mut lat: Vec<Duration> = (0..args.writes).map(|k| write(db, k)).collect();
    lat.sort();
    println!(
        "write latency:     median {:?}, p99 {:?}, max {:?} ({} sequential writes)",
        percentile(&lat, 0.5),
        percentile(&lat, 0.99),
        lat.last().unwrap(),
        lat.len()
    );

    // Throughput.
    let start = Instant::now();
    std::thread::scope(|s| {
        for w in 0..args.writers {
            let db = db.clone();
            let n = args.per_writer;
            s.spawn(move || {
                for i in 0..n {
                    let k = 1_000_000 + w * 100_000 + i;
                    write(&db, k);
                }
            });
        }
    });
    let total = args.writers * args.per_writer;
    let secs = start.elapsed().as_secs_f64();
    println!("throughput:        {:.0} transactions/s ({total} by {} writers in {secs:.2} s)", total as f64 / secs, args.writers);

    // Local reads.
    let mut reads = Vec::new();
    for k in 0..args.writes {
        let start = Instant::now();
        assert!(db.read(Freshness::Local, |tx| tx.get::<Row, _>(&k)).unwrap().is_some());
        reads.push(start.elapsed());
    }
    reads.sort();
    println!("local read:        median {:?}, p99 {:?} (db.read, one get)", percentile(&reads, 0.5), percentile(&reads, 0.99));

    // Replay: a fresh database on node 0, following its whole log.
    let mut dbs = dbs;
    let first = Arc::try_unwrap(dbs.remove(0)).ok().expect("no other users");
    let node = first.close().unwrap();
    let len = node.entries().len() as u64;
    let commands: u64 = node.entries().iter().map(|e| e.cmds.len() as u64).sum();
    let start = Instant::now();
    let fresh = Database::open(node, models(), DbConfig { path: dir.join("replay.redb"), ..DbConfig::default() }).unwrap();
    fresh.wait_applied(len, Duration::from_secs(600)).unwrap();
    let secs = start.elapsed().as_secs_f64();
    println!("replay:            {:.0} transactions/s ({commands} in {len} slots, {secs:.2} s)", commands as f64 / secs);

    fresh.shutdown().unwrap();
    for db in dbs {
        Arc::try_unwrap(db).ok().expect("no other users").shutdown().unwrap();
    }
    if args.dir.is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}
