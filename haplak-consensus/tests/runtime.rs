//! Tests over real sockets: a small cluster in one process.

use haplak_consensus::{NodeConfig, NodeHandle, NodeId, Peer};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

mod common;
use common::{eventually, free_ports};

/// `n` peers on free ports of 127.0.0.1.
fn peers(n: usize) -> Vec<Peer> {
    free_ports(n).into_iter().enumerate().map(|(i, port)| Peer::new(i as NodeId, SocketAddr::from(([127, 0, 0, 1], port)))).collect()
}

fn cluster(n: usize, secrets: &[Option<&str>], dir: &std::path::Path) -> Vec<NodeHandle> {
    cluster_with(n, dir, |i, cfg| cfg.secret = secrets[i].map(String::from))
}

/// The heartbeat these tests use unless they say otherwise: much faster
/// than the default, so that waiting for several of them is quick.
const TEST_HEARTBEAT_MS: u64 = 100;

/// The configs of a cluster of `n` nodes on free ports, with
/// `TEST_HEARTBEAT_MS`, each adjusted by `f`.
fn configs(n: usize, dir: &std::path::Path, f: impl Fn(usize, &mut NodeConfig)) -> Vec<NodeConfig> {
    let peers = peers(n);
    (0..n)
        .map(|i| {
            let mut cfg = NodeConfig {
                id: i as haplak_consensus::NodeId,
                peers: peers.clone(),
                data_dir: Some(dir.join(format!("n{i}"))),
                quiet: true,
                timing: haplak_consensus::Timing { heartbeat_ms: TEST_HEARTBEAT_MS, ..haplak_consensus::Timing::default() },
                ..NodeConfig::default()
            };
            f(i, &mut cfg);
            cfg
        })
        .collect()
}

/// A cluster of `n` nodes on free ports, each node's config adjusted by `f`.
fn cluster_with(n: usize, dir: &std::path::Path, f: impl Fn(usize, &mut NodeConfig)) -> Vec<NodeHandle> {
    configs(n, dir, f).into_iter().map(|cfg| haplak_consensus::spawn(cfg).expect("node starts")).collect()
}

