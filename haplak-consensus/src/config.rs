//! Node configuration.  The same struct is read from a JSON config file,
//! built from command-line arguments (via clap), or constructed directly by a
//! program embedding the library.

use crate::pure::node::CoreParams;
use crate::pure::params::Timing;
use crate::pure::types::{valid_cluster_size, NodeId};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

pub const DEFAULT_NODES: usize = 5;
pub const DEFAULT_BASE_PORT: u16 = 7000;
pub const DEFAULT_SEED: u64 = 1;
/// The IPv6 minimum MTU (1280) less the IPv6 and UDP headers: datagrams
/// this size are never fragmented.  A `Record` with ten 32-byte commands fits.
pub const DEFAULT_UDP_LIMIT: usize = 1232;
pub const DEFAULT_CLUSTER: &str = "haplak";

/// One cluster member.  Its UDP socket and TCP listener share `addr`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub id: NodeId,
    pub addr: SocketAddr,
    /// A name for the node besides `node{id}`, such as `f00`: one DNS label
    /// (letters, digits and '-'), unique in the cluster.  It is served in
    /// DNS beside the node's `node{id}` name, put on the node's certificate,
    /// and shown in logs and web pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Peer {
    /// A peer with no name.
    pub fn new(id: NodeId, addr: SocketAddr) -> Self {
        Peer { id, addr, name: None }
    }
}

/// Parses `ID=HOST:PORT` or `ID=HOST:PORT,NAME`, as used by `--peer`.  (No
/// address contains a comma, IPv6 ones included.)
pub fn parse_peer(s: &str) -> Result<Peer, String> {
    let (id, rest) = s.split_once('=').ok_or_else(|| format!("expected ID=HOST:PORT or ID=HOST:PORT,NAME, got {s:?}"))?;
    let (addr, name) = match rest.split_once(',') {
        Some((addr, name)) => (addr, Some(name.trim().to_string())),
        None => (rest, None),
    };
    Ok(Peer {
        id: id.trim().parse().map_err(|e| format!("bad peer id {id:?}: {e}"))?,
        addr: addr.trim().parse().map_err(|e| format!("bad peer address {addr:?}: {e}"))?,
        name,
    })
}

/// Checks a node's name (one DNS label of letters, digits and '-', not
/// starting or ending with '-', as certificates need), and lower-cases it.
fn check_name(name: &str) -> Result<String, String> {
    let ok = (1..=63).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if ok { Ok(name.to_ascii_lowercase()) } else { Err(format!("the node name {name:?} must be 1 to 63 letters, digits and '-', not starting or ending with '-'")) }
}

