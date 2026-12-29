//! The `"tls"` object of a webserver's config, and the same options on the
//! command line (`--tls` and `--tls-*`).
//!
//! ```json
//! "tls": {
//!   "names": ["www.cluster.example.com"],
//!   "agree_tos": true,
//!   "contact": ["mailto:ops@example.com"]
//! }
//! ```

use crate::pure::names;
use haplak_consensus::NodeConfig;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Let's Encrypt's staging server: certificates no browser trusts, and
/// generous rate limits.  The default, so that production is chosen on purpose.
pub const LETS_ENCRYPT_STAGING: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";
/// Let's Encrypt's production server.
pub const LETS_ENCRYPT: &str = "https://acme-v02.api.letsencrypt.org/directory";
pub const DEFAULT_DNS_WAIT_MS: u64 = 30_000;
pub const DEFAULT_RETRY_MS: u64 = 600_000;
pub const DEFAULT_NAMES_DELAY_MS: u64 = 600_000;
/// The most names a certificate may carry (Let's Encrypt's limit).
pub const MAX_NAMES: usize = 100;

/// Certificates from an ACME server for this node.  Every field but
/// `agree_tos` has a default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct TlsConfig {
    /// Serve HTTPS with a certificate from an ACME server (the other --tls-*
    /// options need this).  Command line only: in a config file, the "tls"
    /// object does this.
    #[cfg_attr(feature = "cli", arg(long = "tls", id = "tls"))]
    #[serde(skip)]
    pub enable: bool,
    /// A name for the certificate, shared by every node (e.g.
    /// www.cluster.example.com, or *.example.org); repeat for several.
    /// Names outside the cluster's zone need a CNAME (see the README).
    #[cfg_attr(feature = "cli", arg(long = "tls-name", id = "tls_name", value_name = "NAME", requires = "tls"))]
    pub names: Vec<String>,
    /// Also put this node's own names (`node<ID>.<zone>`, and `<NAME>.<zone>` if the
    /// node has a name) on its certificate, which makes each node's set of
    /// names, and so its rate limits, its own.
    #[cfg_attr(feature = "cli", arg(long = "tls-no-node-name", id = "tls_no_node_name", action = clap::ArgAction::SetFalse, requires = "tls",
        help = "Leave this node's own names (node<ID>.<zone>, and <NAME>.<zone>) off its certificate, which then carries only the shared names"))]
    pub node_name: bool,
    /// The ACME server's directory URL [default: Let's Encrypt staging;
    /// production is `https://acme-v02.api.letsencrypt.org/directory`].
    #[cfg_attr(feature = "cli", arg(long = "tls-directory", id = "tls_directory", value_name = "URL", default_value = LETS_ENCRYPT_STAGING, requires = "tls"))]
    pub directory: String,
    /// Agree to the ACME server's terms of service (required).
    #[cfg_attr(feature = "cli", arg(long = "tls-agree-tos", id = "tls_agree_tos", requires = "tls"))]
    pub agree_tos: bool,
    /// A contact for the account, e.g. mailto:ops@example.com; repeat for several.
    #[cfg_attr(feature = "cli", arg(long = "tls-contact", id = "tls_contact", value_name = "URL", requires = "tls"))]
    pub contact: Vec<String>,
    /// Where the account key, privkey.pem and fullchain.pem are kept
    /// [default: tls/ in the node's data directory].
    #[cfg_attr(feature = "cli", arg(long = "tls-state-dir", id = "tls_state_dir", value_name = "DIR", requires = "tls"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_dir: Option<PathBuf>,
    /// A shell command run after each new certificate is written (e.g.
    /// "systemctl reload nginx"), with RENEWED_LINEAGE set to the state directory.
    #[cfg_attr(feature = "cli", arg(long = "tls-deploy-hook", id = "tls_deploy_hook", value_name = "COMMAND", requires = "tls"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deploy_hook: Option<String>,
    /// A PEM file of extra root certificates to trust for the ACME server
    /// itself (for a test server such as Pebble).
    #[cfg_attr(feature = "cli", arg(long = "tls-ca-file", id = "tls_ca_file", value_name = "PATH", requires = "tls"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<PathBuf>,
    /// How long to wait for every node to serve a challenge before asking the
    /// ACME server to check it (then only the functioning ones must).
    #[cfg_attr(feature = "cli", arg(long = "tls-dns-wait-ms", id = "tls_dns_wait_ms", value_name = "MS", default_value_t = DEFAULT_DNS_WAIT_MS, requires = "tls"))]
    pub dns_wait_ms: u64,
    /// How long after a failed order to try again; the wait doubles with
    /// each further failure, up to a day.
    #[cfg_attr(feature = "cli", arg(long = "tls-retry-ms", id = "tls_retry_ms", value_name = "MS", default_value_t = DEFAULT_RETRY_MS, requires = "tls"))]
    pub retry_ms: u64,
    /// How long after the app changes the certificate's names to order one with them, so
    /// that several changes make one order.
    #[cfg_attr(feature = "cli", arg(long = "tls-names-delay-ms", id = "tls_names_delay_ms", value_name = "MS", default_value_t = DEFAULT_NAMES_DELAY_MS, requires = "tls"))]
    pub names_delay_ms: u64,
}

