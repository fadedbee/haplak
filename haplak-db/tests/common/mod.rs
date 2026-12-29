//! Shared by the integration tests: a small schema, random transaction programs, a seeded
//! generator, and single-node haplak-consensus clusters in temporary directories.
#![allow(dead_code)]

use haplak_db::pure::memstore::MemStore;
use haplak_db::pure::store::Snapshot;
use haplak_db::{apply, Envelope, Stamps, IndexKey, KeyRange, Outcome, Schema, ToKey, RawTx, RawTxError, Value};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const ITEM: u32 = 1;
pub const USER: u32 = 2;
/// Rows holding only when they were written: an agreed time, with an index.
pub const EVENT: u32 = 3;
/// Slot times in these tests start here (an agreed time is from 2001 or later).
pub const EPOCH_MS: u64 = 1_700_000_000_000;

/// Items' `n` is summed over the table (`n`) and by tag (`n_by_tag`).
pub fn schema() -> Schema {
    Schema::new()
        .model(ITEM, "Item", 1, &[("tag", false)])
        .model(USER, "User", 1, &[("email", true)])
        .model(EVENT, "Event", 1, &[("at", false)])
        .sum(ITEM, "n", None)
        .sum(ITEM, "n_by_tag", Some("tag"))
}

/// The item sums' names, with the group each total of `n_by_tag` may have.
pub const ITEM_SUMS: [&str; 2] = ["n", "n_by_tag"];

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Item {
    pub n: i64,
    pub tag: u8,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct User {
    pub email: u8,
}

#[derive(Clone, Copy, Debug)]
pub enum Op {
    Incr(u32),
    Copy(u32, u32),
    CountTag(u8, u32),
    /// Counts the items, or those with a tag, without reading them; writes the number.
    Count(Option<u8>, u32),
    Sum(u32),
    Delete(u32),
    Insert(u32, u8),
    Blind(u32, i64),
    SetEmail(u32, u8),
    /// Writes an event, whose time is filled in on commit.
    Happen(u32),
}

/// A tiny deterministic generator (splitmix64), so every seed replays exactly.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    pub fn op(&mut self) -> Op {
        let k = |r: &mut Rng| r.below(6) as u32;
        match self.below(11) {
            0 => Op::Incr(k(self)),
            1 => Op::Copy(k(self), k(self)),
            2 => Op::CountTag(self.below(3) as u8, k(self)),
            3 => Op::Sum(k(self)),
            4 => Op::Delete(k(self)),
            5 => Op::Insert(k(self), self.below(3) as u8),
            6 => Op::Blind(k(self), self.below(100) as i64),
            7 => Op::SetEmail(self.below(4) as u32, self.below(4) as u8),
            8 => Op::Count(None, k(self)),
            9 => Op::Count(Some(self.below(3) as u8), k(self)),
            _ => Op::Happen(k(self)),
        }
    }
}

pub fn item_value(i: Item) -> (Value, Vec<IndexKey>) {
    (Value::Json(serde_json::to_string(&i).unwrap()), vec![IndexKey { index: "tag".into(), key: i.tag.to_key() }])
}

pub fn read_item<S: Snapshot>(t: &mut RawTx<S>, k: u32) -> Option<Item> {
    let row = t.get(ITEM, &k.to_key())?;
    let Value::Json(s) = row.value else { panic!("items are JSON") };
    Some(serde_json::from_str(&s).unwrap())
}

