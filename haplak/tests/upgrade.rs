//! What a release would do with another's data: `check-upgrade`'s answer, for a running node
//! and a stopped one, and what happens when the release is started anyway. And a node that
//! can't follow the log says so.

use haplak::axum::Router;
use haplak::db::Models;
use haplak::testing::{cluster, http};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// `examples/versions.rs`, built.
fn program() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let built = Command::new(env!("CARGO")).args(["build", "-q", "-p", "haplak", "--example", "versions"]).status().unwrap();
        assert!(built.success());
        // That is target/tmp, and the example is in target/debug/examples.
        Path::new(env!("CARGO_TARGET_TMPDIR")).with_file_name("debug").join("examples/versions")
    })
}

/// One node on its own files, whose program can be replaced.
struct Node {
    dir: PathBuf,
    addr: SocketAddr,
    running: Option<Child>,
}

impl Node {
    fn new(name: &str) -> Node {
        let dir = std::env::temp_dir().join(format!("haplak-upgrade-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let port = || TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let (peer, addr) = (port(), port());
        std::fs::write(dir.join("secret"), "a test node's secret, long enough to sign with").unwrap();
        let config = serde_json::json!({
            "node": {"id": 0, "quiet": true, "secret": haplak_consensus::TEST_SECRET, "data_dir": dir.join("log"), "peers": [{"id": 0, "addr": peer}]},
            "db": {"path": dir.join("things.redb")},
            "http": addr,
            "secret_file": dir.join("secret"),
        });
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        Node { dir, addr, running: None }
    }

    fn command(&self, release: &str, args: &[&str]) -> Command {
        let mut c = Command::new(program());
        c.env("RELEASE", release).args(args).arg("--config").arg(self.dir.join("config.json"));
        c
    }

    async fn start(&mut self, release: &str) {
        self.running = Some(self.command(release, &[]).stdout(Stdio::null()).spawn().unwrap());
        let until = Instant::now() + Duration::from_secs(20);
        while !http(self.addr, "GET", "/up", None, &[]).await.is_ok_and(|r| r.status == 200) {
            assert!(Instant::now() < until, "release {release} doesn't serve");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Stops it as systemd does.
    fn stop(&mut self) {
        let mut child = self.running.take().unwrap();
        assert!(Command::new("kill").arg(child.id().to_string()).status().unwrap().success());
        assert!(child.wait().unwrap().success());
    }

    async fn get(&self, path: &str) -> String {
        http(self.addr, "GET", path, None, &[]).await.unwrap().body
    }

    /// `check-upgrade`'s exit code and words.
    fn check(&self, release: &str) -> (i32, String) {
        let out = self.command(release, &["check-upgrade"]).output().unwrap();
        (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap())
    }

    /// Every release's answer about version 1's data.
    fn check_all(&self) {
        for (release, code, says) in [
            ("1", 0, "its data is kept"),
            ("2", 10, "Thing: version 1 to 2, rewriting 2 rows"),
            ("2-unread", 20, ".migrate::<Thing>()"),
            ("1-changed", 20, "Thing: changed, but still version 1 (its fields, index colour is new): give it version 2"),
        ] {
            let (got, text) = self.check(release);
            assert!(got == code && text.contains(says), "{release}: {got}, {text}");
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        if let Some(mut c) = self.running.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_says_what_it_would_do_before_it_does_it() {
    let mut node = Node::new("releases");
    assert_eq!(node.check("2").0, 0, "no data yet");
    node.start("1").await;
    assert_eq!((node.get("/add/cup").await, node.get("/add/pot").await), ("added".into(), "added".into()));
    node.check_all();
    let contents = node.command("2", &["check-upgrade", "--contents"]).output().unwrap();
    assert!(String::from_utf8(contents.stdout).unwrap().starts_with("n0 holds:\n    Thing: 2 rows\n"));
    node.stop();
    node.check_all();

    // Started anyway, those it said would be refused are, and nothing changes.
    for (release, says) in [("2-unread", "doesn't say how to read them"), ("1-changed", "defined differently")] {
        let out = node.command(release, &[]).output().unwrap();
        let text = String::from_utf8(out.stderr).unwrap();
        assert!(!out.status.success() && text.contains(says), "{release}: {text}");
    }
    node.check_all();

    // The one that migrates it does; then the older release is the one refused.
    node.start("2").await;
    assert_eq!(node.get("/count").await, "2");
    let until = Instant::now() + Duration::from_secs(20);
    while node.check("2").0 != 0 {
        assert!(Instant::now() < until, "still migrating: {}", node.check("2").1);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(node.check("2-unread").0, 0, "nothing older is left to read");
    let (code, text) = node.check("1");
    assert!(code == 20 && text.contains("is this an older release?"), "{text}");
    let json: serde_json::Value = serde_json::from_slice(&node.command("1", &["check-upgrade", "--json"]).output().unwrap().stdout).unwrap();
    assert_eq!((json["verdict"].as_str(), json["node"].as_u64()), (Some("refuse"), Some(0)));
    node.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_cannot_follow_the_log_is_not_up() {
    let cluster = cluster("halted", 1, || haplak::App::new(Models::new()), |_| Ok(Router::new())).await;
    let (addr, running) = (cluster.addr(0), &cluster.nodes[0]);
    assert!(tokio::time::timeout(Duration::from_millis(500), running.failed()).await.is_err(), "nothing is wrong yet");
    // What a newer release, writing another log format, would do to it.
    let _answer = running.context.db.node().submit(r#"{"format":99,"writes":[]}"#);
    let why = tokio::time::timeout(Duration::from_secs(10), running.failed()).await.expect("it stops");
    assert!(why.contains("transaction format 99 is newer than this code"), "{why}");
    let up = http(addr, "GET", "/up", None, &[]).await.unwrap();
    assert!(up.status == 503 && up.body.contains("\"state\":\"stopped\""), "{} {}", up.status, up.body);
}