/// The default cluster: `DEFAULT_NODES` nodes on 127.0.0.1, ports 7000 upwards.
pub fn default_peers() -> Vec<Peer> {
    (0..DEFAULT_NODES)
        .map(|i| Peer::new(i as NodeId, SocketAddr::from(([127, 0, 0, 1], DEFAULT_BASE_PORT + i as u16))))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct NodeConfig {
    /// This node's id, which must appear in the peer list.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = 0))]
    pub id: NodeId,
    /// Directory holding the log, recorder state and incarnation number [default: haplak-consensus-data/n{id}].
    #[cfg_attr(feature = "cli", arg(long))]
    pub data_dir: Option<PathBuf>,
    /// Seed for the in-module pseudo-random number generator.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = DEFAULT_SEED))]
    pub seed: u64,
    /// A cluster member as ID=HOST:PORT, or ID=HOST:PORT,NAME to give it a name
    /// besides node{ID}; repeat for every node, including this one
    /// [default: 5 nodes on 127.0.0.1:7000-7004].
    #[cfg_attr(feature = "cli", arg(long = "peer", value_name = "ID=HOST:PORT[,NAME]", value_parser = parse_peer))]
    pub peers: Vec<Peer>,
    /// Peer frames shorter than this many bytes go by UDP; longer ones over the
    /// persistent TCP connection to the peer.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = DEFAULT_UDP_LIMIT))]
    pub udp_limit: usize,
    /// fsync the log and recorder state on every write (survives power loss, not just process death).
    #[cfg_attr(feature = "cli", arg(long))]
    pub fsync: bool,
    /// Do not print protocol events to stdout.
    #[cfg_attr(feature = "cli", arg(long))]
    pub quiet: bool,
    /// The cluster's name.  Every peer frame carries it, and frames from
    /// another cluster are dropped, so clusters that share a secret do not mix.  Every node must use the same value.
    #[cfg_attr(feature = "cli", arg(long, default_value = DEFAULT_CLUSTER))]
    pub cluster: String,
    /// Shared secret, of at least 32 bytes: every peer frame is a JWS signed
    /// with HS256 (HMAC-SHA256), or encrypted with keys agreed through the
    /// secret (see `encrypt`), and any other is dropped.  Every node must use
    /// the same value, and none starts without this or `secret_file`.  On the
    /// command line it can be seen by other users of the host (in `ps`);
    /// prefer --secret-file.
    #[cfg_attr(feature = "cli", arg(long))]
    pub secret: Option<String>,
    /// A file holding the shared secret (its contents, less one trailing
    /// newline), instead of giving the secret itself.
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH", conflicts_with = "secret"))]
    pub secret_file: Option<PathBuf>,
    /// Encrypt this node's peer frames, with keys agreed every two minutes in
    /// handshakes authenticated by the secret, and erased soon after.  Frames
    /// are then binary, not readable JSON.  Every node accepts encrypted and
    /// signed frames alike, so a cluster can turn this on one node at a time.
    #[cfg_attr(feature = "cli", arg(long))]
    pub encrypt: bool,
    /// Accept client submissions over TCP on this port, on 127.0.0.1 and ::1
    /// only.  Without it there is no client listener (programs embedding the
    /// node submit through its handle).
    #[cfg_attr(feature = "cli", arg(long))]
    pub client_port: Option<u16>,
    #[cfg_attr(feature = "cli", command(flatten))]
    pub timing: Timing,
    /// Blobs (files) kept beside the log.
    #[cfg_attr(feature = "cli", command(flatten))]
    pub blobs: BlobsConfig,
    /// The log's segments, and how much of it to keep when the application
    /// compacts it.
    #[cfg_attr(feature = "cli", command(flatten))]
    pub compaction: CompactionConfig,
    /// DNS for the cluster: served only when present (`"dns": {}` for every
    /// default, or `--dns`).
    #[cfg(feature = "dns")]
    #[cfg_attr(feature = "cli", command(flatten))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns: Option<crate::dns::DnsConfig>,
}

impl Default for NodeConfig {
    fn default() -> Self {
        NodeConfig {
            id: 0,
            data_dir: None,
            seed: DEFAULT_SEED,
            peers: Vec::new(),
            udp_limit: DEFAULT_UDP_LIMIT,
            fsync: false,
            quiet: false,
            cluster: DEFAULT_CLUSTER.to_string(),
            secret: None,
            secret_file: None,
            encrypt: false,
            client_port: None,
            timing: Timing::default(),
            blobs: BlobsConfig::default(),
            compaction: CompactionConfig::default(),
            #[cfg(feature = "dns")]
            dns: None,
        }
    }
}

/// The fewest bytes a node's secret may have: HMAC-SHA256's strength.
pub const MIN_SECRET_BYTES: usize = 32;

pub const DEFAULT_MAX_BLOB_BYTES: u64 = 100 << 20;
pub const DEFAULT_INCOMING_HOURS: u64 = 24;
pub const DEFAULT_MIN_FREE_BYTES: u64 = 1 << 30;

/// The `"blobs"` object: limits for the files (blobs) kept beside the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct BlobsConfig {
    /// The largest file a node accepts, in bytes.
    #[cfg_attr(feature = "cli", arg(long = "blobs-max-bytes", id = "blobs_max_bytes", value_name = "BYTES", default_value_t = DEFAULT_MAX_BLOB_BYTES))]
    pub max_bytes: u64,
    /// An uploaded file that no decided fact names is deleted after this
    /// many hours (and one received more than a quarter of that ago is
    /// refused when appended).
    #[cfg_attr(feature = "cli", arg(long = "blobs-incoming-hours", id = "blobs_incoming_hours", value_name = "HOURS", default_value_t = DEFAULT_INCOMING_HOURS))]
    pub incoming_hours: u64,
    /// A node refuses to take a file that would leave less free space than
    /// this on its data directory's disk, in bytes.
    #[cfg_attr(feature = "cli", arg(long = "blobs-min-free-bytes", id = "blobs_min_free_bytes", value_name = "BYTES", default_value_t = DEFAULT_MIN_FREE_BYTES))]
    pub min_free_bytes: u64,
    /// The background sweep deletes a blob no longer live (no row
    /// references it) once it has found it so for this many minutes, and
    /// its file is at least that old.
    #[cfg_attr(feature = "cli", arg(long = "blobs-orphan-grace-minutes", id = "blobs_orphan_grace_minutes", value_name = "MINUTES", default_value_t = DEFAULT_ORPHAN_GRACE_MINUTES))]
    pub orphan_grace_minutes: u64,
}

