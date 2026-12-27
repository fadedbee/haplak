//! The billion-row benchmark: a three-node cluster, each node a
//! process of its own, bulk-loaded with `--rows` rows of about 300 bytes with two secondary
//! indexes, then timed starting in each of these cases:
//!
//! | Case | What is done |
//! |---|---|
//! | clean | node 1 is stopped cleanly and started again |
//! | crash | node 1 is killed (`SIGKILL`) and started again |
//! | power | every node is killed at once, and all are started again |
//! | outage | node 2 is stopped, `--outage-rows` more rows are written, and it is started again |
//! | new | node 2's data is deleted (all but its incarnation counter) and it is started again (a snapshot, once the others have compacted their logs) |
//!
//! Each node reports when its database has opened (caught up with what the cluster had
//! decided when it began), and at the end its peak memory (`VmHWM`) and its files' sizes.
//! Once every node has stopped, the three databases are checked to be at the same slot with
//! the same contents; the run exits with an error if they aren't.
//! The results are printed, and written to `<dir>/results.json`.
//!
//! **It is not run by `cargo test`, and must not be run at full size in the development VM**
//! (it has only a few GB of disk): a human runs it on hardware of the plan's size. In the VM,
//! run it at a few hundred thousand rows at most, to check that it works:
//!
//! ```text
//! cargo run --release -p haplak-db --example billion -- run --dir /tmp/billion --rows 200000 \
//!     --keep-minutes 0 --keep-slots 10 --compact-every-slots 20
//! ```
//!
//! At full size (allow a day; the disk needs about 3 KB a row on each node's filesystem):
//!
//! ```text
//! cargo run --release -p haplak-db --example billion -- run --dir /data/billion --rows 1000000000 \
//!     --cache-bytes 150000000000 --writers 32
//! ```
//!
//! The data directory is refused if its filesystem has too little free space for the rows
//! asked (an estimate; `--force` skips the check).

use clap::{Args, Parser, Subcommand};
use haplak_db::{Database, DbConfig, Models};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A row of about 300 bytes, with two secondary indexes.
#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Row {
    #[primary_key]
    id: u64,
    #[index]
    group: u64,
    #[index]
    tag: u32,
    text: String,
}

fn row(id: u64) -> Row {
    // Deterministic filler, a little different for every row.
    let text: String = (0..240).map(|k| (b'a' + ((id.wrapping_mul(31).wrapping_add(k)) % 26) as u8) as char).collect();
    Row { id, group: id / 1000, tag: (id % 997) as u32, text }
}

#[derive(Parser)]
#[command(about = "The billion-row benchmark: see the source's documentation")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the benchmark: three node processes, loaded and restarted in each case.
    Run(RunArgs),
    /// One node (started by `run`): prints `ready`, `loaded` and `done` lines; stops cleanly
    /// when its standard input closes.
    Node(NodeArgs),
}

/// The settings every node shares.
#[derive(Args, Clone, Debug, Serialize, Deserialize)]
struct Shared {
    /// The benchmark's directory: each node's data goes in `n<i>/` and `n<i>.redb`.
    #[arg(long)]
    dir: PathBuf,
    /// The first of the three nodes' peer ports.
    #[arg(long, default_value_t = 7600)]
    base_port: u16,
    /// redb's page cache, per node.
    #[arg(long, default_value_t = haplak_db::DEFAULT_CACHE_BYTES)]
    cache_bytes: u64,
    /// The log kept below a compaction, in minutes (haplak-consensus's `keep_minutes`; 60 in
    /// production; 0 lets a short run compact, so `new` installs a snapshot).
    #[arg(long, default_value_t = 60)]
    keep_minutes: u64,
    /// Slots kept below a compaction (haplak-consensus's `keep_slots`).
    #[arg(long, default_value_t = haplak_consensus::config::DEFAULT_KEEP_SLOTS)]
    keep_slots: u64,
    /// Compaction every this many slots (haplak-db's `compact_every_slots`).
    #[arg(long, default_value_t = 100_000)]
    compact_every_slots: u64,
}

