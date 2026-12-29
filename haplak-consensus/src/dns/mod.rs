//! Authoritative DNS for the cluster (the `dns` feature, on by default).
//!
//! A node serves DNS only when its configuration has a `"dns"` object (or
//! `--dns` on the command line); without one it does exactly what it does
//! without the feature.  It then answers, in the zone delegated to the
//! cluster (`cluster.example.com` by default):
//!
//! * the zone and its aliases (`www`): the addresses of every node this
//!   node has heard from recently;
//! * `nodeN`: node N's addresses, whether it is functioning or not;
//! * `leader`: a CNAME to the leader's `nodeN` name (SERVFAIL while the
//!   leader is not functioning);
//! * the zone's NS and SOA records;
//! * the MX, TXT and SRV records the application gives it
//!   ([`NodeHandle::set_records`](crate::NodeHandle::set_records)).
//!
//! The answer logic and the wire format are pure code in
//! [`crate::pure::dns`]; the sockets are in [`server`].
//!
//! The zone must never publish HTTPS or SVCB records carrying an ECH
//! (Encrypted Client Hello) config.  Browsers encrypt the server name only
//! when a domain's DNS publishes one, and haplak-mux, in front of many apps
//! on a host, routes each TLS connection by that name, unencrypted.

pub mod server;

use crate::config::Peer;
use crate::pure::dns::zone::{Zone, ZoneParams};
use crate::pure::types::NodeId;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};

pub const DEFAULT_ZONE: &str = "cluster.example.com";
pub const DEFAULT_PORT: u16 = 53;

/// An address served for a node.  A node may have several (IPv4 and IPv6).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeAddr {
    pub id: NodeId,
    pub ip: IpAddr,
}

/// Parses `ID=IP`, as used by `--dns-addr`.
pub fn parse_node_addr(s: &str) -> Result<NodeAddr, String> {
    let (id, ip) = s.split_once('=').ok_or_else(|| format!("expected ID=IP, got {s:?}"))?;
    Ok(NodeAddr {
        id: id.trim().parse().map_err(|e| format!("bad node id {id:?}: {e}"))?,
        ip: ip.trim().parse().map_err(|e| format!("bad IP address {ip:?}: {e}"))?,
    })
}

/// The `"dns"` object of a node's configuration.  Every field is optional;
/// `"dns": {}` serves DNS with every default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct DnsConfig {
    /// Serve DNS for the cluster (the other --dns-* options need this).
    /// Command line only: in a config file, the "dns" object does this.
    #[cfg_attr(feature = "cli", arg(long = "dns", id = "dns"))]
    #[serde(skip)]
    pub enable: bool,
    /// The zone delegated to the cluster's nodes.
    #[cfg_attr(feature = "cli", arg(long = "dns-zone", value_name = "ZONE", default_value = DEFAULT_ZONE, requires = "dns"))]
    pub zone: String,
    /// A name, relative to the zone, answered like the zone itself (the
    /// functioning nodes); repeat for several.
    #[cfg_attr(feature = "cli", arg(long = "dns-alias", value_name = "NAME", default_value = "www", requires = "dns"))]
    pub aliases: Vec<String>,
    /// The label naming each node, relative to the zone; `{id}` is replaced by the node id.
    #[cfg_attr(feature = "cli", arg(long = "dns-node-name", value_name = "LABEL", default_value = "node{id}", requires = "dns"))]
    pub node_name: String,
    /// The name, relative to the zone, that is a CNAME for the current leader.
    #[cfg_attr(feature = "cli", arg(long = "dns-leader-name", value_name = "NAME", default_value = "leader", requires = "dns"))]
    pub leader_name: String,
    /// The SOA's mailbox, relative to the zone (hostmaster: hostmaster@ZONE).
    #[cfg_attr(feature = "cli", arg(long = "dns-hostmaster", value_name = "NAME", default_value = "hostmaster", requires = "dns"))]
    pub hostmaster: String,
    /// An address served for a node, as ID=IP; repeat for several per node
    /// (IPv4 and IPv6) [default: the IP of each node's peer address].
    #[cfg_attr(feature = "cli", arg(long = "dns-addr", value_name = "ID=IP", value_parser = parse_node_addr, requires = "dns"))]
    pub addrs: Vec<NodeAddr>,
    /// The port served when --dns-listen is not given.
    #[cfg_attr(feature = "cli", arg(long = "dns-port", value_name = "PORT", default_value_t = DEFAULT_PORT, requires = "dns"))]
    pub port: u16,
    /// Where this node serves DNS (UDP and TCP), as HOST:PORT; repeat for several
    /// [default: --dns-port on each of this node's addresses].
    #[cfg_attr(feature = "cli", arg(long = "dns-listen", value_name = "HOST:PORT", requires = "dns"))]
    pub listen: Vec<SocketAddr>,
    /// TTL, in seconds, of answers that follow the cluster's state (the zone,
    /// its aliases, the leader), of the SOA and of negative answers.
    #[cfg_attr(feature = "cli", arg(long = "dns-ttl", value_name = "SECS", default_value_t = 5, requires = "dns"))]
    pub ttl: u32,
    /// TTL, in seconds, of node names and NS records.
    #[cfg_attr(feature = "cli", arg(long = "dns-node-ttl", value_name = "SECS", default_value_t = 300, requires = "dns"))]
    pub node_ttl: u32,
    /// A node counts as functioning if this node has heard from it within this
    /// many ms [default: 2.5 times heartbeat_ms, so that one lost heartbeat
    /// does not count against an idle node].
    #[cfg_attr(feature = "cli", arg(long = "dns-alive-ms", value_name = "MS", requires = "dns"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alive_ms: Option<u64>,
}