/// [`BlobsConfig::orphan_grace_minutes`]'s default.
pub const DEFAULT_ORPHAN_GRACE_MINUTES: u64 = 60;

impl Default for BlobsConfig {
    fn default() -> Self {
        BlobsConfig {
            max_bytes: DEFAULT_MAX_BLOB_BYTES,
            incoming_hours: DEFAULT_INCOMING_HOURS,
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
            orphan_grace_minutes: DEFAULT_ORPHAN_GRACE_MINUTES,
        }
    }
}

pub const DEFAULT_KEEP_SLOTS: u64 = 10_000;
pub const DEFAULT_KEEP_MINUTES: u64 = 60;
/// [`CompactionConfig::keep_max_minutes`]'s default: a day.
pub const DEFAULT_KEEP_MAX_MINUTES: u64 = 24 * 60;
/// [`CompactionConfig::segment_max_minutes`]'s default: an hour.
pub const DEFAULT_SEGMENT_MAX_MINUTES: u64 = 60;
pub const DEFAULT_KEEP_BYTES: u64 = 32 << 30;
pub const DEFAULT_SNAPSHOT_KEEP_MINUTES: u64 = 10;

/// The `"compaction"` object: the log's segments, and how much log to keep
/// below the point the application says its state covers, when it compacts
/// (haplak-consensus never compacts on its own).  A peer that falls behind by less
/// than the tail catches up from the log; further, it needs a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct CompactionConfig {
    /// Keep at least this many slots below the compaction point.
    #[cfg_attr(feature = "cli", arg(long = "keep-slots", id = "keep_slots", value_name = "SLOTS", default_value_t = DEFAULT_KEEP_SLOTS))]
    pub keep_slots: u64,
    /// Keep at least this many minutes of log below the compaction point
    /// (by the slots' effective times), if more than `keep_slots`.
    #[cfg_attr(feature = "cli", arg(long = "keep-minutes", id = "keep_minutes", value_name = "MINUTES", default_value_t = DEFAULT_KEEP_MINUTES))]
    pub keep_minutes: u64,
    /// But never more than this many bytes of log (whole segments).
    #[cfg_attr(feature = "cli", arg(long = "keep-bytes", id = "keep_bytes", value_name = "BYTES", default_value_t = DEFAULT_KEEP_BYTES))]
    pub keep_bytes: u64,
    /// And never reaching back more than this many minutes from now: so a
    /// value an application deleted leaves the log within about this long
    /// (with `segment_max_minutes` and the application's compaction interval).
    #[cfg_attr(feature = "cli", arg(long = "keep-max-minutes", id = "keep_max_minutes", value_name = "MINUTES", default_value_t = DEFAULT_KEEP_MAX_MINUTES))]
    pub keep_max_minutes: u64,
    /// A log segment is closed, and the next begun, at this size.
    #[cfg_attr(feature = "cli", arg(long = "segment-bytes", id = "segment_bytes", value_name = "BYTES", default_value_t = crate::storage::DEFAULT_SEGMENT_BYTES))]
    pub segment_bytes: u64,
    /// Or once it has been open this many minutes, however small, so that
    /// compaction (which deletes whole segments) can delete it.
    #[cfg_attr(feature = "cli", arg(long = "segment-max-minutes", id = "segment_max_minutes", value_name = "MINUTES", default_value_t = DEFAULT_SEGMENT_MAX_MINUTES))]
    pub segment_max_minutes: u64,
    /// Copy each segment here before deleting it (like PostgreSQL's WAL
    /// archiving).  Off by default: an archive keeps what compaction would
    /// otherwise forget, personal data included.
    #[cfg_attr(feature = "cli", arg(long = "archive-dir", id = "archive_dir", value_name = "PATH"))]
    pub archive_dir: Option<PathBuf>,
    /// Keep a snapshot written for a peer this long after its last use, so
    /// several lagging peers share it.
    #[cfg_attr(feature = "cli", arg(long = "snapshot-keep-minutes", id = "snapshot_keep_minutes", value_name = "MINUTES", default_value_t = DEFAULT_SNAPSHOT_KEEP_MINUTES))]
    pub snapshot_keep_minutes: u64,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        CompactionConfig {
            keep_slots: DEFAULT_KEEP_SLOTS,
            keep_minutes: DEFAULT_KEEP_MINUTES,
            keep_bytes: DEFAULT_KEEP_BYTES,
            keep_max_minutes: DEFAULT_KEEP_MAX_MINUTES,
            segment_bytes: crate::storage::DEFAULT_SEGMENT_BYTES,
            segment_max_minutes: DEFAULT_SEGMENT_MAX_MINUTES,
            archive_dir: None,
            snapshot_keep_minutes: DEFAULT_SNAPSHOT_KEEP_MINUTES,
        }
    }
}

