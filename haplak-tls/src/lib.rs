//! TLS for webservers that embed a QuePaxa node: each node keeps its own
//! certificate from Let's Encrypt (or any ACME server), and serves HTTPS
//! with it.
//!
//! * **Per-node keys.**  Each node has its own ACME account, key and
//!   certificate; no key ever leaves the node or enters the log.  Each
//!   certificate carries the shared names (such as `www.<zone>`) and the
//!   node's own names (`node<ID>.<zone>`, and `<NAME>.<zone>` when the peer
//!   has a name), which makes every node's set of names distinct, so the
//!   nodes do not share Let's Encrypt's limit on duplicate certificates.
//! * **DNS-01 through the cluster's own DNS.**  The ACME server may ask any
//!   of the cluster's name servers for a challenge record, so a node's
//!   records are served by every node: haplak-consensus shares them with short-lived
//!   peer messages ([`haplak_consensus::NodeHandle::set_txt`]), and the order goes
//!   ahead once every node holds them.
//! * **Renewal** follows ACME Renewal Information (RFC 9773) when the server
//!   offers it, and otherwise comes two thirds of the way through a
//!   certificate's lifetime.  A new certificate is used from the next
//!   handshake, written to `privkey.pem` and `fullchain.pem` for other
//!   servers, and announced by an optional deploy hook.
//!
//! ```no_run
//! # fn demo(node_cfg: haplak_consensus::NodeConfig, tls_cfg: haplak_tls::TlsConfig) -> std::io::Result<()> {
//! let node_cfg = node_cfg.normalise().map_err(std::io::Error::other)?;
//! let node = haplak_consensus::spawn(node_cfg.clone())?;
//! let tls = haplak_tls::start(tls_cfg, &node_cfg, &node)?;
//! let listener = std::net::TcpListener::bind("0.0.0.0:443")?;
//! for tcp in listener.incoming() {
//!     // Fails while there is no certificate yet.
//!     if let Ok(stream) = tls.accept(tcp?) {
//!         // Read the request from `stream`, write the response.
//!     }
//! }
//! # Ok(()) }
//! ```
//!
//! The pure parts (the ACME order, renewal timing, the formats) are in
//! [`core`].

pub mod acme;
pub mod config;
pub mod core;
pub mod https;
mod manager;
pub mod store;
pub mod testing;
pub mod tls;

pub use config::{TlsConfig, LETS_ENCRYPT, LETS_ENCRYPT_STAGING};
/// The rustls this crate uses, for building on [`Tls::server_config`].
pub use rustls;
pub use tls::{Acceptor, CertResolver, TlsStream};

use manager::{Manager, Stop};
use haplak_consensus::{NodeConfig, NodeHandle};
use rustls::ServerConfig;
use std::io;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// How long a client may take over the TLS handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// A node's certificates, kept current by a thread of their own.
pub struct Tls {
    resolver: Arc<CertResolver>,
    config: Arc<ServerConfig>,
    stop: Arc<Stop>,
    thread: Option<JoinHandle<()>>,
    state_dir: PathBuf,
    names: Vec<String>,
}

/// Starts keeping a certificate for the node `node`, whose (normalised)
/// config is `node_cfg`.  A certificate already in the state directory is
/// served at once; ordering a new one happens in the background.
pub fn start(cfg: TlsConfig, node_cfg: &NodeConfig, node: &NodeHandle) -> io::Result<Tls> {
    let cfg = cfg.normalise(node_cfg).map_err(io::Error::other)?;
    let dns = node_cfg.dns.as_ref().expect("normalise checks for dns");
    let names = cfg.identifiers(node_cfg);
    let state_dir = cfg.state_dir.clone().expect("normalise sets state_dir");
    let store = store::Store::open(&state_dir)?;
    let key = acme::AccountIndex::from_pkcs8(&store.account_key()?)?;
    let client = acme::Client::new(https::Https::new(cfg.ca_file.as_deref())?, key);
    let resolver = Arc::new(CertResolver::default());
    let tag = format!("[{} tls]", node_cfg.tag());
    match store.load() {
        Ok(Some(held)) => resolver.set(&held).map_err(io::Error::other)?,
        Ok(None) => {}
        Err(e) => eprintln!("{tag} ignoring the certificate held: {e}"),
    }
    for n in &names {
        if let Some(cname) = names::cname_needed(n, &dns.zone)
            && !node_cfg.quiet
        {
            println!("{tag} {n} is outside the zone {}: its DNS needs  {cname}", dns.zone);
        }
    }
    let stop = Arc::new(Stop::default());
    let manager = Manager {
        names: names.clone(),
        zone: dns.zone.clone(),
        tag,
        quiet: node_cfg.quiet,
        store,
        client,
        txt: node.txt_handle()?,
        alive: Duration::from_millis(dns.alive_ms.unwrap_or(haplak_consensus::dns::default_alive_ms(node_cfg.timing.heartbeat_ms))),
        resolver: resolver.clone(),
        stop: stop.clone(),
        cfg,
    };
    let thread = std::thread::Builder::new().name("acme".into()).spawn(move || manager.run())?;
    Ok(Tls { config: tls::server_config(resolver.clone()), resolver, stop, thread: Some(thread), state_dir, names })
}

use crate::core::names;

impl Tls {
    /// A rustls server config that always uses the current certificate.
    pub fn server_config(&self) -> Arc<ServerConfig> {
        self.config.clone()
    }

    /// The resolver behind [`Tls::server_config`], for building another config.
    pub fn resolver(&self) -> Arc<CertResolver> {
        self.resolver.clone()
    }

    pub fn has_certificate(&self) -> bool {
        self.resolver.has_certificate()
    }

    /// When the certificate served expires, in unix seconds; `None` while
    /// there is none.
    pub fn not_after(&self) -> Option<i64> {
        self.resolver.not_after()
    }

    /// The names this node's certificate carries.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Where the account key, `privkey.pem` and `fullchain.pem` are kept.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Completes the server side of a TLS handshake on an accepted
    /// connection (failing while there is no certificate).
    pub fn accept(&self, tcp: TcpStream) -> io::Result<TlsStream> {
        self.acceptor().accept(tcp)
    }

    /// A cheap, cloneable handle for accepting connections on other
    /// threads; it does not keep the renewal thread running.
    pub fn acceptor(&self) -> Acceptor {
        Acceptor { config: self.config.clone(), resolver: self.resolver.clone(), timeout: HANDSHAKE_TIMEOUT }
    }

    /// Stops the renewal thread, abandoning any order in progress.
    pub fn shutdown(mut self) {
        self.stop.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Tls {
    fn drop(&mut self) {
        self.stop.stop();
    }
}
