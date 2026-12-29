//! For an app's tests (the `testing` feature): its cluster in this process, each node
//! started as in production ([`App::start`]), and HTTP and live-page clients to drive it.
//!
//! ```ignore
//! #[tokio::test(flavor = "multi_thread")]
//! async fn a_login_works_on_every_node() {
//!     let cluster = haplak::testing::cluster("login", 3, shop::app, shop::router).await;
//!     let reply = haplak::testing::post(cluster.addr(0), "/register", &[("username", "ann"), ..]).await;
//!     let cookie = haplak::testing::session_cookie(&reply);
//!     let home = haplak::testing::http(cluster.addr(2), "GET", "/", Some(&cookie), &[]).await.unwrap();
//!     assert!(home.body.contains("Welcome, ann."));
//!     cluster.stop().await;
//! }
//! ```

use crate::app::{App, Context, Running};
use crate::config::Config;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

pub use haplak_db::testing::{agreed_time, run_deadlines};
pub use haplak_view::testing::{HttpReply, LiveClient, Outcome, TestFile, http};

/// The secret a test cluster's nodes share.
pub const SECRET: &str = "a Haplak test cluster's secret, long enough";

/// A cluster of an app in this process.
pub struct Cluster {
    pub nodes: Vec<Running>,
    /// Its nodes' files (removed by [`Cluster::stop`]).
    pub dir: PathBuf,
    /// Every email any node sent (with `mail`).
    #[cfg(feature = "mail")]
    pub mail: haplak_mail::Memory,
}

impl Cluster {
    /// Node `i`'s address.
    pub fn addr(&self, i: usize) -> SocketAddr {
        self.nodes[i].addr
    }

    /// Every node's address, in node order.
    pub fn addrs(&self) -> Vec<SocketAddr> {
        self.nodes.iter().map(|n| n.addr).collect()
    }

