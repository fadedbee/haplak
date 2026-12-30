//! Blobs over real sockets: uploads held by a quorum before their
//! command, kept beside the log on every node, and missing items fetched.

use haplak_consensus::pure::blob::{Commitment, Item, PIECE};
use haplak_consensus::{Content, ItemState, NodeConfig, NodeHandle, NodeId, Peer};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod common;
use common::{eventually, free_ports};

const WAIT: Duration = Duration::from_secs(10);
const SECS: u64 = 10;

fn configs(n: usize, dir: &Path, f: impl Fn(usize, &mut NodeConfig)) -> Vec<NodeConfig> {
    let peers: Vec<Peer> = free_ports(n).into_iter().enumerate().map(|(i, port)| Peer::new(i as NodeId, SocketAddr::from(([127, 0, 0, 1], port)))).collect();
    (0..n)
        .map(|i| {
            let mut cfg = NodeConfig {
                id: i as NodeId,
                peers: peers.clone(),
                data_dir: Some(dir.join(format!("n{i}"))),
                quiet: true,
                secret: Some(haplak_consensus::TEST_SECRET.into()),
                timing: haplak_consensus::Timing { heartbeat_ms: 100, ..haplak_consensus::Timing::default() },
                ..NodeConfig::default()
            };
            cfg.blobs.min_free_bytes = 0;
            f(i, &mut cfg);
            cfg
        })
        .collect()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-consensus-blobs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Uploads `data` through `node`, in writes of `chunk` bytes, until a quorum holds it.
fn upload(node: &NodeHandle, data: &[u8], chunk: usize) -> Commitment {
    let mut f = node.receive().unwrap();
    for part in data.chunks(chunk) {
        f.write(part).unwrap();
    }
    let (c, len) = f.finish(Duration::from_secs(20)).unwrap();
    assert_eq!(len, data.len() as u64);
    c
}

fn present(node: &NodeHandle, c: &Commitment) -> Option<Vec<u8>> {
    match node.blobs().read(c).ok()? {
        Content::Present(b) => Some(b),
        Content::Missing => None,
    }
}

fn file_holds(path: &Path, needle: &[u8]) -> bool {
    std::fs::read(path).is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle))
}