/// Runs a program as the application's closure would: `Ok(None)` writes nothing, and an
/// `Err` is a refusal (nothing is submitted).
pub fn run<S: Snapshot>(program: &[Op], snap: &S) -> Result<Option<Envelope>, RawTxError> {
    let mut t = RawTx::new(snap);
    for op in program {
        match *op {
            Op::Incr(k) => {
                let old = read_item(&mut t, k).unwrap_or(Item { n: 0, tag: (k % 3) as u8 });
                let (v, ix) = item_value(Item { n: old.n + 1, ..old });
                t.upsert(ITEM, k.to_key(), v, ix);
            }
            Op::Copy(a, b) => {
                let n = read_item(&mut t, a).map_or(0, |i| i.n);
                let (v, ix) = item_value(Item { n, tag: (b % 3) as u8 });
                if read_item(&mut t, b).is_some() {
                    t.update(ITEM, b.to_key(), v, ix)?;
                } else {
                    t.insert(ITEM, b.to_key(), v, ix)?;
                }
            }
            Op::CountTag(tag, dst) => {
                let n = t.index_scan(ITEM, "tag", &KeyRange::only(&tag.to_key())).len() as i64;
                let (v, ix) = item_value(Item { n, tag });
                t.upsert(ITEM, dst.to_key(), v, ix);
            }
            Op::Count(tag, dst) => {
                let of = tag.map(|t| IndexKey { index: "tag".into(), key: t.to_key() });
                let n = t.count(ITEM, of.as_ref()) as i64;
                let (v, ix) = item_value(Item { n, tag: tag.unwrap_or(1) });
                t.put(ITEM, dst.to_key(), v, ix);
            }
            Op::Sum(dst) => {
                let n = t
                    .scan(ITEM, &KeyRange::all())
                    .into_iter()
                    .map(|(_, r)| match r.value {
                        Value::Json(s) => serde_json::from_str::<Item>(&s).unwrap().n,
                        _ => unreachable!(),
                    })
                    .sum();
                let (v, ix) = item_value(Item { n, tag: 0 });
                t.upsert(ITEM, dst.to_key(), v, ix);
            }
            Op::Delete(k) => {
                if read_item(&mut t, k).is_some() {
                    t.remove(ITEM, k.to_key())?;
                }
            }
            Op::Insert(k, tag) => {
                let (v, ix) = item_value(Item { n: 0, tag });
                t.insert(ITEM, k.to_key(), v, ix)?;
            }
            Op::Blind(k, n) => {
                let (v, ix) = item_value(Item { n, tag: (k % 3) as u8 });
                t.put(ITEM, k.to_key(), v, ix);
            }
            Op::SetEmail(u, e) => {
                let v = Value::Json(serde_json::to_string(&User { email: e }).unwrap());
                t.upsert(USER, u.to_key(), v, vec![IndexKey { index: "email".into(), key: e.to_key() }]);
            }
            Op::Happen(k) => {
                let pending = 9_999_999_999_999u64;
                let v = Value::Json(format!("{{\"at\":{pending}}}"));
                t.put(EVENT, k.to_key(), v, vec![IndexKey { index: "at".into(), key: pending.to_key() }]);
                t.declare_stamps(EVENT, k.to_key(), Stamps { value: vec![6], keys: vec![(0, 0)] });
            }
        }
    }
    // Each item written gives its value for both sums, as the typed layer does.
    let items: Vec<(haplak_db::Key, i64)> = t
        .written()
        .filter(|(m, _, _)| *m == ITEM)
        .map(|(_, k, r)| match &r.value {
            Value::Json(s) => (k.clone(), serde_json::from_str::<Item>(s).unwrap().n),
            _ => unreachable!(),
        })
        .collect();
    for (k, n) in items {
        t.declare_sums(ITEM, k, ITEM_SUMS.iter().map(|s| (s.to_string(), haplak_db::Amount::from(n))).collect());
    }
    Ok(t.finish())
}

