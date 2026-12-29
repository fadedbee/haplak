//! A five-node cluster with DNS, queried over real UDP and TCP sockets.
#![cfg(feature = "dns")]

use haplak_consensus::pure::dns::wire::{Message, Name, RData, NOERROR, SERVFAIL, TYPE_A, TYPE_AAAA, TYPE_NS};
use haplak_consensus::dns::{DnsConfig, NodeAddr};
use haplak_consensus::{NodeConfig, NodeHandle, Peer};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::time::Duration;

mod common;
use common::{eventually, free_ports};

const N: usize = 5;

/// Every node's config, on free ports, and where each serves DNS.
fn configs(dir: &std::path::Path) -> (Vec<NodeConfig>, Vec<SocketAddr>) {
    let ports = free_ports(2 * N);
    let local = |port: u16| SocketAddr::from(([127, 0, 0, 1], port));
    let peers: Vec<Peer> = (0..N).map(|i| Peer::new(i as haplak_consensus::NodeId, local(ports[i]))).collect();
    let dns: Vec<SocketAddr> = ports[N..].iter().map(|&p| local(p)).collect();
    // The served addresses are documentation ranges: they are data here, not where anything listens.
    let addrs: Vec<NodeAddr> = (0..N as haplak_consensus::NodeId)
        .flat_map(|id| [NodeAddr { id, ip: format!("192.0.2.{}", 10 + id).parse().unwrap() }, NodeAddr { id, ip: format!("2001:db8::{}", 10 + id).parse().unwrap() }])
        .collect();
    let cfgs = (0..N)
        .map(|i| NodeConfig {
            id: i as haplak_consensus::NodeId,
            peers: peers.clone(),
            data_dir: Some(dir.join(format!("n{i}"))),
            quiet: true,
            secret: Some(haplak_consensus::TEST_SECRET.into()),
            // Fast heartbeats, so that a dead node drops out quickly.
            timing: haplak_consensus::Timing { heartbeat_ms: 100, ..haplak_consensus::Timing::default() },
            dns: Some(DnsConfig { addrs: addrs.clone(), listen: vec![dns[i]], alive_ms: Some(300), ..DnsConfig::default() }),
            ..NodeConfig::default()
        })
        .collect();
    (cfgs, dns)
}

/// Starts the cluster on free ports: the nodes, and where each serves DNS.
fn start(dir: &std::path::Path) -> (Vec<Option<NodeHandle>>, Vec<SocketAddr>) {
    let (cfgs, dns) = configs(dir);
    let nodes = cfgs
        .into_iter()
        .enumerate()
        .map(|(i, cfg)| {
            let node = haplak_consensus::spawn(cfg).expect("node starts");
            assert_eq!(node.dns_addrs(), &[dns[i]]);
            Some(node)
        })
        .collect();
    (nodes, dns)
}

fn udp(server: SocketAddr, name: &str, qtype: u16) -> Message {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    sock.send_to(&Message::query(77, Name::parse(name).unwrap(), qtype).encode(), server).unwrap();
    let mut buf = [0u8; 4096];
    let n = sock.recv(&mut buf).expect("a reply");
    let m = Message::parse(&buf[..n]).unwrap();
    assert_eq!(m.header.id, 77);
    m
}

fn tcp(server: SocketAddr, names: &[(&str, u16)]) -> Vec<Message> {
    let mut s = TcpStream::connect(server).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    // Several queries on one connection.
    names
        .iter()
        .map(|(name, qtype)| {
            let q = Message::query(5, Name::parse(name).unwrap(), *qtype).encode();
            s.write_all(&(q.len() as u16).to_be_bytes()).unwrap();
            s.write_all(&q).unwrap();
            let mut len = [0u8; 2];
            s.read_exact(&mut len).unwrap();
            let mut buf = vec![0u8; u16::from_be_bytes(len) as usize];
            s.read_exact(&mut buf).unwrap();
            Message::parse(&buf).unwrap()
        })
        .collect()
}

/// The addresses answered, in the answer's order.
fn ips(m: &Message) -> Vec<String> {
    m
        .answers
        .iter()
        .filter_map(|r| match &r.data {
            RData::A(ip) => Some(ip.to_string()),
            RData::Aaaa(ip) => Some(ip.to_string()),
            _ => None,
        })
        .collect()
}

fn cname(m: &Message) -> Option<String> {
    m.answers.iter().find_map(|r| match &r.data {
        RData::Cname(n) => Some(n.to_string()),
        _ => None,
    })
}