/// A file of `len` bytes that no two runs share by accident.
fn content(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

#[test]
fn uploads_reach_every_node_beside_the_log() {
    for encrypt in [false, true] {
        let dir = temp_dir(&format!("uploads-{encrypt}"));
        let cfgs = configs(3, &dir, |_, c| c.encrypt = encrypt);
        let nodes: Vec<NodeHandle> = cfgs.iter().cloned().map(|c| haplak_consensus::spawn(c).unwrap()).collect();
        // The first frames go before any session exists; the finish's answers ask again.
        let mut data = b"Ann Smith, 1 High Street. ".to_vec();
        data.extend(content(PIECE * 2 + 7, 8));
        let c = upload(&nodes[1], &data, 100_000);
        assert_eq!(nodes[1].blobs().state(&c), ItemState::Present, "held here, in incoming/");
        nodes[1].submit_with("photo", vec![Item::new(c)]).recv_timeout(WAIT).unwrap().unwrap();
        for (i, n) in nodes.iter().enumerate() {
            eventually(20, &format!("node {i} holds it"), || present(n, &c).as_deref() == Some(&data[..]));
            let log = cfgs[i].data_dir.as_ref().unwrap().join("log").join("0.jsonl");
            eventually(SECS, "the log line is written", || file_holds(&log, c.hex().as_bytes()));
            assert!(!file_holds(&log, b"Ann Smith"), "the log names the item, and never holds it");
        }
        for n in nodes {
            n.shutdown().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_node_that_was_down_fetches_the_items() {
    let dir = temp_dir("catchup");
    let cfgs = configs(3, &dir, |_, _| {});
    let mut nodes: Vec<Option<NodeHandle>> = cfgs.iter().cloned().map(|c| Some(haplak_consensus::spawn(c).unwrap())).collect();
    nodes[2].take().unwrap().shutdown().unwrap();
    let up = nodes[0].as_ref().unwrap();
    let memo = b"a memo".to_vec();
    let data = content(PIECE * 2 + 123, 3);
    let small = upload(up, &memo, PIECE);
    let big = upload(up, &data, PIECE);
    up.submit_with("both", vec![Item::new(small), Item::new(big)]).recv_timeout(WAIT).unwrap().unwrap();
    let up1 = nodes[1].as_ref().unwrap();
    eventually(SECS, "node 1 has both", || present(up1, &small).is_some() && present(up1, &big).as_deref() == Some(&data[..]));
    nodes[2] = Some(haplak_consensus::spawn(cfgs[2].clone()).unwrap());
    let back = nodes[2].as_ref().unwrap();
    eventually(20, "node 2 fetches both", || present(back, &small).as_deref() == Some(&memo[..]) && present(back, &big).as_deref() == Some(&data[..]));
    // One that its uploader has sent again may be held as an upload first, until its fetch has ended.
    eventually(SECS, "node 2 lacks nothing", || {
        let b = back.status().snapshot().blobs;
        (b.missing, b.blobs) == (0, 2)
    });
    // Restarted with an item gone from disk, a node notices and fetches it again.
    let n0 = cfgs[0].clone();
    nodes[0].take().unwrap().shutdown().unwrap();
    std::fs::remove_file(n0.data_dir.as_ref().unwrap().join("blobs").join(&big.hex()[..2]).join(format!("{}.data", big.hex()))).unwrap();
    nodes[0] = Some(haplak_consensus::spawn(n0).unwrap());
    let again = nodes[0].as_ref().unwrap();
    eventually(20, "fetched again", || present(again, &big).as_deref() == Some(&data[..]));
    for n in nodes.into_iter().flatten() {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A node that has been restarted lacks many files, and the first peer that it would ask is then
/// restarted in its turn, as when a cluster is upgraded.
#[test]
fn many_items_are_fetched_soon_though_a_peer_stops() {
    let dir = temp_dir("many");
    let cfgs = configs(3, &dir, |_, _| {});
    let mut nodes: Vec<Option<NodeHandle>> = cfgs.iter().cloned().map(|c| Some(haplak_consensus::spawn(c).unwrap())).collect();
    nodes[0].take().unwrap().shutdown().unwrap();
    let up = nodes[2].as_ref().unwrap();
    let files: Vec<(Commitment, Vec<u8>)> = (0..40)
        .map(|i| {
            let data = content(20_000, i);
            let c = upload(up, &data, PIECE);
            up.submit_with("a file", vec![Item::new(c)]).recv_timeout(WAIT).unwrap().unwrap();
            (c, data)
        })
        .collect();
    // Started again, node 2 no longer offers what was uploaded through it: node 0 must ask.
    nodes[2].take().unwrap().shutdown().unwrap();
    nodes[2] = Some(haplak_consensus::spawn(cfgs[2].clone()).unwrap());
    let two = nodes[2].as_ref().unwrap();
    eventually(SECS, "node 2 is back", || two.status().snapshot().functioning() >= 2);
    let back = haplak_consensus::spawn(cfgs[0].clone()).unwrap();
    eventually(SECS, "node 0 knows of files that it lacks", || back.status().snapshot().blobs.missing > 0 || files.iter().all(|(c, _)| present(&back, c).is_some()));
    nodes[1].take().unwrap().shutdown().unwrap();
    // It took 55 s when a stopped peer was waited for, and four were asked for each half second.
    eventually(SECS, "node 0 has them all", || files.iter().all(|(c, data)| present(&back, c).as_ref() == Some(data)));
    for n in nodes.into_iter().flatten().chain([back]) {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn uploads_need_a_quorum_with_room_and_respect_the_size_limit() {
    let dir = temp_dir("quorum");
    // Nodes 1 and 2 have "no room": only node 0 could hold a file.
    let cfgs = configs(3, &dir, |i, c| {
        c.blobs.max_bytes = 3 * PIECE as u64;
        if i > 0 {
            c.blobs.min_free_bytes = u64::MAX / 2;
        }
    });
    let nodes: Vec<NodeHandle> = cfgs.iter().cloned().map(|c| haplak_consensus::spawn(c).unwrap()).collect();
    let mut f = nodes[0].receive().unwrap();
    f.write(&content(1000, 4)).unwrap();
    let err = f.finish(WAIT).unwrap_err().to_string();
    assert!(err.contains("too few nodes can hold the file") && err.contains("short of disk"), "{err}");
    let mut big = nodes[0].receive().unwrap();
    big.write(&content(3 * PIECE, 5)).unwrap();
    assert!(big.write(b"x").unwrap_err().to_string().contains("limit"));
    assert!(nodes[1].receive().err().unwrap().to_string().contains("short of disk"));
    for n in nodes {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_start_up_sweep_deletes_partial_transfers() {
    let dir = temp_dir("sweep");
    let cfg = configs(1, &dir, |_, _| {}).remove(0);
    let node = haplak_consensus::spawn(cfg.clone()).unwrap();
    let kept = upload(&node, b"kept", PIECE);
    node.submit_with("x", vec![Item::new(kept)]).recv_timeout(WAIT).unwrap().unwrap();
    eventually(SECS, "held", || present(&node, &kept).is_some());
    node.shutdown().unwrap();
    let d = cfg.data_dir.clone().unwrap();
    // As if a crash had stopped a transfer part-way.
    std::fs::write(d.join("incoming").join("part-0-9.data"), b"partial").unwrap();
    let node = haplak_consensus::spawn(cfg).unwrap();
    assert_eq!(present(&node, &kept).as_deref(), Some(&b"kept"[..]));
    assert!(!d.join("incoming").join("part-0-9.data").exists());
    node.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn blobs_live_in_subdirectories() {
    let dir = temp_dir("shards");
    let cfgs = configs(1, &dir, |_, _| {});
    let node = haplak_consensus::spawn(cfgs[0].clone()).unwrap();
    let (ca, cb) = (upload(&node, b"first", PIECE), upload(&node, b"second", PIECE));
    node.submit_with("both", vec![Item::new(ca), Item::new(cb)]).recv_timeout(WAIT).unwrap().unwrap();
    eventually(SECS, "held", || present(&node, &ca).is_some() && present(&node, &cb).is_some());
    let blobs = cfgs[0].data_dir.as_ref().unwrap().join("blobs");
    for c in [ca, cb] {
        let hex = c.hex();
        let files = node.blobs().files_of(&c);
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(files.iter().all(|p| p.parent() == Some(&blobs.join(&hex[..2]))), "{files:?}");
    }
    node.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