/// Everything a node holds, but the applied index.
pub fn contents<S: Snapshot>(s: &S) -> Vec<String> {
    let mut out = Vec::new();
    for m in [ITEM, USER, EVENT] {
        let rows = s.scan(m, &KeyRange::all());
        assert_eq!(s.row_count(m), rows.len() as u64, "model {m}");
        for (k, r) in rows {
            out.push(format!("{m} {k:?} {r:?}"));
        }
    }
    for (m, i) in [(ITEM, "tag"), (USER, "email"), (EVENT, "at")] {
        let entries = s.index_scan(m, i, &KeyRange::all());
        for (key, _) in &entries {
            assert_eq!(s.key_count(m, i, key), entries.iter().filter(|(k, _)| k == key).count() as u64, "{m} {i} {key:?}");
        }
        out.push(format!("{m} {i} {entries:?}"));
        // Each key with its count, as the store keeps them, and a page of them.
        let groups = s.index_groups(m, i, &KeyRange::all(), usize::MAX);
        assert_eq!(groups.iter().map(|(_, n)| *n as usize).sum::<usize>(), entries.len(), "{m} {i}");
        assert_eq!(s.index_groups(m, i, &KeyRange::all(), 2), groups.iter().take(2).cloned().collect::<Vec<_>>(), "{m} {i}");
        out.push(format!("{m} {i} groups {groups:?}"));
    }
    for sum in ITEM_SUMS {
        let totals = s.sum_groups(ITEM, sum, &KeyRange::all(), usize::MAX);
        for (group, total) in &totals {
            assert_eq!(s.sum_total(ITEM, sum, group), *total, "{sum} {group:?}");
        }
        out.push(format!("sum {sum} {totals:?}"));
    }
    out
}


/// A random log: transactions built on snapshots that lag by up to five commands, decided
/// in a random order. Returns each command with its program and outcome, the state after
/// each command (`history[0]` is empty), and how many programs refused before submitting.
/// Each decided command, with the program that built it and its outcome.
pub type Log = Vec<(Envelope, Vec<Op>, Outcome)>;

/// The time of the slot command `i` of a random log is in: several share one.
pub fn slot_time(i: usize) -> u64 {
    EPOCH_MS + i as u64 / 3
}

pub fn random_log(seed: u64, steps: u64) -> (Log, Vec<MemStore>, usize) {
    let mut rng = Rng(seed);
    let mut store = MemStore::with_schema(&schema());
    let mut history = vec![store.clone()];
    let mut pending: Vec<(Envelope, Vec<Op>)> = Vec::new();
    let mut log = Vec::new();
    let mut refused = 0;
    let mut step = 0;
    while step < steps || !pending.is_empty() {
        step += 1;
        if step <= steps && rng.below(10) < 6 {
            let lag = rng.below(history.len().min(6) as u64) as usize;
            let snap = &history[history.len() - 1 - lag];
            let program: Vec<Op> = (0..1 + rng.below(4)).map(|_| rng.op()).collect();
            match run(&program, snap) {
                Ok(Some(e)) => pending.push((e, program)),
                Ok(None) => {}
                Err(_) => refused += 1,
            }
        } else if !pending.is_empty() {
            let (e, program) = pending.swap_remove(rng.below(pending.len() as u64) as usize);
            let outcome = apply(&mut store, log.len() as u64, slot_time(log.len()), &e);
            log.push((e, program, outcome));
            history.push(store.clone());
        }
    }
    (log, history, refused)
}

/// Every event's time, as its row and its index entry both have it, in the order they were
/// written. An error if a row and its entry differ, or a later write has an earlier time.
pub fn event_times<S: Snapshot>(s: &S) -> Result<Vec<u64>, String> {
    let mut rows: Vec<(u64, u64, haplak_db::Key)> = Vec::new();
    for (k, r) in s.scan(EVENT, &KeyRange::all()) {
        let Value::Json(text) = &r.value else { return Err("an event isn't JSON".into()) };
        let at = serde_json::from_str::<serde_json::Value>(text).unwrap()["at"].as_u64().unwrap();
        if !s.index_scan(EVENT, "at", &KeyRange::only(&at.to_key())).iter().any(|(_, pk)| *pk == k) {
            return Err(format!("{k:?} happened at {at}, but its index entry says otherwise"));
        }
        rows.push((r.version, at, k));
    }
    rows.sort();
    let times: Vec<u64> = rows.iter().map(|(_, at, _)| *at).collect();
    if !times.is_sorted() {
        return Err(format!("a later event has an earlier time: {times:?}"));
    }
    Ok(times)
}