#[test]
fn serves_the_cluster_its_nodes_and_its_leader() {
    let dir = std::env::temp_dir().join(format!("haplak-consensus-dns-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut nodes, dns) = start(&dir);
    let zone = "cluster.example.com";
    let v4 = |ids: &[haplak_consensus::NodeId]| ids.iter().map(|i| format!("192.0.2.{}", 10 + i)).collect::<Vec<_>>();
    let v6 = |ids: &[haplak_consensus::NodeId]| ids.iter().map(|i| format!("2001:db8::{}", 10 + i)).collect::<Vec<_>>();

    // The answering node first, then the rest (by round trip, which on one machine is noise).
    let first_then = |mut got: Vec<String>| {
        let head = got.first().cloned();
        got.sort();
        (head, got)
    };
    // Once heartbeats have gone round, every node lists all five, itself first.
    for (i, &server) in dns.iter().enumerate() {
        eventually(5, "every node is heard", || first_then(ips(&udp(server, zone, TYPE_A))) == (Some(v4(&[i as u16])[0].clone()), v4(&[0, 1, 2, 3, 4])));
    }
    assert_eq!(first_then(ips(&udp(dns[3], "www.cluster.example.com", TYPE_AAAA))), (Some(v6(&[3])[0].clone()), v6(&[0, 1, 2, 3, 4])));
    // A node that says it can't serve lists itself last, until it can again.
    nodes[3].as_ref().unwrap().set_serving(false);
    assert_eq!(ips(&udp(dns[3], zone, TYPE_A)).last(), Some(&v4(&[3])[0]));
    nodes[3].as_ref().unwrap().set_serving(true);
    assert_eq!(ips(&udp(dns[3], zone, TYPE_A)).first(), Some(&v4(&[3])[0]));
    let r = udp(dns[1], "node3.cluster.example.com", TYPE_A);
    assert_eq!((r.rcode(), r.header.aa, ips(&r)), (NOERROR, true, v4(&[3])));
    let r = udp(dns[2], "leader.cluster.example.com", TYPE_AAAA);
    assert_eq!((cname(&r).as_deref(), ips(&r)), (Some("node0.cluster.example.com"), v6(&[0])));
    assert_eq!(udp(dns[0], zone, TYPE_NS).answers.len(), N);
    // TCP, several queries on one connection.
    let rs = tcp(dns[4], &[(zone, TYPE_AAAA), ("node0.cluster.example.com", TYPE_A)]);
    assert_eq!((first_then(ips(&rs[0])), ips(&rs[1])), ((Some(v6(&[4])[0].clone()), v6(&[0, 1, 2, 3, 4])), v4(&[0])));

    // A dead node drops out of the cluster's addresses, but keeps its own name.
    nodes[4].take().unwrap().shutdown().unwrap();
    eventually(5, "node 4 is no longer listed", || first_then(ips(&udp(dns[1], zone, TYPE_A))) == (Some(v4(&[1])[0].clone()), v4(&[0, 1, 2, 3])));
    assert_eq!(ips(&udp(dns[1], "node4.cluster.example.com", TYPE_A)), v4(&[4]));

    // The leader dies.  The cluster is idle, so nobody replaces it: SERVFAIL.
    nodes[0].take().unwrap().shutdown().unwrap();
    eventually(5, "the dead leader gives SERVFAIL", || udp(dns[1], "leader.cluster.example.com", TYPE_A).rcode() == SERVFAIL);
    // Commands get the next slots decided by hedging; node 1, next in rank
    // after node 0, wins them and so leads PIPELINE slots later.
    let n1 = nodes[1].as_ref().unwrap();
    for k in 0..12 {
        n1.submit_wait(format!("cmd-{k}"), Duration::from_secs(10)).expect("committed without node 0");
    }
    eventually(5, "node 1 leads", || cname(&udp(dns[1], "leader.cluster.example.com", TYPE_A)).as_deref() == Some("node1.cluster.example.com"));

    for n in nodes.into_iter().flatten() {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_a_dns_config_nothing_is_served() {
    let dir = std::env::temp_dir().join(format!("haplak-consensus-dns-test-off-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let peers = vec![Peer::new(0, SocketAddr::from(([127, 0, 0, 1], free_ports(1)[0])))];
    let node = haplak_consensus::spawn(NodeConfig { peers, data_dir: Some(dir.clone()), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..NodeConfig::default() }).unwrap();
    assert!(node.dns_addrs().is_empty());
    node.submit_wait("x", Duration::from_secs(5)).unwrap();
    node.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

fn txt(m: &Message) -> Vec<String> {
    let mut v: Vec<String> = m
        .answers
        .iter()
        .filter_map(|r| match &r.data {
            RData::Txt(t) => Some(t.iter().map(|s| String::from_utf8_lossy(s).into_owned()).collect::<String>()),
            _ => None,
        })
        .collect();
    v.sort();
    v
}

/// Records the application sets are served by the node they're set on, until
/// they're replaced; a DKIM key's worth of text needs TCP, or EDNS.
#[test]
fn application_records_are_served_until_replaced() {
    use haplak_consensus::AppRecord;
    use haplak_consensus::pure::dns::wire::{TYPE_MX, TYPE_TXT};
    let dir = std::env::temp_dir().join(format!("haplak-consensus-dns-test-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (cfgs, dns) = configs(&dir);
    let node = haplak_consensus::spawn(cfgs[0].clone()).unwrap();
    let key = format!("v=DKIM1; k=rsa; p={}", "A".repeat(700));
    let selector = "hkr1._domainkey.example.org";
    node.set_records(&[AppRecord::mx("", 300, 10, "www.cluster.example.com"), AppRecord::txt(selector, 300, &key)]).unwrap();
    let mx = udp(dns[0], "cluster.example.com", TYPE_MX);
    assert!(matches!(&mx.answers[0].data, RData::Mx { preference: 10, exchange } if exchange.to_string() == "www.cluster.example.com"));
    let owner = format!("{selector}.cluster.example.com");
    assert!(udp(dns[0], &owner, TYPE_TXT).header.tc);
    assert_eq!(txt(&tcp(dns[0], &[(&owner, TYPE_TXT)])[0]), std::slice::from_ref(&key));
    // A bad set changes nothing; a good one replaces everything.
    assert!(node.set_records(&[AppRecord::txt("a..b", 5, "x")]).is_err());
    assert_eq!(udp(dns[0], "cluster.example.com", TYPE_MX).answers.len(), 1);
    node.set_records(&[]).unwrap();
    assert_eq!(udp(dns[0], &owner, TYPE_TXT).rcode(), haplak_consensus::pure::dns::wire::NXDOMAIN);
    node.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Each node sets its own records; every node's DNS serves all of them, a
/// restarted node gets them again, and clearing withdraws them everywhere.
#[test]
fn txt_records_set_on_one_node_are_served_by_every_node() {
    let dir = std::env::temp_dir().join(format!("haplak-consensus-dns-test-txt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (cfgs, dns) = configs(&dir);
    let mut nodes: Vec<Option<NodeHandle>> = cfgs.iter().map(|c| Some(haplak_consensus::spawn(c.clone()).unwrap())).collect();
    let name = "_acme-challenge.www.cluster.example.com";
    let rec = |v: &str| haplak_consensus::TxtRecord { name: name.into(), value: v.into(), ttl_ms: 60_000 };
    let set = |i: usize, v: &str| nodes[i].as_ref().unwrap().set_txt(vec![rec(v)]).unwrap();
    let (g1, g3) = (set(1, "from-1"), set(3, "from-3"));
    let status = |i: usize| nodes[i].as_ref().unwrap().status();
    eventually(10, "every node holds both", || status(1).txt_acked(g1).iter().all(|&a| a) && status(3).txt_acked(g3).iter().all(|&a| a));
    for server in &dns {
        assert_eq!(txt(&udp(*server, name, haplak_consensus::pure::dns::wire::TYPE_TXT)), ["from-1", "from-3"], "{server}");
    }
    // A restarted node starts with nothing, and is sent the records again.
    nodes[0].take().unwrap().shutdown().unwrap();
    let again = haplak_consensus::spawn(cfgs[0].clone()).unwrap();
    eventually(10, "the restarted node holds both", || again.status().txt_records().len() == 2);
    assert_eq!(txt(&udp(dns[0], name, haplak_consensus::pure::dns::wire::TYPE_TXT)), ["from-1", "from-3"]);
    // Clearing withdraws a node's records everywhere.
    let handle = nodes[3].as_ref().unwrap().txt_handle().unwrap();
    let cleared = handle.set(vec![]).unwrap();
    eventually(10, "the clearing reached everyone", || handle.status().txt_acked(cleared).iter().all(|&a| a));
    assert_eq!(txt(&udp(dns[2], name, haplak_consensus::pure::dns::wire::TYPE_TXT)), ["from-1"]);
    assert!(nodes[1].as_ref().unwrap().set_txt(vec![haplak_consensus::TxtRecord { ttl_ms: 0, ..rec("x") }]).is_err());
    again.shutdown().unwrap();
    for n in nodes.into_iter().flatten() {
        n.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}
