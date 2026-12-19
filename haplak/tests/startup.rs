//! A cluster's nodes coming up one by one: a node waits for a quorum before writing anything,
//! however long that takes, rather than giving up after a write's timeout (5 seconds) and
//! exiting, which on real hosts set systemd restarting every node in turn.

use haplak::db::Models;
use std::net::{TcpListener, UdpSocket};
use std::time::{Duration, Instant};

/// A port free for both TCP and UDP, as a node's peer port needs.
fn free_port() -> u16 {
    loop {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        if UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn config(dir: &std::path::Path, id: u16, peers: &[u16]) -> haplak::Config {
    let peers: Vec<_> = peers.iter().enumerate().map(|(i, port)| serde_json::json!({"id": i, "addr": format!("127.0.0.1:{port}")})).collect();
    serde_json::from_value(serde_json::json!({
        "node": {"id": id, "quiet": true, "data_dir": dir.join(format!("n{id}")), "peers": peers},
        "db": {"path": dir.join(format!("n{id}.redb"))},
        "http": "127.0.0.1:0",
        "secret_file": dir.join("secret"),
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_started_alone_waits_for_a_quorum() {
    let dir = std::env::temp_dir().join(format!("haplak-startup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("secret"), "a test cluster's secret, long enough to sign with").unwrap();
    let peers = [free_port(), free_port(), free_port()];
    let start = |id: u16| {
        let config = config(&dir, id, &peers);
        tokio::spawn(haplak::App::new(Models::new()).start(config, |_| Ok(haplak::axum::Router::new())))
    };

    // Once together, so the cluster has recorded its models: as on hosts deployed once already,
    // a restarted node's first write is then its own, with a write's timeout.
    let (n0, n1) = (start(0), start(1));
    n0.await.unwrap().expect("node 0 starts").stop().await.unwrap();
    n1.await.unwrap().expect("node 1 starts").stop().await.unwrap();

    // Node 0 alone again: no quorum, so it waits, well past a write's timeout. (A stopped
    // node lets go of its database file and peer port a moment after `stop` returns, so a
    // start that fails at once on those is tried again, as `Cluster::restart` does.)
    let n0 = loop {
        let n0 = start(0);
        tokio::time::sleep(Duration::from_millis(300)).await;
        if !n0.is_finished() {
            break n0;
        }
        let e = n0.await.unwrap().err().expect("node 0 can't serve alone").to_string();
        assert!(e.contains("already open") || e.contains("in use"), "{e}");
    };
    let began = Instant::now();
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(!n0.is_finished(), "node 0 still waiting, not failed");

    // A second node makes a quorum of three: both start.
    let n1 = start(1);
    let (n0, n1) = (n0.await.unwrap().expect("node 0 starts"), n1.await.unwrap().expect("node 1 starts"));
    assert!(began.elapsed() >= Duration::from_secs(7));
    n0.stop().await.unwrap();
    n1.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