#[derive(Args, Debug)]
struct RunArgs {
    #[command(flatten)]
    shared: Shared,
    /// Rows to load.
    #[arg(long)]
    rows: u64,
    /// Rows written while node 2 is down, in the outage case [default: 1% of `rows`, at
    /// least 1000].
    #[arg(long)]
    outage_rows: Option<u64>,
    /// Concurrent writers while loading.
    #[arg(long, default_value_t = 8)]
    writers: u64,
    /// Rows per transaction (one haplak-consensus command, at most 1 MiB).
    #[arg(long, default_value_t = 1_000)]
    per_txn: u64,
    /// Skip the free-space check.
    #[arg(long)]
    force: bool,
}

#[derive(Args, Debug)]
struct NodeArgs {
    #[command(flatten)]
    shared: Shared,
    #[arg(long)]
    id: u16,
    /// Rows `from..to` to load once open (`from:to`), with this many writers and rows per
    /// transaction.
    #[arg(long)]
    load: Option<String>,
    #[arg(long, default_value_t = 8)]
    writers: u64,
    #[arg(long, default_value_t = 1_000)]
    per_txn: u64,
}

fn main() {
    match Cli::parse().cmd {
        Cmd::Run(a) => run(a),
        Cmd::Node(a) => node(a),
    }
}

// ---------------------------------------------------------------------------------------
// A node.

fn node(a: NodeArgs) {
    let s = &a.shared;
    let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], s.base_port + i).into())).collect();
    let started = Instant::now();
    let node = haplak_consensus::spawn(haplak_consensus::NodeConfig {
        id: a.id,
        peers,
        data_dir: Some(s.dir.join(format!("n{}", a.id))),
        quiet: true,
        compaction: haplak_consensus::CompactionConfig { keep_minutes: s.keep_minutes, keep_slots: s.keep_slots, ..haplak_consensus::CompactionConfig::default() },
        ..haplak_consensus::NodeConfig::default()
    })
    .expect("the node starts");
    let config = DbConfig {
        path: s.dir.join(format!("n{}.redb", a.id)),
        cache_bytes: s.cache_bytes,
        compact_every_slots: s.compact_every_slots,
        open_timeout_ms: 600_000,
        write_timeout_ms: 600_000,
        max_retries: 1_000,
        ..DbConfig::default()
    };
    let db = Arc::new(Database::open(node, Models::new().define::<Row>().expect("the model"), config).expect("the database opens"));
    println!("ready {} {}", started.elapsed().as_millis(), db.applied().0);
    if let Some(range) = &a.load {
        let (from, to) = range.split_once(':').and_then(|(f, t)| Some((f.parse::<u64>().ok()?, t.parse::<u64>().ok()?))).expect("--load from:to");
        let t = Instant::now();
        load(&db, from, to, a.writers, a.per_txn);
        println!("loaded {} {}", to - from, t.elapsed().as_millis());
    }
    // Until told to stop (standard input closes), or killed.
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
    let db = Arc::try_unwrap(db).ok().expect("the only handle");
    db.shutdown().expect("a clean stop");
    println!("done");
}

/// Writes rows `from..to`, `writers` at once, `per_txn` to a transaction (blind writes, so
/// they never conflict).
fn load(db: &Arc<Database>, from: u64, to: u64, writers: u64, per_txn: u64) {
    let next = Arc::new(AtomicU64::new(from));
    let report = Arc::new(AtomicU64::new(0));
    std::thread::scope(|scope| {
        for _ in 0..writers.max(1) {
            let (db, next, report) = (db.clone(), next.clone(), report.clone());
            scope.spawn(move || loop {
                let start = next.fetch_add(per_txn, Ordering::Relaxed);
                if start >= to {
                    return;
                }
                let end = (start + per_txn).min(to);
                db.write(|tx| {
                    for id in start..end {
                        tx.put(row(id))?;
                    }
                    Ok(())
                })
                .expect("a load transaction commits");
                let done = report.fetch_add(end - start, Ordering::Relaxed) + (end - start);
                if done / 1_000_000 != (done - (end - start)) / 1_000_000 {
                    println!("progress {done}");
                }
            });
        }
    });
}

