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
        "node": {"id": id, "quiet": true, "secret": haplak_consensus::TEST_SECRET, "data_dir": dir.join(format!("n{id}")), "peers": peers},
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
    // Both started before either stops: node 1's first write needs node 0.
    let (n0, n1) = (start(0), start(1));
    let (n0, n1) = (n0.await.unwrap().expect("node 0 starts"), n1.await.unwrap().expect("node 1 starts"));
    n0.stop().await.unwrap();
    n1.stop().await.unwrap();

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

/// A node tells its DNS whether it serves, as `/up` judges: so it lists itself first while it
/// does, and last once it has lost its quorum; and a few seconds later tells its pages to leave.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_tells_its_dns_whether_it_serves() {
    let dir = std::env::temp_dir().join(format!("haplak-serving-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("secret"), "a test cluster's secret, long enough to sign with").unwrap();
    let peers = [free_port(), free_port(), free_port()];
    let start = |id: u16| {
        let config = config(&dir, id, &peers);
        tokio::spawn(haplak::App::new(Models::new()).start(config, |_| Ok(haplak::axum::Router::new())))
    };
    let (n0, n1) = (start(0), start(1));
    let (n0, n1) = (n0.await.unwrap().expect("node 0 starts"), n1.await.unwrap().expect("node 1 starts"));
    let serves = |n: &haplak::Running| n.context.db.node().status().serves();
    assert!(serves(&n0) && serves(&n1));
    // Node 1 goes: node 0 alone has no quorum, so it no longer serves, within a few seconds.
    n1.stop().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while serves(&n0) {
        assert!(Instant::now() < deadline, "node 0 still says it serves, alone");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // A few seconds later it tells its live pages to leave, once another node can take them.
    let stopped_serving = Instant::now();
    let pages = n0.context.sessions.pages().clone();
    while pages.leaving().is_none() {
        assert!(Instant::now() < deadline, "node 0's pages not told to leave");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(pages.leaving(), Some(haplak::view::Leave::CannotServe));
    assert!(stopped_serving.elapsed() >= Duration::from_secs(2), "not at the first sign of trouble");
    n0.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// `App::on_start`'s work runs on each node as it starts, in order, with its database open and
/// before its router is built; and an error from it stops the node from starting.
#[tokio::test(flavor = "multi_thread")]
async fn start_up_work_runs_before_the_router_and_can_stop_the_start() {
    use std::sync::{Arc, Mutex};
    let dir = std::env::temp_dir().join(format!("haplak-on-start-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("secret"), "a test cluster's secret, long enough to sign with").unwrap();
    let peers = [free_port()];

    let done = Arc::new(Mutex::new(Vec::new()));
    let (first, second, router) = (done.clone(), done.clone(), done.clone());
    let app = haplak::App::new(Models::new())
        .on_start(move |ctx| {
            assert!(ctx.db.node().status().serves(), "the database is open, and the node serves");
            first.lock().unwrap().push(format!("first on n{}", ctx.node));
            Ok(())
        })
        .on_start(move |_| {
            second.lock().unwrap().push("second".into());
            Ok(())
        });
    let n0 = app
        .start(config(&dir, 0, &peers), move |_| {
            router.lock().unwrap().push("router".into());
            Ok(haplak::axum::Router::new())
        })
        .await
        .expect("node 0 starts");
    assert_eq!(*done.lock().unwrap(), ["first on n0", "second", "router"]);
    n0.stop().await.unwrap();

    // Work that fails stops the start, with its error, and the router is never built.
    let built = Arc::new(Mutex::new(false));
    let b = built.clone();
    let failed = loop {
        let app = haplak::App::new(Models::new()).on_start(|_| Err("the catalogue can't be filled".into()));
        let b = b.clone();
        let e = app
            .start(config(&dir, 0, &peers), move |_| {
                *b.lock().unwrap() = true;
                Ok(haplak::axum::Router::new())
            })
            .await
            .err()
            .expect("node 0 doesn't start")
            .to_string();
        // As above: a stopped node lets go of its files and port a moment after `stop`.
        if e.contains("already open") || e.contains("in use") {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        break e;
    };
    assert!(failed.contains("the catalogue can't be filled"), "{failed}");
    assert!(!*built.lock().unwrap(), "no router once the start-up work failed");
    let _ = std::fs::remove_dir_all(&dir);
}