/// A fresh temporary directory for one test.
pub fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-db-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A port free for both UDP and TCP on 127.0.0.1, as a haplak-consensus node needs.
pub fn free_port() -> u16 {
    loop {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = udp.local_addr().unwrap().port();
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// A single-node haplak-consensus cluster (its own quorum) with its data in `dir/node`.
pub fn single_node(dir: &std::path::Path, port: u16) -> haplak_consensus::NodeHandle {
    haplak_consensus::spawn(haplak_consensus::NodeConfig {
        id: 0,
        peers: vec![haplak_consensus::Peer::new(0, ([127, 0, 0, 1], port).into())],
        data_dir: Some(dir.join("node")),
        quiet: true,
        secret: Some(haplak_consensus::TEST_SECRET.into()),
        ..haplak_consensus::NodeConfig::default()
    })
    .expect("the node starts")
}

/// Where node `i` of a [`three`] keeps its database.
pub fn db_config(dir: &std::path::Path, i: u16) -> haplak_db::DbConfig {
    haplak_db::DbConfig { path: dir.join(format!("n{i}.redb")), ..haplak_db::DbConfig::default() }
}

/// Node `i` of a [`three`].
pub fn start_node(dir: &std::path::Path, i: u16, peers: &[haplak_consensus::Peer], models: &haplak_db::Models) -> haplak_db::Database {
    let config = haplak_consensus::NodeConfig { id: i, peers: peers.to_vec(), data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..haplak_consensus::NodeConfig::default() };
    let node = haplak_consensus::spawn(config).expect("the node starts");
    haplak_db::Database::open(node, models.clone(), db_config(dir, i)).expect("the database opens")
}

/// Three nodes of a cluster in this process, in a directory of their own.
pub fn three(name: &str, models: haplak_db::Models) -> (PathBuf, Vec<haplak_consensus::Peer>, Vec<std::sync::Arc<haplak_db::Database>>) {
    let dir = temp_dir(name);
    let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    let dbs = std::thread::scope(|s| {
        let starting: Vec<_> = (0..3u16).map(|i| { let (dir, peers, models) = (&dir, &peers, &models); s.spawn(move || start_node(dir, i, peers, models)) }).collect();
        starting.into_iter().map(|h| std::sync::Arc::new(h.join().unwrap())).collect()
    });
    (dir, peers, dbs)
}

/// Stops a node, whoever else holds its database.
pub fn stop_node(db: &haplak_db::Database) {
    db.stop().expect("the database stops");
    db.node().stop().unwrap();
}

/// Waits (up to `secs`) until `done` says so.
pub fn wait_until(secs: u64, what: &str, mut done: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < secs, "still waiting, after {secs} s: {what}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Every decided slot of `node`'s log, as a subscription delivers it, applied to a fresh
/// in-memory store: what any correct database following that log must hold.
pub fn replay_log(node: &haplak_consensus::NodeHandle) -> MemStore {
    let len = node.entries().len() as u64;
    let feed = node.subscribe(0);
    let mut store = MemStore::default();
    let mut next = 0;
    while next < len {
        let haplak_consensus::Feed::Slot(ev) = feed.recv_timeout(std::time::Duration::from_secs(10)).expect("the log replays") else { continue };
        for (i, cmd) in ev.entry.cmds.iter().enumerate() {
            let index = ev.index + i as u64;
            if ev.duplicates.get(i).copied().unwrap_or(false) {
                haplak_db::skip(&mut store, index);
            } else {
                haplak_db::apply_command(&mut store, index, ev.time, &cmd.text).expect("our format");
            }
        }
        next = ev.slot + 1;
    }
    store
}
