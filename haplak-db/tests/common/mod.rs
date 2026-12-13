//! Shared by the integration tests: a small schema, random transaction programs, a seeded
//! generator, and single-node haplak-consensus clusters in temporary directories.
#![allow(dead_code)]

use haplak_db::core::memstore::MemStore;
use haplak_db::core::store::Snapshot;
use haplak_db::{apply, Envelope, IndexKey, KeyRange, Outcome, Schema, ToKey, RawTx, RawTxError, Value};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const ITEM: u32 = 1;
pub const USER: u32 = 2;

pub fn schema() -> Schema {
    Schema::new().model(ITEM, "Item", 1, &[("tag", false)]).model(USER, "User", 1, &[("email", true)])
}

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
    Sum(u32),
    Delete(u32),
    Insert(u32, u8),
    Blind(u32, i64),
    SetEmail(u32, u8),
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
        match self.below(8) {
            0 => Op::Incr(k(self)),
            1 => Op::Copy(k(self), k(self)),
            2 => Op::CountTag(self.below(3) as u8, k(self)),
            3 => Op::Sum(k(self)),
            4 => Op::Delete(k(self)),
            5 => Op::Insert(k(self), self.below(3) as u8),
            6 => Op::Blind(k(self), self.below(100) as i64),
            _ => Op::SetEmail(self.below(4) as u32, self.below(4) as u8),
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
        }
    }
    Ok(t.finish())
}

/// Everything a node holds, but the applied index.
pub fn contents<S: Snapshot>(s: &S) -> Vec<String> {
    let mut out = Vec::new();
    for m in [ITEM, USER] {
        for (k, r) in s.scan(m, &KeyRange::all()) {
            out.push(format!("{m} {k:?} {r:?}"));
        }
    }
    for (m, i) in [(ITEM, "tag"), (USER, "email")] {
        out.push(format!("{m} {i} {:?}", s.index_scan(m, i, &KeyRange::all())));
    }
    out
}


/// A random log: transactions built on snapshots that lag by up to five commands, decided
/// in a random order. Returns each command with its program and outcome, the state after
/// each command (`history[0]` is empty), and how many programs refused before submitting.
/// Each decided command, with the program that built it and its outcome.
pub type Log = Vec<(Envelope, Vec<Op>, Outcome)>;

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
            let outcome = apply(&mut store, log.len() as u64, &e);
            log.push((e, program, outcome));
            history.push(store.clone());
        }
    }
    (log, history, refused)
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
        ..haplak_consensus::NodeConfig::default()
    })
    .expect("the node starts")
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
                haplak_db::apply_command(&mut store, index, &cmd.text).expect("format 1");
            }
        }
        next = ev.slot + 1;
    }
    store
}
