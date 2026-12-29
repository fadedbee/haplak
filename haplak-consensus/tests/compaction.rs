//! Log compaction over real sockets: a node drops the slots its application
//! covers, keeps a tail, restarts from its base, and tells a subscriber or a
//! peer that asks for a dropped slot.

use haplak_consensus::{CompactionConfig, Feed, NodeConfig, NodeHandle, NodeId, Peer, Slot, SnapshotSource};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod common;
use common::{eventually, free_ports};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-consensus-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Three nodes' configs: small segments, a tail of 5 slots, and no time rule.
fn configs(dir: &std::path::Path) -> Vec<NodeConfig> {
    let peers: Vec<Peer> = free_ports(3).into_iter().enumerate().map(|(i, p)| Peer::new(i as NodeId, SocketAddr::from(([127, 0, 0, 1], p)))).collect();
    (0..3)
        .map(|i| NodeConfig {
            id: i as NodeId,
            peers: peers.clone(),
            data_dir: Some(dir.join(format!("n{i}"))),
            quiet: true,
            secret: Some(haplak_consensus::TEST_SECRET.into()),
            timing: haplak_consensus::Timing { heartbeat_ms: 100, ..haplak_consensus::Timing::default() },
            compaction: CompactionConfig { keep_slots: 5, keep_minutes: 0, segment_bytes: 512, archive_dir: Some(dir.join(format!("archive{i}"))), ..CompactionConfig::default() },
            ..NodeConfig::default()
        })
        .collect()
}

fn node(nodes: &[Option<NodeHandle>], i: usize) -> &NodeHandle {
    nodes[i].as_ref().unwrap()
}

fn texts(n: &NodeHandle) -> Vec<String> {
    n.log()
}