// ---------------------------------------------------------------------------------------
// The run.

/// A running node process, and its output lines (`(node, line)`, all nodes' on one channel).
struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
}

struct Cluster {
    exe: PathBuf,
    shared: Shared,
    procs: Vec<Option<Proc>>,
    /// Lines, as (node, process generation, line).
    tx: Sender<(u16, u64, String)>,
    rx: Receiver<(u16, u64, String)>,
    /// Each node's current process generation: lines from an earlier one are stale.
    gens: Vec<u64>,
    /// `ready`, `loaded` and `done` lines that came while waiting for another.
    early: Vec<(u16, String)>,
}

impl Cluster {
    fn start(&mut self, id: u16, extra: &[String]) {
        let s = &self.shared;
        let mut cmd = Command::new(&self.exe);
        cmd.arg("node").arg("--id").arg(id.to_string()).arg("--dir").arg(&s.dir);
        cmd.args(["--base-port", &s.base_port.to_string(), "--cache-bytes", &s.cache_bytes.to_string()]);
        cmd.args(["--keep-minutes", &s.keep_minutes.to_string(), "--keep-slots", &s.keep_slots.to_string()]);
        cmd.args(["--compact-every-slots", &s.compact_every_slots.to_string()]);
        cmd.args(extra);
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().expect("a node process starts");
        let out = child.stdout.take().expect("piped");
        let tx = self.tx.clone();
        self.gens[id as usize] += 1;
        let generation = self.gens[id as usize];
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send((id, generation, line));
            }
            let _ = tx.send((id, generation, "exited".into()));
        });
        let stdin = child.stdin.take();
        self.procs[id as usize] = Some(Proc { child, stdin });
    }

    /// Waits for a line from node `id` starting with `what` (one that came earlier counts;
    /// progress lines are printed); returns the rest of it.
    fn expect(&mut self, id: u16, what: &str, within: Duration) -> String {
        if let Some(k) = self.early.iter().position(|(n, l)| *n == id && l.starts_with(what)) {
            let (_, line) = self.early.remove(k);
            return line[what.len()..].trim().to_string();
        }
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok((n, generation, _)) if generation != self.gens[n as usize] => {}
                Ok((n, _, line)) if n == id && line.starts_with(what) => return line[what.len()..].trim().to_string(),
                Ok((n, _, line)) if line == "exited" => panic!("node {n} exited unexpectedly (waiting for node {id}'s {what:?})"),
                Ok((n, _, line)) if ["ready", "loaded", "done"].iter().any(|w| line.starts_with(w)) => self.early.push((n, line)),
                Ok((n, _, line)) => println!("  n{n}: {line}"),
                Err(RecvTimeoutError::Timeout) => panic!("node {id}: no {what:?} within {within:?}"),
                Err(RecvTimeoutError::Disconnected) => unreachable!("the cluster holds a sender"),
            }
        }
    }

    /// Stops node `id` cleanly (its standard input closes), and waits for it.
    fn stop(&mut self, id: u16) {
        self.early.retain(|(n, _)| *n != id);
        // Its lines, its `exited` included, are stale from now on.
        self.gens[id as usize] += 1;
        let mut p = self.procs[id as usize].take().expect("running");
        drop(p.stdin.take());
        let status = p.child.wait().expect("waits");
        assert!(status.success(), "node {id} stopped cleanly");
    }

    /// Kills node `id` (`SIGKILL`: a crash, or a power cut as far as the process can tell).
    fn kill(&mut self, id: u16) {
        self.early.retain(|(n, _)| *n != id);
        // Its lines, its `exited` included, are stale from now on.
        self.gens[id as usize] += 1;
        let mut p = self.procs[id as usize].take().expect("running");
        let _ = p.child.kill();
        let _ = p.child.wait();
    }

    /// Node `id`'s peak memory, in bytes, from `/proc` (while it runs).
    fn peak_memory(&self, id: u16) -> Option<u64> {
        let p = self.procs[id as usize].as_ref()?;
        let status = std::fs::read_to_string(format!("/proc/{}/status", p.child.id())).ok()?;
        let kb: u64 = status.lines().find(|l| l.starts_with("VmHWM:"))?.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }

    /// Starts node `id` and times it until its database has opened.
    fn timed_start(&mut self, id: u16) -> u64 {
        let t = Instant::now();
        self.start(id, &[]);
        self.expect(id, "ready", Duration::from_secs(24 * 3600));
        t.elapsed().as_millis() as u64
    }
}