/// `alive_ms` when it is not given: 2.5 heartbeat intervals.
pub fn default_alive_ms(heartbeat_ms: u64) -> u64 {
    heartbeat_ms.saturating_mul(5) / 2
}

impl Default for DnsConfig {
    fn default() -> Self {
        DnsConfig {
            enable: false,
            zone: DEFAULT_ZONE.into(),
            aliases: vec!["www".into()],
            node_name: "node{id}".into(),
            leader_name: "leader".into(),
            hostmaster: "hostmaster".into(),
            addrs: Vec::new(),
            port: DEFAULT_PORT,
            listen: Vec::new(),
            ttl: 5,
            node_ttl: 300,
            alive_ms: None,
        }
    }
}

impl DnsConfig {
    /// Fills in each node's addresses (by default, the IP of its peer
    /// address), where node `me` listens and `alive_ms` (from the node's
    /// `heartbeat_ms`), and validates.  `peers` must already be normalised.
    pub fn normalise(mut self, peers: &[Peer], me: NodeId, heartbeat_ms: u64) -> Result<Self, String> {
        let n = peers.len();
        self.alive_ms = Some(self.alive_ms.unwrap_or_else(|| default_alive_ms(heartbeat_ms)));
        if let Some(a) = self.addrs.iter().find(|a| a.id as usize >= n) {
            return Err(format!("dns address {} is for node {}, which is not in the peer list", a.ip, a.id));
        }
        for p in peers {
            if !self.addrs.iter().any(|a| a.id == p.id) {
                if p.addr.ip().is_unspecified() {
                    return Err(format!("node {} has an unspecified peer address, so give its dns addresses", p.id));
                }
                self.addrs.push(NodeAddr { id: p.id, ip: p.addr.ip() });
            }
        }
        self.addrs.sort_by_key(|a| a.id);
        self.addrs.dedup();
        if self.listen.is_empty() {
            self.listen = self.addrs.iter().filter(|a| a.id == me).map(|a| SocketAddr::new(a.ip, self.port)).collect();
        }
        self.zone(peers, me)?;
        Ok(self)
    }