#[test]
fn a_compacted_node_restarts_from_its_base_and_a_late_one_needs_a_snapshot() {
    let dir = temp_dir("compaction");
    let cfgs = configs(&dir);
    let mut nodes: Vec<Option<NodeHandle>> = cfgs.iter().map(|c| Some(haplak_consensus::spawn(c.clone()).expect("starts"))).collect();
    let wait = Duration::from_secs(10);
    node(&nodes, 0).submit_wait("first", wait).unwrap();
    eventually(5, "node 2 has the first slot", || texts(node(&nodes, 2)).len() == 1);
    // Node 2 stops; the others go on, and compact.
    nodes[2].take().unwrap().shutdown().unwrap();
    for k in 0..40 {
        node(&nodes, k % 2).submit_wait(format!("c{k}"), wait).unwrap();
    }
    let len = node(&nodes, 0).status().snapshot().log_len;
    eventually(5, "node 1 has every slot", || node(&nodes, 1).status().snapshot().log_len == len);
    for i in 0..2 {
        let n = node(&nodes, i);
        assert_eq!(n.compact_log(3).unwrap(), None, "a tail of 5 leaves nothing below slot 3");
        let base = n.compact_log(len).unwrap().expect("compacted");
        assert_eq!(base, len - 5);
        let s = n.status().snapshot();
        assert_eq!((s.log_base, s.log_len, s.compactions), (base, len, 1));
        assert_eq!(n.entries().len() as u64, 5);
    }
    // A subscription from a dropped slot hears that the log was compacted.
    let sub = node(&nodes, 0).subscribe(0);
    let mut compacted = None;
    while let Ok(f) = sub.recv_timeout(Duration::from_secs(2)) {
        if let Feed::Compacted { base } = f {
            compacted = Some(base);
        }
    }
    assert_eq!(compacted, Some(len - 5));
    assert!(std::fs::read_dir(dir.join("archive0")).unwrap().count() > 0, "deleted segments were archived");

    // Node 0 restarts from its base, and carries on.
    nodes[0].take().unwrap().shutdown().unwrap();
    nodes[0] = Some(haplak_consensus::spawn(cfgs[0].clone()).unwrap());
    let s = node(&nodes, 0).status().snapshot();
    assert_eq!((s.log_base, s.log_len), (len - 5, len));
    node(&nodes, 0).submit_wait("after", wait).unwrap();
    assert_eq!(texts(node(&nodes, 0)).last().map(String::as_str), Some("after"));

    // Node 2 comes back: both peers have dropped what it lacks.
    nodes[2] = Some(haplak_consensus::spawn(cfgs[2].clone()).unwrap());
    eventually(5, "node 2 says it needs a snapshot", || node(&nodes, 2).status().snapshot().needs_snapshot == Some(1));
    assert_eq!(node(&nodes, 2).status().snapshot().log_len, 1);
    for n in nodes.into_iter().flatten() {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A toy application: its state is the texts it has applied, and the next
/// slot; a dump is that state as JSON.
#[derive(Default)]
struct State {
    texts: Vec<String>,
    next: Slot,
}

struct App {
    state: Arc<Mutex<State>>,
    feed: Receiver<Feed>,
    compacted: Option<Slot>,
    installed: Vec<Slot>,
}

struct Source(Arc<Mutex<State>>);

impl SnapshotSource for Source {
    fn write_dump(&self, dir: &Path) -> std::io::Result<(Slot, PathBuf)> {
        let s = self.0.lock().unwrap();
        let path = dir.join(format!("dump-{}.json", s.next));
        std::fs::write(&path, serde_json::to_vec(&(s.next, &s.texts)).unwrap())?;
        Ok((s.next, path))
    }
}

impl App {
    /// An application on `node` starting from `state`, serving snapshots of it.
    fn on(node: &NodeHandle, state: Arc<Mutex<State>>) -> App {
        node.serve_snapshots(Arc::new(Source(state.clone())));
        let next = state.lock().unwrap().next;
        App { feed: node.subscribe(next), state, compacted: None, installed: Vec::new() }
    }

    /// Applies what the feed has, installing any snapshot it offers.
    fn pump(&mut self, node: &NodeHandle) {
        while let Ok(f) = self.feed.try_recv() {
            match f {
                Feed::Slot(ev) => {
                    let mut s = self.state.lock().unwrap();
                    assert_eq!(ev.slot, s.next, "slots in order");
                    for (c, dup) in ev.entry.cmds.iter().zip(&ev.duplicates) {
                        if !dup {
                            s.texts.push(c.text.clone());
                        }
                    }
                    s.next += 1;
                }
                Feed::Compacted { base } => self.compacted = Some(base),
                Feed::Snapshot { slot, file } => {
                    let (next, texts): (Slot, Vec<String>) = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                    assert_eq!(next, slot);
                    *self.state.lock().unwrap() = State { texts, next };
                    node.snapshot_installed(slot).unwrap();
                    assert!(!file.exists(), "the node deletes the file once installed");
                    self.installed.push(slot);
                }
                Feed::AgreedTime { .. } => {}
            }
        }
    }

    fn texts(&self) -> Vec<String> {
        self.state.lock().unwrap().texts.clone()
    }
}

#[test]
fn snapshots_bring_back_a_node_left_behind_and_an_application_that_lost_its_state() {
    let dir = temp_dir("snapshots");
    let cfgs = configs(&dir);
    let mut nodes: Vec<Option<NodeHandle>> = cfgs.iter().map(|c| Some(haplak_consensus::spawn(c.clone()).expect("starts"))).collect();
    let states: Vec<Arc<Mutex<State>>> = (0..3).map(|_| Arc::default()).collect();
    let mut apps: Vec<App> = (0..3).map(|i| App::on(node(&nodes, i), states[i].clone())).collect();
    let wait = Duration::from_secs(10);
    let pump = |apps: &mut Vec<App>, nodes: &Vec<Option<NodeHandle>>| {
        for (i, a) in apps.iter_mut().enumerate() {
            if let Some(n) = &nodes[i] {
                a.pump(n);
            }
        }
    };
    node(&nodes, 0).submit_wait("first", wait).unwrap();
    eventually(5, "every application applies the first slot", || {
        pump(&mut apps, &nodes);
        apps.iter().all(|a| a.texts() == ["first"])
    });

    // Node 2 stops (its application's state survives, as on disk); the
    // others go on and compact.
    nodes[2].take().unwrap().shutdown().unwrap();
    for k in 0..40 {
        node(&nodes, k % 2).submit_wait(format!("c{k}"), wait).unwrap();
    }
    let len = node(&nodes, 0).status().snapshot().log_len;
    eventually(5, "nodes 0 and 1 apply every slot", || {
        pump(&mut apps, &nodes);
        apps[..2].iter().all(|a| a.state.lock().unwrap().next == len)
    });
    for i in 0..2 {
        assert_eq!(node(&nodes, i).compact_log(len).unwrap(), Some(len - 5));
    }

    // Node 2 returns: every peer has compacted past its log, so it fetches
    // a snapshot, its application installs it, and the log carries on.
    nodes[2] = Some(haplak_consensus::spawn(cfgs[2].clone()).unwrap());
    apps[2] = App::on(node(&nodes, 2), states[2].clone());
    eventually(10, "node 2's application installs a snapshot", || {
        pump(&mut apps, &nodes);
        !apps[2].installed.is_empty()
    });
    let s = node(&nodes, 2).status().snapshot();
    assert_eq!((s.snapshots_installed, s.needs_snapshot), (1, None));
    assert!(s.log_base >= len - 5, "its log starts at the snapshot: {}", s.log_base);
    node(&nodes, 2).submit_wait("after", wait).unwrap();
    eventually(5, "every application agrees", || {
        pump(&mut apps, &nodes);
        apps.iter().all(|a| a.texts() == apps[0].texts()) && apps[0].texts().last().map(String::as_str) == Some("after")
    });
    assert!(node(&nodes, 0).status().snapshot().snapshots_served + node(&nodes, 1).status().snapshot().snapshots_served >= 1);

    // Node 1's application loses its state; its log was compacted, so it
    // asks for a snapshot, and carries on from there with the log it has.
    let lost: Arc<Mutex<State>> = Arc::default();
    apps[1] = App::on(node(&nodes, 1), lost);
    eventually(5, "node 1's application hears the log was compacted", || {
        pump(&mut apps, &nodes);
        apps[1].compacted.is_some()
    });
    node(&nodes, 1).request_snapshot();
    eventually(10, "node 1's application installs a snapshot and catches up", || {
        pump(&mut apps, &nodes);
        !apps[1].installed.is_empty() && apps[1].texts() == apps[0].texts()
    });
    node(&nodes, 0).submit_wait("last", wait).unwrap();
    eventually(5, "and goes on applying", || {
        pump(&mut apps, &nodes);
        apps.iter().all(|a| a.texts().last().map(String::as_str) == Some("last"))
    });
    for n in nodes.into_iter().flatten() {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// With small segments, only the last two are held in memory: a node that
/// was away catches up by fetching its peers' cold slots (read from disk),
/// a subscriber from the start gets every slot, and the log reads whole.
#[test]
fn a_long_log_is_held_in_part_and_served_from_disk() {
    let dir = temp_dir("cold");
    let cfgs = configs(&dir);
    let mut nodes: Vec<Option<NodeHandle>> = cfgs.iter().map(|c| Some(haplak_consensus::spawn(c.clone()).expect("starts"))).collect();
    let wait = Duration::from_secs(10);
    node(&nodes, 0).submit_wait("first", wait).unwrap();
    eventually(5, "node 2 has the first slot", || texts(node(&nodes, 2)).len() == 1);
    nodes[2].take().unwrap().shutdown().unwrap();
    // Far more than two 512-byte segments' worth, with nothing compacted.
    let expected: Vec<String> = std::iter::once("first".to_string()).chain((0..60).map(|k| format!("cold {k:03} {}", "x".repeat(40)))).collect();
    for (k, t) in expected.iter().enumerate().skip(1) {
        node(&nodes, k % 2).submit_wait(t.clone(), wait).unwrap();
    }
    let len = node(&nodes, 0).status().snapshot().log_len;
    assert!(std::fs::read_dir(dir.join("n0/log")).unwrap().filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "jsonl")).count() > 4, "many segments");

    // Node 0, restarted, holds only its last two segments, yet reads whole.
    nodes[0].take().unwrap().shutdown().unwrap();
    nodes[0] = Some(haplak_consensus::spawn(cfgs[0].clone()).unwrap());
    let s = node(&nodes, 0).status().snapshot();
    assert!(s.log_hot > 20 && s.log_hot < len, "only the last two segments are held: from {} of {len}", s.log_hot);
    assert_eq!(texts(node(&nodes, 0)), expected, "the log reads whole, the cold slots from disk");

    // Node 2 comes back, far behind both peers' hot windows: it catches up
    // from their cold slots.
    nodes[2] = Some(haplak_consensus::spawn(cfgs[2].clone()).unwrap());
    eventually(10, "node 2 catches up", || node(&nodes, 2).status().snapshot().log_len == len);
    assert_eq!(texts(node(&nodes, 2)), expected);
    assert_eq!(node(&nodes, 2).status().snapshot().needs_snapshot, None);

    // A subscriber from the start gets every slot, in order, with its index.
    let sub = node(&nodes, 0).subscribe(0);
    let mut got = Vec::new();
    while got.len() < len as usize {
        if let Feed::Slot(ev) = sub.recv_timeout(Duration::from_secs(5)).expect("the feed keeps coming") {
            assert_eq!((ev.slot, ev.index), (got.len() as Slot, got.len() as u64), "slots and indexes in order");
            got.push(ev.entry.cmds[0].text.clone());
        }
    }
    assert_eq!(got, expected);
    for n in nodes.into_iter().flatten() {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}