    /// Stops node `i`, then starts it again on its own files and peer port, running the
    /// app `app()` makes, with `router`: a node restarted, or upgraded to newer code, as in a
    /// rolling upgrade. It serves on a new HTTP port ([`Cluster::addr`] gives it). Returns
    /// once it serves. Drop any clone of the node's `Arc<Database>` first: its file stays
    /// locked while any handle to it lives.
    pub async fn restart<R>(&mut self, i: usize, app: impl Fn() -> App, router: R)
    where
        R: Fn(&Context) -> Result<axum::Router, String> + Clone + Send + 'static,
    {
        let old = self.nodes.remove(i);
        let config = old.context.config.clone();
        old.stop().await.expect("a test node stops");
        // The stopped node lets go of its peer port a moment after `stop` returns.
        let mut last_error = String::new();
        for _ in 0..50 {
            let app = app();
            #[cfg(feature = "mail")]
            let app = app.mail_transport(std::sync::Arc::new(self.mail.clone()));
            match app.start(config.clone(), router.clone()).await {
                Ok(node) => {
                    self.nodes.insert(i, node);
                    return;
                }
                Err(e) if e.to_string().contains("in use") || e.to_string().contains("already open") => {
                    last_error = e.to_string();
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(e) => panic!("node {i} didn't start again: {e}"),
            }
        }
        panic!("node {i} didn't start again: {last_error}");
    }

    /// Stops every node, then removes their files.
    pub async fn stop(self) {
        for node in self.nodes {
            node.stop().await.expect("a test node stops");
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A port free for both UDP and TCP just now (QuePaxa's peers use both).
pub fn free_port() -> u16 {
    loop {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").expect("a UDP socket");
        let port = udp.local_addr().expect("its address").port();
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// `n` nodes of the app `app()` makes, serving `router` on ports of their own, sharing a
/// secret and (with `mail`) one `Memory` for their email. Its files are in a new directory
/// under the system's, named after `name`. Returns once every node serves: their databases
/// open together, once a quorum is up. If another process takes a port meanwhile, it starts
/// again on others. The cluster's name is its directory's, so it never mixes with another.
pub async fn cluster<R>(name: &str, n: u16, app: impl Fn() -> App, router: R) -> Cluster
where
    R: Fn(&Context) -> Result<axum::Router, String> + Clone + Send + 'static,
{
    cluster_with(name, n, app, router, |_| {}).await
}

/// As [`cluster`], each node's config first changed by `configure`: its `app` settings, say
/// (`config.node.id` says which node it is).
pub async fn cluster_with<R>(name: &str, n: u16, app: impl Fn() -> App, router: R, configure: impl Fn(&mut Config)) -> Cluster
where
    R: Fn(&Context) -> Result<axum::Router, String> + Clone + Send + 'static,
{
    static CLUSTERS: AtomicU32 = AtomicU32::new(0);
    let mut last_error = String::new();
    for _ in 0..5 {
        // Its directory, and its cluster's name, so that its nodes drop what another test's send
        // them: both have the same secret, and may have been given the same port.
        let unique = format!("haplak-{name}-{}-{}", std::process::id(), CLUSTERS.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(&unique);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a test directory");
        std::fs::write(dir.join("secret"), SECRET).expect("the secret");
        #[cfg(feature = "mail")]
        let mail = haplak_mail::Memory::default();
        let peers: Vec<_> = (0..n).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
        let starting: Vec<_> = (0..n)
            .map(|i| {
                let mut config = Config::default();
                config.node.id = i;
                config.node.cluster = unique.clone();
                config.node.peers = peers.clone();
                config.node.data_dir = Some(dir.join(format!("n{i}")));
                config.node.quiet = true;
                config.node.secret = Some(haplak_consensus::TEST_SECRET.into());
                config.db.path = dir.join(format!("n{i}.redb"));
                config.http = "127.0.0.1:0".parse().expect("an address");
                config.secret_file = dir.join("secret");
                configure(&mut config);
                let app = app();
                #[cfg(feature = "mail")]
                let app = app.mail_transport(std::sync::Arc::new(mail.clone()));
                tokio::spawn(app.start(config, router.clone()))
            })
            .collect();
        let mut nodes = Vec::new();
        for started in starting {
            match started.await.expect("a node's start") {
                Ok(node) => nodes.push(node),
                Err(e) => last_error = e.to_string(),
            }
        }
        if nodes.len() == n as usize {
            return Cluster {
                nodes,
                dir,
                #[cfg(feature = "mail")]
                mail,
            };
        }
        for node in nodes {
            let _ = node.stop().await;
        }
        let _ = std::fs::remove_dir_all(&dir);
        if !last_error.contains("in use") {
            break;
        }
    }
    panic!("the test cluster didn't start: {last_error}");
}

/// The CSRF token of a page (from its `<meta name="csrf-token">`).
pub async fn csrf(addr: SocketAddr, path: &str) -> String {
    let page = http(addr, "GET", path, None, &[]).await.expect("the page");
    assert_eq!(page.status, 200, "{path}: {}", page.body);
    let start = page.body.find("name=\"csrf-token\" content=\"").expect("a csrf meta tag") + 27;
    page.body[start..].split('"').next().expect("the token").to_string()
}

/// Posts a form to `path` with that page's CSRF token, without a session.
pub async fn post(addr: SocketAddr, path: &str, form: &[(&str, &str)]) -> HttpReply {
    let token = csrf(addr, path).await;
    let mut fields = vec![("_csrf_token", token.as_str())];
    fields.extend_from_slice(form);
    http(addr, "POST", path, None, &fields).await.expect("the reply")
}

/// Posts a form to `path` with a session cookie (and a CSRF token from `/login`, which every
/// app with `auth` has).
pub async fn post_with(addr: SocketAddr, cookie: &str, path: &str, form: &[(&str, &str)]) -> HttpReply {
    let token = csrf(addr, "/login").await;
    let mut fields = vec![("_csrf_token", token.as_str())];
    fields.extend_from_slice(form);
    http(addr, "POST", path, Some(cookie), &fields).await.expect("the reply")
}

/// The `session=..` cookie a reply set, for the next requests.
pub fn session_cookie(reply: &HttpReply) -> String {
    format!("session={}", reply.cookie("session").expect("a session cookie"))
}