/// Long enough for several heartbeats, each of which would prompt a node
/// that is behind to fetch: for checking that something does *not* happen.
fn several_heartbeats() -> Duration {
    Duration::from_millis(5 * TEST_HEARTBEAT_MS)
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-consensus-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn keyed_resubmission_returns_the_original_slot() {
    let dir = temp_dir("keys");
    let nodes = cluster(3, &[Some("s"), Some("s"), Some("s")], &dir);
    let wait = Duration::from_secs(10);
    let (slot_a, id_a) = nodes[0].submit_wait_keyed("a", Some("k1".into()), wait).expect("committed");
    // The same key at the same node, and at another node (which only learns
    // the key from the log), both answer with the first commit.
    assert_eq!(nodes[0].submit_wait_keyed("a again", Some("k1".into()), wait), Ok((slot_a, id_a)));
    assert_eq!(nodes[2].submit_wait_keyed("a elsewhere", Some("k1".into()), wait), Ok((slot_a, id_a)));
    let (slot_b, _) = nodes[1].submit_wait("b", wait).expect("committed");
    assert_ne!(slot_a, slot_b);
    // Node 2 may not have learnt slot 0 when it took "a elsewhere", in which
    // case that command raced into the log too.  Whether or not it did, the
    // applied stream holds only "a" and "b": a repeat is delivered as a
    // duplicate, never as an entry.
    let mut applied = Vec::new();
    let mut duplicates = Vec::new();
    for event in nodes[0].subscribe(0) {
        let haplak_consensus::Feed::Slot(event) = event else { continue };
        for (c, dup) in event.entry.cmds.into_iter().zip(event.duplicates) {
            if dup {
                duplicates.push(c.text);
            } else {
                applied.push(c.text);
            }
        }
        if applied.last().is_some_and(|t| t == "b") {
            break;
        }
    }
    assert_eq!(applied, vec!["a".to_string(), "b".to_string()]);
    assert!(duplicates.iter().all(|t| t == "a elsewhere"), "duplicates {duplicates:?}");
    let raw = nodes[0].log();
    assert_eq!(raw.len(), 2 + duplicates.len(), "raw log {raw:?}, duplicates {duplicates:?}");
    for n in nodes {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_node_with_the_wrong_secret_is_ignored() {
    let dir = temp_dir("secret");
    let nodes = cluster(3, &[Some("right"), Some("right"), Some("wrong")], &dir);
    let wait = Duration::from_secs(10);
    // Nodes 0 and 1 are a quorum of three and commit without node 2.
    nodes[0].submit_wait("x", wait).expect("committed by the two nodes that share the secret");
    eventually(5, "node 1 learns the decision", || nodes[1].log() == ["x"]);
    // Node 2 can neither be told about the decision nor fetch it, however
    // many heartbeats (which would prompt a fetch) go by.
    std::thread::sleep(several_heartbeats());
    assert!(nodes[2].log().is_empty(), "the node with the wrong secret learnt the log");
    assert!(nodes[2].submit_wait("y", Duration::from_millis(800)).is_err(), "it cannot get anything committed either");
    for n in nodes {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// An encrypting cluster commits, and a node restarted into it while it is
/// idle (default heartbeat, 10 s) still catches up at once: its handshakes
/// carry its new incarnation, so its peers start new sessions to it at once.
#[test]
fn an_encrypted_cluster_commits_and_a_restarted_node_rejoins_at_once() {
    let dir = temp_dir("encrypted");
    let cfgs = configs(3, &dir, |_, cfg| {
        cfg.timing = haplak_consensus::Timing::default();
        cfg.secret = Some("s3cret".into());
        cfg.encrypt = true;
    });
    let mut nodes: Vec<Option<NodeHandle>> = cfgs.iter().map(|c| Some(haplak_consensus::spawn(c.clone()).expect("node starts"))).collect();
    let wait = Duration::from_secs(10);
    nodes[0].as_ref().unwrap().submit_wait("before", wait).expect("committed");
    eventually(5, "node 2 learns the first command", || nodes[2].as_ref().unwrap().log() == ["before"]);
    nodes[2].take().unwrap().shutdown().unwrap();
    nodes[0].as_ref().unwrap().submit_wait("while down", wait).expect("committed by nodes 0 and 1");
    let started = Instant::now();
    nodes[2] = Some(haplak_consensus::spawn(cfgs[2].clone()).expect("restarts"));
    eventually(2, "the restarted node has the whole log", || nodes[2].as_ref().unwrap().log().len() == 2);
    // And it can be reached: it takes part in committing.
    nodes[1].take().unwrap().shutdown().unwrap();
    nodes[2].as_ref().unwrap().submit_wait("after", wait).expect("committed by nodes 0 and 2");
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    for n in nodes.into_iter().flatten() {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Encryption is turned on one node at a time: encrypting and signing nodes
/// (with the same secret) work together, and a node with the wrong secret
/// is ignored whether it encrypts or not.
#[test]
fn encrypting_and_signing_nodes_mix() {
    let dir = temp_dir("mixed");
    let nodes = cluster_with(3, &dir, |i, cfg| {
        cfg.secret = Some("s3cret".into());
        cfg.encrypt = i != 2;
    });
    let wait = Duration::from_secs(10);
    nodes[0].submit_wait("from an encrypting node", wait).expect("committed");
    nodes[2].submit_wait("from a signing node", wait).expect("committed");
    eventually(5, "every node learns both", || nodes.iter().all(|n| n.log().len() == 2));
    for n in nodes {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);

    let dir = temp_dir("encrypted-wrong-secret");
    let nodes = cluster_with(3, &dir, |i, cfg| {
        cfg.secret = Some(if i == 2 { "wrong" } else { "right" }.into());
        cfg.encrypt = true;
    });
    nodes[0].submit_wait("x", wait).expect("committed by the two nodes that share the secret");
    std::thread::sleep(several_heartbeats());
    assert!(nodes[2].log().is_empty(), "the node with the wrong secret learnt the log");
    for n in nodes {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_single_node_cluster_commits_and_survives_a_restart() {
    let dir = temp_dir("single");
    let node = cluster(1, &[None], &dir).remove(0);
    for (k, text) in ["one", "two", "three"].into_iter().enumerate() {
        let (slot, _) = node.submit_wait(text, Duration::from_secs(5)).expect("commits");
        assert_eq!(slot, k as u64);
    }
    node.shutdown().unwrap();
    // The restarted node reloads its log and carries on after it.
    let node = cluster(1, &[None], &dir).remove(0);
    assert_eq!(node.log(), vec!["one", "two", "three"]);
    let (slot, _) = node.submit_wait("four", Duration::from_secs(5)).expect("commits");
    assert_eq!(slot, 3);
    node.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// With the default heartbeat (10 s), a node restarted into an idle cluster
/// still catches up at once: it announces its length on starting, and the
/// peers with longer logs answer straight away.
#[test]
fn a_restarted_node_catches_up_at_once_on_an_idle_cluster() {
    let dir = temp_dir("restart-idle");
    let cfgs = configs(3, &dir, |_, cfg| cfg.timing = haplak_consensus::Timing::default());
    let mut nodes: Vec<Option<NodeHandle>> = cfgs.iter().map(|c| Some(haplak_consensus::spawn(c.clone()).expect("node starts"))).collect();
    let wait = Duration::from_secs(10);
    nodes[0].as_ref().unwrap().submit_wait("before", wait).expect("committed");
    eventually(5, "node 2 learns the first command", || nodes[2].as_ref().unwrap().log() == ["before"]);
    nodes[2].take().unwrap().shutdown().unwrap();
    for k in 0..3 {
        nodes[0].as_ref().unwrap().submit_wait(format!("while down {k}"), wait).expect("committed by nodes 0 and 1");
    }
    // Idle nodes heartbeat only every 10 s, but nodes started one after
    // another have all heard from each other (by the hellos they answer).
    for n in [&nodes[0], &nodes[1]] {
        let n = n.as_ref().unwrap();
        assert!(n.status().last_heard().iter().all(Option::is_some), "n{} heard from every node", n.id());
    }
    let started = Instant::now();
    nodes[2] = Some(haplak_consensus::spawn(cfgs[2].clone()).expect("restarts"));
    eventually(2, "the restarted node hears from both peers", || nodes[2].as_ref().unwrap().status().last_heard().iter().all(Option::is_some));
    // Nothing else is submitted, and the next heartbeat is 10 s away.
    eventually(2, "the restarted node has the whole log", || nodes[2].as_ref().unwrap().log().len() == 4);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    for n in nodes.into_iter().flatten() {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_even_cluster_does_not_start() {
    let cfg = NodeConfig { peers: peers(2), data_dir: Some(temp_dir("even")), quiet: true, ..NodeConfig::default() };
    let err = haplak_consensus::spawn(cfg).err().expect("two nodes are refused");
    assert!(err.to_string().contains("odd number of nodes"), "{err}");
}

#[test]
fn a_node_from_another_cluster_is_ignored() {
    let dir = temp_dir("cluster");
    // The same secret (none) and the same addresses, but node 2 belongs to another cluster.
    let nodes = cluster_with(3, &dir, |i, cfg| cfg.cluster = if i == 2 { "other".into() } else { "this".into() });
    let wait = Duration::from_secs(10);
    nodes[0].submit_wait("x", wait).expect("committed by nodes 0 and 1");
    std::thread::sleep(several_heartbeats());
    assert!(nodes[2].log().is_empty(), "the node from another cluster learnt the log");
    assert!(nodes[2].status().last_heard()[0].is_none(), "it never accepted a frame from node 0");
    for n in nodes {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clients_submit_on_the_client_port_and_are_turned_away_from_the_peer_port() {
    let dir = temp_dir("client");
    // Port 0: an ephemeral client port, the same one on 127.0.0.1 and ::1.
    let node = cluster_with(1, &dir, |_, cfg| cfg.client_port = Some(0)).remove(0);
    let addrs = node.client_addrs().to_vec();
    assert!(addrs.iter().all(|a| a.ip().is_loopback()), "{addrs:?}");
    assert!(addrs.iter().any(|a| a.is_ipv4()), "{addrs:?}");
    for (k, addr) in addrs.iter().enumerate() {
        let (slot, _) = haplak_consensus::client::submit(*addr, &format!("via {addr}"), None, Duration::from_secs(5)).expect("committed");
        assert_eq!(slot, k as u64);
    }
    let err = haplak_consensus::client::submit(node.addr(), "via the peer port", None, Duration::from_secs(5)).unwrap_err();
    assert!(err.contains("client port"), "{err}");
    assert_eq!(node.log().len(), addrs.len());
    node.shutdown().unwrap();
    // Without client_port there is no client listener.
    let node = cluster(1, &[None], &dir).remove(0);
    assert!(node.client_addrs().is_empty());
    node.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oversize_commands_and_strangers_on_the_peer_port_are_turned_away() {
    use std::io::{Read, Write};
    let dir = temp_dir("limits");
    let node = cluster_with(1, &dir, |_, cfg| cfg.client_port = Some(0)).remove(0);
    let client = node.client_addrs()[0];
    let big = "x".repeat(haplak_consensus::core::types::MAX_COMMAND_BYTES + 1);
    let err = haplak_consensus::client::submit(client, &big, None, Duration::from_secs(5)).unwrap_err();
    assert!(err.contains("at most"), "{err}");
    assert!(node.submit_wait(big, Duration::from_secs(5)).is_err());
    // A frame declared larger than any legitimate one: closed at once.
    let mut s = std::net::TcpStream::connect(node.addr()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(&(1u32 << 30).to_be_bytes()).unwrap();
    assert_eq!(s.read(&mut [0u8; 16]).unwrap_or(0), 0, "closed");
    // A connection that never sends a valid frame: closed after a few seconds.
    let started = Instant::now();
    let mut s = std::net::TcpStream::connect(node.addr()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
    s.write_all(b"\0\0\0\x05hello").unwrap();
    assert_eq!(s.read(&mut [0u8; 16]).unwrap_or(0), 0, "closed");
    assert!(started.elapsed() >= Duration::from_secs(4), "not before the grace period");
    assert_eq!(node.log().len(), 0);
    node.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_subscriber_that_does_not_read_does_not_stall_the_node() {
    let dir = temp_dir("subscriber");
    let node = cluster(1, &[None], &dir).remove(0);
    let events = node.subscribe(0);
    // More slots than the subscription's channel holds, with nobody reading.
    for k in 0..1500 {
        let (slot, _) = node.submit_wait(format!("c{k}"), Duration::from_secs(5)).expect("still committing");
        assert_eq!(slot, k);
    }
    assert_eq!(node.entries().len(), 1500, "the node still answers its handle");
    // Reading now, the subscriber gets every slot, in order.
    let slots: Vec<u64> = events.iter().filter_map(|e| if let haplak_consensus::Feed::Slot(e) = e { Some(e.slot) } else { None }).take(1500).collect();
    assert_eq!(slots, (0..1500).collect::<Vec<_>>());
    node.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_node_that_sees_a_conflicting_decision_stops() {
    use haplak_consensus::core::frame::{Framer, Stream};
    use haplak_consensus::core::msg::Msg;
    use haplak_consensus::core::types::{CmdId, Command, Entry};
    let dir = temp_dir("conflict");
    // Only node 0 runs; the test speaks for node 1, from node 1's address.
    let peers = peers(3);
    let cfg = NodeConfig { id: 0, peers: peers.clone(), data_dir: Some(dir.join("n0")), quiet: true, secret: Some("s".into()), ..NodeConfig::default() };
    let node = haplak_consensus::spawn(cfg).expect("node starts");
    let me = std::net::UdpSocket::bind(peers[1].addr).unwrap();
    let framer = Framer::new(Some(b"s"), haplak_consensus::config::DEFAULT_CLUSTER, 1);
    let entry = |text: &str| Entry { at: 0, by: 1, cmds: vec![Command { id: CmdId { node: 1, inc: 1, seq: 0 }, key: None, text: text.into(), items: Vec::new() }] };
    let send = |ctr: u64, text: &str| {
        let frame = framer.seal(0, 1, Stream::Datagram, ctr, Default::default(), &Msg::Decided { slot: 0, entry: entry(text) });
        me.send_to(&frame, peers[0].addr).unwrap();
    };
    send(0, "a");
    eventually(5, "node 0 learns slot 0", || node.log() == ["a"]);
    send(1, "b");
    eventually(5, "node 0 stops", || node.submit_wait("x", Duration::from_secs(1)) == Err("node has stopped".into()));
    let err = node.join().expect_err("the node stopped with an error");
    assert!(err.to_string().contains("conflicting decision for slot 0"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_status_shows_the_cluster_from_one_node() {
    let dir = temp_dir("status");
    // Every node's peer list names node 1.
    let nodes = cluster_with(3, &dir, |_, cfg| cfg.peers[1].name = Some("f00".into()));
    let status = || nodes[0].status().snapshot();
    eventually(10, "every node is heard from", || status().functioning() == 3);
    nodes[0].submit("hello").recv_timeout(Duration::from_secs(10)).expect("a reply").expect("committed");
    eventually(10, "the entry is in node 0's log", || status().log_len >= 1);
    let s = status();
    assert_eq!((s.id, s.name.as_deref(), s.cluster.as_str(), s.nodes.len()), (0, None, "haplak", 3));
    assert!(s.quorum() && s.incarnation >= 1 && s.known_decided >= s.log_len, "{s:?}");
    assert_eq!(s.alive_ms, TEST_HEARTBEAT_MS * 5 / 2);
    assert_eq!((s.nodes[0].last_heard_ms, s.nodes[1].name.as_deref()), (Some(0), Some("f00")));
    assert_eq!(nodes[1].status().snapshot().name.as_deref(), Some("f00"), "node 1's own name");
    let json = serde_json::to_value(&s).unwrap();
    assert_eq!(json["nodes"][1]["name"], "f00");
    // Round trips, from the timestamps frames carry: under a second on loopback.
    eventually(10, "round trips to both peers are measured", || status().nodes.iter().filter(|n| n.rtt_us.is_some()).count() == 2);
    let s = status();
    assert_eq!((s.nodes[0].rtt_us, s.nodes[0].rtt_min_us), (None, None), "none to itself");
    for n in &s.nodes[1..] {
        let (rtt, min) = (n.rtt_us.unwrap(), n.rtt_min_us.expect("a recent minimum"));
        assert!(rtt < 1_000_000 && min < 1_000_000, "{n:?}");
    }

    // Two nodes stop: node 0 soon sees no quorum.
    let mut nodes = nodes;
    nodes.pop().unwrap().shutdown().unwrap();
    nodes.pop().unwrap().shutdown().unwrap();
    eventually(10, "node 0 sees the others stop", || !nodes[0].status().snapshot().quorum());
    let s = nodes[0].status().snapshot();
    assert_eq!(s.nodes.iter().map(|n| n.functioning).collect::<Vec<_>>(), [true, false, false]);
    nodes.pop().unwrap().shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A command submitted without a quorum, which no quorum can decide, must not
/// stop the cluster deciding once a quorum is back without the last nodes.
/// (A returning node used to promise a floor, above the command's stamp, for
/// the slot where the nodes left up held the command: it then refused the
/// command, which they could neither get decided nor abandon as stale, so the
/// slot waited for every node.)  The command is decided too, before the next.
fn below_quorum_then_back(n: usize) {
    let dir = temp_dir(&format!("below-quorum-{n}"));
    let cfgs = configs(n, &dir, |_, cfg| cfg.timing = haplak_consensus::Timing::default());
    let mut nodes: Vec<_> = cfgs.iter().map(|c| haplak_consensus::spawn(c.clone()).expect("node starts")).collect();
    nodes[0].submit_wait("before", Duration::from_secs(10)).expect("committed");
    // Down to one node short of a quorum: n0 (and n1, with five).
    let up = n / 2;
    for node in nodes.drain(up..).rev() {
        node.shutdown().unwrap();
    }
    eventually(10, "node 0 sees no quorum", || !nodes[0].status().snapshot().quorum());
    // Longer than the floor margin, so a returning node's floor would be
    // above the command's stamp.
    let alone = nodes[0].submit_wait_with_keyed("alone", Some("k-alone".into()), Vec::new(), Duration::from_secs(3));
    assert!(alone.is_err(), "nothing is decided without a quorum: {alone:?}");
    nodes.push(haplak_consensus::spawn(cfgs[up].clone()).expect("restarts"));
    eventually(10, "node 0 sees a quorum again", || nodes[0].status().snapshot().quorum());
    let started = Instant::now();
    nodes[0].submit_wait("after", Duration::from_secs(10)).expect("committed by a bare quorum");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(nodes[0].log(), ["before", "alone", "after"]);
    eventually(5, "every node up has the same log", || nodes.iter().all(|n| n.log() == ["before", "alone", "after"]));
    for node in nodes {
        node.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_command_tried_without_a_quorum_does_not_stop_the_cluster() {
    below_quorum_then_back(3);
}

#[test]
fn a_command_tried_without_a_quorum_does_not_stop_a_five_node_cluster() {
    below_quorum_then_back(5);
}

/// An idle cluster's subscribers hear agreed time move on, from the floor
/// promises every heartbeat carries, close behind true time and never
/// ahead of it, encrypted or not.
#[test]
fn subscribers_hear_agreed_time_while_idle() {
    for encrypt in [false, true] {
        let dir = temp_dir(&format!("agreed-time-{encrypt}"));
        let nodes = cluster_with(3, &dir, |_, c| {
            c.secret = Some("s".into());
            c.encrypt = encrypt;
        });
        nodes[1].submit_wait("one", Duration::from_secs(10)).expect("committed");
        let feed = nodes[0].subscribe(0);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut times = Vec::new();
        while times.len() < 3 && Instant::now() < deadline {
            if let Ok(haplak_consensus::Feed::AgreedTime { next, time }) = feed.recv_timeout(Duration::from_secs(1)) {
                assert_eq!(next, 1, "after the one slot");
                times.push(time);
            }
        }
        assert!(times.len() >= 3, "encrypt {encrypt}: times {times:?}");
        assert!(times.windows(2).all(|w| w[0] < w[1]) && times.iter().all(|t| t % 1_000 == 0), "{times:?}");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let last = *times.last().unwrap();
        assert!(last <= now && now - last < 5_000, "encrypt {encrypt}: agreed {last}, now {now}");
        for n in nodes {
            n.shutdown().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Nodes on different addresses of one host (as the demos run them, or a
/// multi-homed server) commit a command too large for a datagram: their
/// TCP connections leave from their own addresses, which peers check.
#[test]
fn nodes_on_their_own_addresses_commit_over_tcp() {
    let dir = temp_dir("own-addresses");
    let ports = free_ports(3);
    let peers: Vec<Peer> = (0..3).map(|i| Peer::new(i as NodeId, SocketAddr::from(([127, 0, 0, 60 + i as u8], ports[i])))).collect();
    let nodes: Vec<NodeHandle> = (0..3)
        .map(|i| {
            let cfg = NodeConfig {
                id: i as NodeId,
                peers: peers.clone(),
                data_dir: Some(dir.join(format!("n{i}"))),
                quiet: true,
                timing: haplak_consensus::Timing { heartbeat_ms: TEST_HEARTBEAT_MS, ..haplak_consensus::Timing::default() },
                ..NodeConfig::default()
            };
            haplak_consensus::spawn(cfg).expect("node starts")
        })
        .collect();
    let big = "x".repeat(5_000);
    let (slot, _) = nodes[1].submit_wait(big.clone(), Duration::from_secs(10)).expect("committed over TCP");
    eventually(10, "every node has it", || nodes.iter().all(|n| n.entries().get(slot as usize).is_some_and(|e| e.cmds[0].text == big)));
    for n in nodes {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}