fn dir_bytes(path: &Path) -> u64 {
    match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => std::fs::read_dir(path).map(|rd| rd.filter_map(Result::ok).map(|e| dir_bytes(&e.path())).sum()).unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

/// What the run measured, written to `results.json`.
#[derive(Serialize)]
struct Results {
    rows: u64,
    load_ms: u64,
    rows_per_second: u64,
    /// Start-up times, in ms, by case.
    clean_ms: u64,
    crash_ms: u64,
    power_ms: u64,
    outage_ms: u64,
    outage_rows: u64,
    new_ms: u64,
    /// Whether the new node installed a snapshot (else it replayed the log).
    new_installed_snapshot: bool,
    /// Per node: peak memory and the bytes of its database file and its haplak-consensus directory.
    peak_memory: Vec<Option<u64>>,
    db_bytes: Vec<u64>,
    node_dir_bytes: Vec<u64>,
    /// Whether, once all were stopped, the three databases were at the same slot with the same
    /// contents (haplak-db's `verify`, as `run.sh` uses): a node that started but diverged would
    /// pass the timings, not this.
    agree: bool,
    /// `verify`'s report: each file's slot and state hash.
    agreement: String,
}

/// Bytes a row takes on disk, over the three nodes, as estimated for the free-space check:
/// each node's database file and log, a snapshot dump, and room for redb's free pages.
const BYTES_PER_ROW: u64 = 3 * 1_000;

fn run(a: RunArgs) {
    let s = a.shared.clone();
    std::fs::create_dir_all(&s.dir).expect("the benchmark's directory");
    let need = a.rows.saturating_mul(BYTES_PER_ROW);
    let free = haplak_consensus::disk::free_bytes(&s.dir).expect("the free space");
    if free < need && !a.force {
        eprintln!(
            "{} has {:.1} GB free; {} rows need about {:.1} GB. Run this on hardware of the plan's size (see the source), or pass --force.",
            s.dir.display(),
            free as f64 / 1e9,
            a.rows,
            need as f64 / 1e9
        );
        std::process::exit(2);
    }
    for i in 0..3 {
        let _ = std::fs::remove_dir_all(s.dir.join(format!("n{i}")));
        let _ = std::fs::remove_file(s.dir.join(format!("n{i}.redb")));
    }
    let (tx, rx) = channel();
    let exe = std::env::current_exe().expect("this program");
    let mut c = Cluster { exe, shared: s.clone(), procs: vec![None, None, None], tx, rx, gens: vec![0; 3], early: Vec::new() };
    let w = ["--writers".to_string(), a.writers.to_string(), "--per-txn".into(), a.per_txn.to_string()];

    println!("starting three nodes in {}", s.dir.display());
    c.start(1, &[]);
    c.start(2, &[]);
    c.start(0, &[["--load".to_string(), format!("0:{}", a.rows)].as_slice(), &w].concat());
    for i in 0..3 {
        c.expect(i, "ready", Duration::from_secs(600));
    }
    let loaded = c.expect(0, "loaded", Duration::from_secs(30 * 24 * 3600));
    let load_ms: u64 = loaded.split_whitespace().nth(1).and_then(|t| t.parse().ok()).unwrap_or(0);
    println!("loaded {} rows in {:.1} s", a.rows, load_ms as f64 / 1000.0);

    // The cases.
    c.stop(1);
    let clean_ms = c.timed_start(1);
    println!("clean stop and start: {clean_ms} ms");
    c.kill(1);
    let crash_ms = c.timed_start(1);
    println!("crash and restart: {crash_ms} ms");
    for i in 0..3 {
        c.kill(i);
    }
    let t = Instant::now();
    for i in 0..3 {
        c.start(i, &[]);
    }
    for i in 0..3 {
        c.expect(i, "ready", Duration::from_secs(24 * 3600));
    }
    let power_ms = t.elapsed().as_millis() as u64;
    println!("every node killed at once, then all started: {power_ms} ms");

    let outage_rows = a.outage_rows.unwrap_or((a.rows / 100).max(1_000));
    c.stop(2);
    c.stop(0);
    c.start(0, &[["--load".to_string(), format!("{}:{}", a.rows, a.rows + outage_rows)].as_slice(), &w].concat());
    c.expect(0, "ready", Duration::from_secs(3600));
    c.expect(0, "loaded", Duration::from_secs(30 * 24 * 3600));
    let outage_ms = c.timed_start(2);
    println!("an outage while {outage_rows} rows were written: {outage_ms} ms");

    // Everything but its incarnation counter (which a rebuilt node keeps, as a restored
    // one does: peers refuse frames from an incarnation they have seen pass).
    c.stop(2);
    let inc = std::fs::read(s.dir.join("n2/incarnation.json")).expect("node 2's incarnation");
    let _ = std::fs::remove_dir_all(s.dir.join("n2"));
    let _ = std::fs::remove_file(s.dir.join("n2.redb"));
    std::fs::create_dir_all(s.dir.join("n2")).and_then(|()| std::fs::write(s.dir.join("n2/incarnation.json"), inc)).expect("node 2's directory");
    let new_ms = c.timed_start(2);
    // A snapshot leaves the new node's log starting above slot 0.
    let new_installed_snapshot = std::fs::read(s.dir.join("n2/base.json")).is_ok();
    println!("a new node: {new_ms} ms ({})", if new_installed_snapshot { "installed a snapshot" } else { "replayed the log" });

    let peak_memory: Vec<Option<u64>> = (0..3).map(|i| c.peak_memory(i)).collect();
    for i in 0..3 {
        c.stop(i);
    }
    // Every case over, every node stopped: do the three databases agree?
    let files: Vec<PathBuf> = (0..3).map(|i| s.dir.join(format!("n{i}.redb"))).collect();
    let verified = haplak_db::verify::verify(&files).expect("the databases can be read");
    println!("{}", verified.report());
    let results = Results {
        rows: a.rows,
        load_ms,
        rows_per_second: (a.rows * 1000).checked_div(load_ms).unwrap_or(0),
        clean_ms,
        crash_ms,
        power_ms,
        outage_ms,
        outage_rows,
        new_ms,
        new_installed_snapshot,
        peak_memory,
        db_bytes: (0..3).map(|i| dir_bytes(&s.dir.join(format!("n{i}.redb")))).collect(),
        node_dir_bytes: (0..3).map(|i| dir_bytes(&s.dir.join(format!("n{i}")))).collect(),
        agree: verified.agree(),
        agreement: verified.report(),
    };
    let json = serde_json::to_string_pretty(&results).expect("results serialise");
    std::fs::File::create(s.dir.join("results.json")).and_then(|mut f| f.write_all(json.as_bytes())).expect("results.json");
    println!("{json}");
    if !results.agree {
        eprintln!("billion: the databases DIFFER (see results.json)");
        std::process::exit(1);
    }
}