impl CompactionConfig {
    /// The tail to keep, for [`crate::pure::compaction::choose_base`].
    pub fn keep(&self) -> crate::pure::compaction::Keep {
        crate::pure::compaction::Keep {
            slots: self.keep_slots,
            ms: self.keep_minutes.saturating_mul(60_000),
            bytes: self.keep_bytes,
            max_ms: self.keep_max_minutes.saturating_mul(60_000),
        }
    }
}

impl NodeConfig {
    /// Reads a JSON config file; omitted fields take their defaults.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
        #[cfg(not(feature = "dns"))]
        if serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|v| v.get("dns").is_some()) {
            return Err(format!("{}: has a \"dns\" object, but this haplak-consensus was built without the dns feature", path.display()));
        }
        serde_json::from_str(&text).map_err(|e| format!("parsing {}: {e}", path.display()))
    }

    /// Fills in defaults (peers, data directory), sorts the peers and validates.
    pub fn normalise(mut self) -> Result<Self, String> {
        if self.peers.is_empty() {
            self.peers = default_peers();
        }
        self.peers.sort_by_key(|p| p.id);
        for (i, p) in self.peers.iter().enumerate() {
            if p.id as usize != i {
                return Err(format!("peer ids must be 0..{} with no gaps or repeats", self.peers.len()));
            }
        }
        if !valid_cluster_size(self.peers.len()) {
            return Err(format!(
                "a cluster needs an odd number of nodes (1, 3, 5, ...), but {} are configured; \
                 an even cluster survives no more failures than one node fewer",
                self.peers.len()
            ));
        }
        if self.id as usize >= self.peers.len() {
            return Err(format!("node id {} is not in the peer list", self.id));
        }
        let mut names: Vec<String> = Vec::new();
        for p in &mut self.peers {
            if let Some(name) = &p.name {
                let name = check_name(name).map_err(|e| format!("node {}: {e}", p.id))?;
                if names.contains(&name) {
                    return Err(format!("two nodes are named {name:?}"));
                }
                names.push(name.clone());
                p.name = Some(name);
            }
        }
        if self.data_dir.is_none() {
            self.data_dir = Some(PathBuf::from(format!("haplak-consensus-data/n{}", self.id)));
        }
        if self.blobs.max_bytes == 0 || self.blobs.incoming_hours == 0 {
            return Err("blobs: max_bytes and incoming_hours must be more than 0".into());
        }
        if self.secret.is_some() && self.secret_file.is_some() {
            return Err("give the secret or a secret_file, not both".into());
        }
        if self.secret.is_none() && self.secret_file.is_none() {
            return Err("a node needs a secret or a secret_file (`node.secret_file` in a Haplak app's config), the same for every node of its cluster: `haplak cluster-config` and `haplak deploy init` write one".into());
        }
        if self.timing.tick_ms == 0 {
            return Err("tick_ms must be at least 1".into());
        }
        #[cfg(feature = "dns")]
        if let Some(dns) = self.dns.take() {
            self.dns = Some(dns.normalise(&self.peers, self.id, self.timing.heartbeat_ms).map_err(|e| format!("dns: {e}"))?);
        }
        Ok(self)
    }

    /// The shared secret: `secret`, or the contents of `secret_file` less
    /// one trailing newline (read now, so that the secret never appears in
    /// the config itself).  One of fewer than [`MIN_SECRET_BYTES`] is refused.
    pub fn secret_bytes(&self) -> Result<Vec<u8>, String> {
        let (what, bytes) = match (&self.secret, &self.secret_file) {
            (Some(s), _) => ("the node's secret".to_string(), s.as_bytes().to_vec()),
            (None, Some(path)) => {
                let mut bytes = std::fs::read(path).map_err(|e| format!("reading the secret file {}: {e}", path.display()))?;
                if bytes.ends_with(b"\n") {
                    bytes.pop();
                    if bytes.ends_with(b"\r") {
                        bytes.pop();
                    }
                }
                (format!("the secret file {}", path.display()), bytes)
            }
            (None, None) => return Err("the node has no secret".into()),
        };
        if bytes.len() < MIN_SECRET_BYTES {
            return Err(format!("{what} has {} bytes, and needs at least {MIN_SECRET_BYTES}: `openssl rand -hex 32` makes a good one", bytes.len()));
        }
        Ok(bytes)
    }

    pub fn addr(&self) -> SocketAddr {
        self.peers[self.id as usize].addr
    }

    /// This node's name besides `node{id}`, if it has one.
    pub fn name(&self) -> Option<&str> {
        self.peers.iter().find(|p| p.id == self.id).and_then(|p| p.name.as_deref())
    }

    /// How logs name this node: `n3`, or `n3 f00` when it has a name.
    pub fn tag(&self) -> String {
        match self.name() {
            Some(name) => format!("n{} {name}", self.id),
            None => format!("n{}", self.id),
        }
    }

    pub fn core_params(&self) -> CoreParams {
        CoreParams {
            id: self.id,
            n: self.peers.len(),
            seed: self.seed,
            timing: self.timing.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TEST_SECRET;

    fn with_nodes(n: usize) -> NodeConfig {
        let peers = (0..n).map(|i| Peer::new(i as NodeId, SocketAddr::from(([127, 0, 0, 1], 9000 + i as u16)))).collect();
        NodeConfig { peers, secret: Some(TEST_SECRET.into()), ..NodeConfig::default() }
    }

    #[test]
    fn peers_may_have_names() {
        let p = parse_peer("3=[2001:db8::3]:7000,F00").unwrap();
        assert_eq!((p.id, p.addr.port(), p.name.as_deref()), (3, 7000, Some("F00")));
        assert_eq!(parse_peer("3=192.0.2.3:7000").unwrap().name, None);
        let mut cfg = with_nodes(3);
        cfg.id = 2;
        cfg.peers[2].name = Some("F00".into());
        let cfg = cfg.normalise().unwrap();
        assert_eq!((cfg.name(), cfg.tag()), (Some("f00"), "n2 f00".to_string()), "lower-cased");
        assert_eq!(with_nodes(3).normalise().unwrap().tag(), "n0");
        let json = serde_json::to_string(&cfg.peers).unwrap();
        assert!(json.contains(r#""name":"f00""#) && !json.contains("null"), "{json}");
        let named = |names: [&str; 2]| {
            let mut c = with_nodes(3);
            c.peers[0].name = Some(names[0].into());
            c.peers[1].name = Some(names[1].into());
            c.normalise()
        };
        assert!(named(["a", "A"]).unwrap_err().contains("two nodes are named"));
        for bad in ["f.oo", "f_oo", "-f", "f-", "", &"a".repeat(64)] {
            assert!(named([bad, "b"]).unwrap_err().contains("must be 1 to 63"), "{bad:?}");
        }
    }

    #[test]
    fn clusters_need_an_odd_number_of_nodes() {
        for n in [1, 3, 5, 7] {
            assert!(with_nodes(n).normalise().is_ok(), "{n} nodes");
        }
        for n in [2, 4, 6] {
            let err = with_nodes(n).normalise().unwrap_err();
            assert!(err.contains("odd number of nodes") && err.contains(&format!("but {n} are configured")), "{err}");
        }
        // No peers at all means the default cluster, which is valid.
        assert_eq!(with_nodes(0).normalise().unwrap().peers.len(), DEFAULT_NODES);
    }

    #[test]
    fn the_secret_can_come_from_a_file() {
        let path = std::env::temp_dir().join(format!("haplak-consensus-secret-{}", std::process::id()));
        std::fs::write(&path, format!("{TEST_SECRET}\r\n")).unwrap();
        let cfg = NodeConfig { secret: None, secret_file: Some(path.clone()), ..with_nodes(3) }.normalise().unwrap();
        assert_eq!(cfg.secret_bytes().unwrap(), TEST_SECRET.as_bytes(), "less one trailing newline");
        assert!(!serde_json::to_string(&cfg).unwrap().contains(TEST_SECRET), "the config holds only the path");
        let both = NodeConfig { secret: Some(TEST_SECRET.into()), ..cfg.clone() };
        assert!(both.normalise().unwrap_err().contains("not both"));
        let missing = NodeConfig { secret_file: Some(path.with_extension("missing")), ..cfg.clone() };
        assert!(missing.secret_bytes().unwrap_err().contains("reading the secret file"));
        // The newline isn't counted.
        std::fs::write(&path, format!("{}\n", "x".repeat(MIN_SECRET_BYTES - 1))).unwrap();
        let err = cfg.secret_bytes().unwrap_err();
        assert!(err.contains(&format!("{} has 31 bytes", path.display())), "{err}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_node_needs_a_secret_that_is_long_enough() {
        for encrypt in [false, true] {
            let err = NodeConfig { secret: None, encrypt, ..with_nodes(3) }.normalise().unwrap_err();
            assert!(err.contains("a node needs a secret or a secret_file"), "{err}");
        }
        let secret = |len: usize| NodeConfig { secret: Some("x".repeat(len)), ..with_nodes(3) }.secret_bytes();
        for short in [0, 1, MIN_SECRET_BYTES - 1] {
            assert!(secret(short).unwrap_err().contains("needs at least 32"), "{short} bytes");
        }
        assert!(secret(MIN_SECRET_BYTES).is_ok());
    }

    #[cfg(not(feature = "dns"))]
    #[test]
    fn a_dns_config_is_refused_without_the_dns_feature() {
        let path = std::env::temp_dir().join(format!("haplak-consensus-no-dns-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"id": 0, "dns": {}}"#).unwrap();
        let err = NodeConfig::load(&path).unwrap_err();
        assert!(err.contains("built without the dns feature"), "{err}");
        std::fs::write(&path, r#"{"id": 0}"#).unwrap();
        assert!(NodeConfig::load(&path).is_ok());
        let _ = std::fs::remove_file(&path);
    }
}