    /// The zone node `me` of `peers` serves (after [`normalise`](Self::normalise)).
    pub fn zone(&self, peers: &[Peer], me: NodeId) -> Result<Zone, String> {
        let n = peers.len();
        let mut addrs = vec![Vec::new(); n];
        for a in &self.addrs {
            if let Some(v) = addrs.get_mut(a.id as usize) {
                v.push(a.ip);
            }
        }
        Zone::new(ZoneParams {
            zone: &self.zone,
            aliases: &self.aliases,
            node_name: &self.node_name,
            leader_name: &self.leader_name,
            hostmaster: &self.hostmaster,
            addrs,
            names: peers.iter().map(|p| p.name.clone()).collect(),
            me,
            ttl: self.ttl,
            node_ttl: self.node_ttl,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::NodeConfig;

    #[test]
    fn without_a_dns_object_no_dns_is_served() {
        let plain = r#"{"id": 1, "secret_file": "s", "peers": [{"id": 0, "addr": "127.0.0.1:7000"}, {"id": 1, "addr": "127.0.0.1:7001"}, {"id": 2, "addr": "[::1]:7002"}]}"#;
        let cfg: NodeConfig = serde_json::from_str(plain).unwrap();
        assert_eq!(cfg.dns, None);
        let cfg = cfg.normalise().unwrap();
        assert_eq!(cfg.dns, None);
        assert!(!serde_json::to_string(&cfg).unwrap().contains("dns"), "nothing about dns is written out either");
        // An empty object serves DNS with the defaults.
        let with: NodeConfig = serde_json::from_str(&plain.replacen("{\"id\": 1,", "{\"id\": 1, \"dns\": {},", 1)).unwrap();
        let dns = with.normalise().unwrap().dns.unwrap();
        assert_eq!(dns.addrs.iter().map(|a| a.ip.to_string()).collect::<Vec<_>>(), ["127.0.0.1", "127.0.0.1", "::1"]);
        assert_eq!(dns.listen, vec!["127.0.0.1:53".parse::<SocketAddr>().unwrap()]);
        assert_eq!(dns.zone, DEFAULT_ZONE);
        assert_eq!(dns.alive_ms, Some(2_500), "2.5 default heartbeats");
    }

    #[test]
    fn alive_ms_follows_the_heartbeat_unless_given() {
        let alive = |json: &str| serde_json::from_str::<NodeConfig>(json).unwrap().normalise().unwrap().dns.unwrap().alive_ms;
        assert_eq!(alive(r#"{"secret_file": "s", "timing": {"heartbeat_ms": 200}, "dns": {}}"#), Some(500));
        assert_eq!(alive(r#"{"secret_file": "s", "timing": {"heartbeat_ms": 200}, "dns": {"alive_ms": 900}}"#), Some(900));
    }

    #[test]
    fn the_dns_object_and_typos() {
        let with_dns = r#"{"id": 0, "secret_file": "s", "dns": {"zone": "db.example.net", "addrs": [{"id": 0, "ip": "192.0.2.1"}, {"id": 0, "ip": "2001:db8::1"}], "listen": ["127.0.0.1:5300"]}}"#;
        let cfg = serde_json::from_str::<NodeConfig>(with_dns).unwrap().normalise().unwrap();
        let dns = cfg.dns.clone().unwrap();
        assert_eq!(dns.zone, "db.example.net");
        assert_eq!(dns.addrs.len(), 2 + 4, "node 0's two, and the default for nodes 1 to 4");
        assert_eq!(dns.listen, vec!["127.0.0.1:5300".parse::<SocketAddr>().unwrap()]);
        // Saving and loading again gives the same config.
        let again: NodeConfig = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(again, cfg);
        let typo = serde_json::from_str::<NodeConfig>(r#"{"dns": {"zoen": "x"}}"#).unwrap_err().to_string();
        assert!(typo.contains("zoen"), "{typo}");
        let bad = r#"{"secret_file": "s", "dns": {"addrs": [{"id": 7, "ip": "192.0.2.1"}]}}"#;
        assert!(serde_json::from_str::<NodeConfig>(bad).unwrap().normalise().unwrap_err().contains("node 7"));
    }

    #[test]
    fn parses_node_addresses() {
        assert_eq!(parse_node_addr("2=2001:db8::5").unwrap(), NodeAddr { id: 2, ip: "2001:db8::5".parse().unwrap() });
        assert!(parse_node_addr("2001:db8::5").is_err());
    }
}