impl Default for TlsConfig {
    fn default() -> Self {
        TlsConfig {
            enable: false,
            names: Vec::new(),
            node_name: true,
            directory: LETS_ENCRYPT_STAGING.into(),
            agree_tos: false,
            contact: Vec::new(),
            state_dir: None,
            deploy_hook: None,
            ca_file: None,
            dns_wait_ms: DEFAULT_DNS_WAIT_MS,
            retry_ms: DEFAULT_RETRY_MS,
            names_delay_ms: DEFAULT_NAMES_DELAY_MS,
        }
    }
}

impl TlsConfig {
    /// Validates against the node's (normalised) config and fills in the
    /// state directory.
    pub fn normalise(mut self, node: &NodeConfig) -> Result<Self, String> {
        if !self.agree_tos {
            return Err("tls: agree_tos must be true (it accepts the ACME server's terms of service)".into());
        }
        if node.dns.is_none() {
            return Err("tls: needs the node's dns: the DNS-01 challenges are served from the cluster's zone".into());
        }
        if !self.directory.starts_with("https://") {
            return Err(format!("tls: the directory must be an https URL, not {:?}", self.directory));
        }
        if let Some(c) = self.contact.iter().find(|c| !c.starts_with("mailto:")) {
            return Err(format!("tls: a contact must be a mailto: URL, not {c:?}"));
        }
        for n in &self.names {
            names::check(n).map_err(|e| format!("tls: {e}"))?;
        }
        if self.names.is_empty() && !self.node_name {
            return Err("tls: no names: give some, or keep the node's own name".into());
        }
        if self.retry_ms == 0 {
            return Err("tls: retry_ms must be at least 1".into());
        }
        if self.state_dir.is_none() {
            self.state_dir = Some(node.data_dir.clone().ok_or("tls: the node config must be normalised first")?.join("tls"));
        }
        Ok(self)
    }

    /// The names on this node's certificate: the shared ones, then its own
    /// (`node3.<zone>`, then its name's, such as `f00.<zone>`).
    pub fn identifiers(&self, node: &NodeConfig) -> Vec<String> {
        let mut out: Vec<String> = self.names.iter().map(|n| names::normalise(n)).collect();
        if self.node_name
            && let Some(dns) = &node.dns
        {
            out.push(names::node_name(&dns.node_name, node.id, &dns.zone));
            if let Some(name) = node.name() {
                out.push(names::node_name(name, node.id, &dns.zone));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        out.retain(|n| seen.insert(n.clone()));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> NodeConfig {
        serde_json::from_str::<NodeConfig>(r#"{"id": 3, "secret_file": "s", "peers": [{"id": 0, "addr": "127.0.0.10:7000"}, {"id": 1, "addr": "127.0.0.11:7001"}, {"id": 2, "addr": "127.0.0.12:7002"}, {"id": 3, "addr": "127.0.0.13:7003"}, {"id": 4, "addr": "127.0.0.14:7004"}], "data_dir": "/var/lib/n3", "dns": {}}"#)
            .unwrap()
            .normalise()
            .unwrap()
    }

    #[test]
    fn defaults_and_identifiers() {
        let t: TlsConfig = serde_json::from_str(r#"{"names": ["WWW.cluster.example.com."], "agree_tos": true}"#).unwrap();
        assert_eq!(t.directory, LETS_ENCRYPT_STAGING, "staging unless production is chosen");
        assert!(t.node_name);
        let t = t.normalise(&node()).unwrap();
        assert_eq!(t.state_dir, Some(PathBuf::from("/var/lib/n3/tls")));
        assert_eq!(t.identifiers(&node()), ["www.cluster.example.com", "node3.cluster.example.com"]);
        let own_only: TlsConfig = serde_json::from_str(r#"{"agree_tos": true}"#).unwrap();
        assert_eq!(own_only.identifiers(&node()), ["node3.cluster.example.com"]);
        let mut named = node();
        named.peers[3].name = Some("f00".into());
        assert_eq!(t.identifiers(&named), ["www.cluster.example.com", "node3.cluster.example.com", "f00.cluster.example.com"]);
        let shared_only = TlsConfig { node_name: false, ..t.clone() };
        assert_eq!(shared_only.identifiers(&named), ["www.cluster.example.com"], "no node names at all");
        let again: TlsConfig = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(again, t);
    }

    #[test]
    fn refusals() {
        let err = |json: &str| serde_json::from_str::<TlsConfig>(json).map_err(|e| e.to_string()).and_then(|t| t.normalise(&node())).unwrap_err();
        assert!(err(r#"{"names": ["www.cluster.example.com"]}"#).contains("agree_tos"));
        assert!(err(r#"{"agree_tos": true, "directory": "http://x/dir"}"#).contains("https"));
        assert!(err(r#"{"agree_tos": true, "contact": ["ops@example.com"]}"#).contains("mailto"));
        assert!(err(r#"{"agree_tos": true, "names": ["bad name"]}"#).contains("bad name"));
        assert!(err(r#"{"agree_tos": true, "node_name": false}"#).contains("no names"));
        assert!(err(r#"{"agree_tos": true, "nmaes": []}"#).contains("nmaes"));
        let no_dns = NodeConfig { dns: None, ..node() };
        assert!(TlsConfig { agree_tos: true, ..TlsConfig::default() }.normalise(&no_dns).unwrap_err().contains("dns"));
    }
}
