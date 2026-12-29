//! End to end against Pebble, Let's Encrypt's test ACME server.
//!
//! Pebble asks only node 0's DNS for the challenges, so nodes 1 and 2 get
//! certificates only if their challenge records reach node 0 by peer
//! message.  Without Pebble (see [`haplak_tls::testing`]) the tests
//! say so and pass.

use haplak_tls::testing::{free_tcp_ports, tls_exchange, Pebble};
use haplak_tls::Tls;
use haplak_consensus::dns::DnsConfig;
use haplak_consensus::{NodeConfig, NodeHandle, Peer};
use rustls::pki_types::CertificateDer;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::time::{Duration, Instant};

const N: usize = 3;
const ZONE: &str = "cluster.example.com";

fn eventually(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn test_dir(what: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-tls-{what}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn local(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

struct Node {
    cfg: NodeConfig,
    node: Option<NodeHandle>,
    tls: Option<Tls>,
}

/// A TLS handshake with `tls` as `name`, trusting `roots`: the chain served.
fn handshake(tls: &Tls, name: &str, roots: &rustls::RootCertStore) -> Result<Vec<CertificateDer<'static>>, String> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let roots = roots.clone();
    let name = name.to_string();
    let client = std::thread::spawn(move || tls_exchange(addr, &name, &roots, b"ping").map_err(|e| e.to_string()));
    let (tcp, _) = listener.accept().unwrap();
    if let Ok(mut s) = tls.accept(tcp) {
        let mut ping = [0u8; 4];
        if s.read_exact(&mut ping).is_ok() {
            let _ = s.write_all(b"pong");
            s.conn.send_close_notify();
            let _ = s.flush();
        }
    }
    let (chain, reply) = client.join().unwrap()?;
    assert_eq!(reply, b"pong");
    Ok(chain)
}

#[test]
fn every_node_gets_its_own_certificate_from_pebble() {
    let dir = test_dir("pebble");
    let ports = free_tcp_ports(2 * N).unwrap();
    let peers: Vec<Peer> = (0..N).map(|i| Peer::new(i as haplak_consensus::NodeId, local(ports[i]))).collect();
    let dns: Vec<SocketAddr> = ports[N..].iter().map(|&p| local(p)).collect();
    let Some(pebble) = Pebble::start(&dir, dns[0]).unwrap() else {
        eprintln!("skipped: no Pebble (set PEBBLE, or put it at tools/bin/pebble)");
        return;
    };
    let www = ["www.cluster.example.com"];
    let mut nodes: Vec<Node> = (0..N)
        .map(|i| {
            let cfg = NodeConfig {
                id: i as haplak_consensus::NodeId,
                peers: peers.clone(),
                data_dir: Some(dir.join(format!("n{i}"))),
                quiet: true,
                timing: haplak_consensus::Timing { heartbeat_ms: 200, ..haplak_consensus::Timing::default() },
                dns: Some(DnsConfig { listen: vec![dns[i]], ..DnsConfig::default() }),
                secret: Some(haplak_consensus::TEST_SECRET.into()),
                ..NodeConfig::default()
            }
            .normalise()
            .unwrap();
            let node = haplak_consensus::spawn(cfg.clone()).unwrap();
            let tls = haplak_tls::start(pebble.tls_config(&www), &cfg, &node).unwrap();
            assert!(!tls.has_certificate(), "nothing held yet");
            Node { cfg, node: Some(node), tls: Some(tls) }
        })
        .collect();
    eventually(90, "every node has a certificate", || nodes.iter().all(|n| n.tls.as_ref().unwrap().has_certificate()));

    // Each node's certificate is its own, with the shared name and its own.
    let mut keys = std::collections::BTreeSet::new();
    for (i, n) in nodes.iter().enumerate() {
        let state = n.tls.as_ref().unwrap().state_dir().to_path_buf();
        let held = haplak_tls::store::Store::open(&state).unwrap().load().unwrap().unwrap();
        let mut names = held.info.names.clone();
        names.sort();
        assert_eq!(names, [format!("node{i}.{ZONE}"), format!("www.{ZONE}")]);
        keys.insert(std::fs::read(state.join("privkey.pem")).unwrap());
        assert!(held.chain.len() >= 2, "the leaf and its issuer");
    }
    assert_eq!(keys.len(), N, "no key is shared");
    // The challenge records were withdrawn everywhere.
    eventually(10, "the challenge records are gone", || nodes.iter().all(|n| n.node.as_ref().unwrap().status().txt_records().is_empty()));

    // A real handshake, checked against Pebble's root, for either name.
    let roots = pebble.roots().unwrap();
    let tls1 = nodes[1].tls.as_ref().unwrap();
    let served = handshake(tls1, "www.cluster.example.com", &roots).expect("node 1 serves www");
    assert_eq!(haplak_tls::pure::der::cert_info(&served[0]).unwrap().names.len(), 2);
    handshake(tls1, "node1.cluster.example.com", &roots).expect("and its own name");
    assert!(handshake(tls1, "node2.cluster.example.com", &roots).is_err(), "but not another node's");

    // Restarted, a node serves what it holds at once, and orders nothing.
    let n1 = &mut nodes[1];
    n1.tls.take().unwrap().shutdown();
    let before = std::fs::read(dir.join("n1/tls/fullchain.pem")).unwrap();
    let again = haplak_tls::start(pebble.tls_config(&www), &n1.cfg, n1.node.as_ref().unwrap()).unwrap();
    assert!(again.has_certificate(), "at once");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    assert!(again.not_after().is_some_and(|t| t > now), "its expiry is known, and in the future");
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(std::fs::read(dir.join("n1/tls/fullchain.pem")).unwrap(), before, "no new order");
    assert_eq!(std::fs::read_to_string(dir.join("n1/tls/directory")).unwrap().trim(), pebble.tls_config(&www).directory, "where it came from");
    n1.tls = Some(again);

    // A certificate from another ACME server (staging, before production
    // was chosen, say), or kept before the server was recorded, is replaced
    // at once, and served meanwhile.
    let n0 = &mut nodes[0];
    n0.tls.take().unwrap().shutdown();
    let before = std::fs::read(dir.join("n0/tls/fullchain.pem")).unwrap();
    std::fs::write(dir.join("n0/tls/directory"), "https://acme-staging.example/directory\n").unwrap();
    let tls0 = haplak_tls::start(pebble.tls_config(&www), &n0.cfg, n0.node.as_ref().unwrap()).unwrap();
    assert!(tls0.has_certificate(), "the old certificate is served meanwhile");
    eventually(60, "node 0 has a certificate from this server", || {
        std::fs::read(dir.join("n0/tls/fullchain.pem")).unwrap() != before
            && std::fs::read_to_string(dir.join("n0/tls/directory")).is_ok_and(|d| d.trim() == pebble.tls_config(&www).directory)
    });
    handshake(&tls0, "www.cluster.example.com", &roots).expect("the new one is served");
    n0.tls = Some(tls0);

    // Changing the names orders a new certificate, served without a restart.
    let n2 = &mut nodes[2];
    n2.tls.take().unwrap().shutdown();
    let tls2 = haplak_tls::start(pebble.tls_config(&["www.cluster.example.com", "api.cluster.example.com"]), &n2.cfg, n2.node.as_ref().unwrap()).unwrap();
    assert!(tls2.has_certificate(), "the old certificate is served meanwhile");
    eventually(60, "node 2 serves api too", || handshake(&tls2, "api.cluster.example.com", &roots).is_ok());

    // The app changes the names while running: several changes make one order, and a node
    // that restarts keeps them.
    let handle = tls2.handle();
    handle.set_extra_names(&["one.cluster.example.com".into()]).unwrap();
    handle.set_extra_names(&["one.cluster.example.com".into(), "TWO.cluster.example.com".into()]).unwrap();
    assert!(handle.set_extra_names(&["bad name".into()]).is_err());
    assert!(handle.set_extra_names(&(0..100).map(|i| format!("n{i}.cluster.example.com")).collect::<Vec<_>>()).unwrap_err().contains("at most 100"));
    let count = |tls: &Tls| haplak_tls::store::Store::open(tls.state_dir()).unwrap().load().unwrap().unwrap().info.names.len();
    let before = std::fs::read(dir.join("n2/tls/fullchain.pem")).unwrap();
    eventually(60, "node 2 has a new certificate", || std::fs::read(dir.join("n2/tls/fullchain.pem")).unwrap() != before && count(&tls2) != 3);
    assert_eq!(count(&tls2), 5, "www, api, node2, one and two, in one order");
    assert!(handle.names().contains(&"two.cluster.example.com".to_string()));
    handshake(&tls2, "two.cluster.example.com", &roots).expect("served without a restart");
    tls2.shutdown();
    let tls2 = haplak_tls::start(pebble.tls_config(&["www.cluster.example.com", "api.cluster.example.com"]), &n2.cfg, n2.node.as_ref().unwrap()).unwrap();
    assert_eq!(tls2.names().len(), 5, "kept over the restart");
    n2.tls = Some(tls2);

    for n in nodes {
        n.tls.unwrap().shutdown();
        n.node.unwrap().shutdown().unwrap();
    }
    drop(pebble);
    if std::env::var_os("KEEP_TEST_DIR").is_some() {
        eprintln!("kept {}", dir.display());
    } else {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The control: with Pebble asking a DNS server that is not there, no
/// certificate is issued (so the test above really did validate by DNS),
/// and the node keeps trying.
#[test]
fn without_the_challenge_records_nothing_is_issued() {
    let dir = test_dir("pebble-none");
    let ports = free_tcp_ports(3).unwrap();
    // Nothing answers DNS on ports[2].
    let Some(pebble) = Pebble::start(&dir, local(ports[2])).unwrap() else {
        eprintln!("skipped: no Pebble (set PEBBLE, or put it at tools/bin/pebble)");
        return;
    };
    let cfg = NodeConfig {
        peers: vec![Peer::new(0, local(ports[0]))],
        data_dir: Some(dir.join("n0")),
        quiet: true,
        dns: Some(DnsConfig { listen: vec![local(ports[1])], ..DnsConfig::default() }),
        secret: Some(haplak_consensus::TEST_SECRET.into()),
        ..NodeConfig::default()
    }
    .normalise()
    .unwrap();
    let node = haplak_consensus::spawn(cfg.clone()).unwrap();
    let tls = haplak_tls::start(pebble.tls_config(&["www.cluster.example.com"]), &cfg, &node).unwrap();
    let invalid = || std::fs::read_to_string(&pebble.log).unwrap_or_default().matches("set INVALID").count();
    eventually(60, "pebble reports a failed validation", || invalid() >= 1);
    // Each order has two names (www and node0), so a third failure means a retry.
    eventually(30, "the node tries again", || invalid() >= 3);
    assert!(!tls.has_certificate());
    tls.shutdown();
    node.shutdown().unwrap();
    drop(pebble);
    let _ = std::fs::remove_dir_all(&dir);
}
