//! Haplak's cluster configs: every node's config file for a cluster, as JSON. Apps write
//! them with `shop cluster-config` (for a cluster on one machine, from [`DevConfig`]), and
//! the creator with `haplak deploy init` (for real machines), through the same
//! [`core::cluster`], so both write the same configs.
//!
//! This crate knows the configs' shape, not their types: `haplak::Config` is built from the
//! consensus, database and mail crates' configs, which this crate doesn't depend on (so the
//! creator stays light). `haplak`'s tests check that every config written here parses as a
//! `haplak::Config`.
//!
//! It also has what a deployed node and haplak-mux, in front of it, share: each node's
//! [`RouteConfig`] (its `route.json`), and the PROXY protocol's codec ([`core::proxy`]).

pub mod core;

use serde::{Deserialize, Serialize};
use std::io::Read;

pub use crate::core::cluster::{LETS_ENCRYPT, LETS_ENCRYPT_STAGING, Layout, Place, Public, configs, deploy_layout, dev_layout, etc, node_count_problem, var};
pub use crate::core::route::{BLOCK, DEFAULT_TARGET, Form, MUX, RouteConfig, STAGING, TARGETS, debian_arch, package_name, suggest_port_base};
pub use crate::core::overlay::overlay;

/// A cluster on this machine, for development: `dev.json`, and the same fields as flags.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct DevConfig {
    /// How many nodes: 3 tolerates one failure, 5 two. 1 is a single-node app.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = 3))]
    pub nodes: u16,
    /// Node I's peer port is this plus I.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = 7400))]
    pub base_port: u16,
    /// Node I serves its pages on this port plus I.
    #[cfg_attr(feature = "cli", arg(long, default_value_t = 8080))]
    pub http_base: u16,
    /// The address every node listens on.
    #[cfg_attr(feature = "cli", arg(long, default_value = "127.0.0.1"))]
    pub host: String,
}

impl Default for DevConfig {
    fn default() -> Self {
        DevConfig { nodes: 3, base_port: 7400, http_base: 8080, host: "127.0.0.1".into() }
    }
}

/// A cluster on machines of its own, for `haplak deploy init`: `deploy/production/deploy.json`
/// (or `deploy/staging/`), and the same fields as flags.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct DeployConfig {
    /// A node's host, as its IP address (the other nodes, and the DNS delegation, reach it
    /// there); repeat for each node, in order: node 0 first.
    #[cfg_attr(feature = "cli", arg(long = "host", value_name = "IP", required = true))]
    pub hosts: Vec<String>,
    /// The domain the cluster serves, delegated to its nodes: `shop.example.com` [default
    /// with --staging: production's, as a sibling, `staging-shop.example.com`].
    #[cfg_attr(feature = "cli", arg(long, value_name = "DOMAIN", default_value = "", hide_default_value = true))]
    pub zone: String,
    /// The `staging-` package: a second cluster of the app, with its own zone, secrets and
    /// a memory cap, on the same hosts as production or others.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub staging: bool,
    /// The app binds ports 53, 80 and 443 itself, with no haplak-mux in front: for hosts it
    /// will always have to itself.
    #[cfg_attr(feature = "cli", arg(long = "direct", action = clap::ArgAction::SetTrue, value_parser = clap::builder::TypedValueParser::map(clap::builder::BoolValueParser::new(), Form::of_direct)))]
    pub form: Form,
    /// The first of the app's block of ten ports (its peer port, then HTTP, HTTPS and DNS on
    /// loopback, behind haplak-mux); distinct for every app sharing a host [default: from a
    /// hash of the package's name, kept in deploy.json].
    #[cfg_attr(feature = "cli", arg(long, value_name = "PORT"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_base: Option<u16>,
    /// Certificates from Let's Encrypt: `production`, `staging` (its ACME test server,
    /// whose certificates no browser trusts, but whose limits are generous), or `none` (no
    /// HTTPS).
    #[cfg_attr(feature = "cli", arg(long, value_name = "SERVER", default_value = "production"))]
    pub acme: String,
    /// Agree to Let's Encrypt's terms of service (<https://letsencrypt.org/repository/>),
    /// as certificates need.
    #[cfg_attr(feature = "cli", arg(long))]
    pub agree_tos: bool,
    /// Who Let's Encrypt may write to about the certificates: `mailto:ops@example.com`;
    /// repeat for several.
    #[cfg_attr(feature = "cli", arg(long, value_name = "URL"))]
    pub contact: Vec<String>,
    /// Who to log in to the hosts as, with ssh [default: ssh's own default].
    #[cfg_attr(feature = "cli", arg(long, value_name = "NAME"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_user: Option<String>,
    /// The hosts' kind of machine, as a Rust target: `x86_64-unknown-linux-musl` or
    /// `aarch64-unknown-linux-musl` (static binaries, which run on any Debian or Ubuntu).
    #[cfg_attr(feature = "cli", arg(long, default_value = DEFAULT_TARGET))]
    pub target: String,
    /// A host of another kind than --target: `IP=TARGET`; repeat for each.
    #[cfg_attr(feature = "cli", arg(long = "host-target", value_name = "IP=TARGET", value_parser = parse_host_target))]
    #[serde(with = "pairs", skip_serializing_if = "Vec::is_empty")]
    pub host_targets: Vec<(String, String)>,
    /// The most memory a `staging-` node may use (systemd's `MemoryMax`: `1G`, `512M`),
    /// so a leaking staging build can't starve production on a shared host.
    #[cfg_attr(feature = "cli", arg(long, value_name = "SIZE", default_value = "1G"))]
    pub staging_memory_max: String,
}

impl Default for DeployConfig {
    fn default() -> Self {
        DeployConfig {
            hosts: Vec::new(),
            zone: String::new(),
            staging: false,
            form: Form::Mux,
            port_base: None,
            acme: "production".into(),
            agree_tos: false,
            contact: Vec::new(),
            ssh_user: None,
            target: DEFAULT_TARGET.into(),
            host_targets: Vec::new(),
            staging_memory_max: "1G".into(),
        }
    }
}

/// `--host-target IP=TARGET`.
#[cfg(feature = "cli")]
fn parse_host_target(s: &str) -> Result<(String, String), String> {
    let (ip, target) = s.split_once('=').ok_or_else(|| format!("{s:?}: IP=TARGET"))?;
    Ok((ip.to_string(), target.to_string()))
}

/// `host_targets` as a JSON object, `{"198.51.100.20": "aarch64-unknown-linux-musl"}`.
mod pairs {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer>(pairs: &[(String, String)], s: S) -> Result<S::Ok, S::Error> {
        pairs.iter().map(|(k, v)| (k, v)).collect::<BTreeMap<_, _>>().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(String, String)>, D::Error> {
        Ok(BTreeMap::<String, String>::deserialize(d)?.into_iter().collect())
    }
}

impl DeployConfig {
    /// Refuses a deployment that can't work: hosts that aren't IP addresses (or are given
    /// twice), a cluster of 2, no zone, certificates without agreeing to the terms, ports
    /// below 1024, or a target packages aren't built for.
    pub fn check(&self) -> Result<(), String> {
        if let Some(h) = self.hosts.iter().find(|h| h.parse::<std::net::IpAddr>().is_err()) {
            return Err(format!("--host {h}: give each host's IP address (its peers reach it there, and the DNS delegation needs it)"));
        }
        if let Some(h) = self.hosts.iter().enumerate().find(|(i, h)| self.hosts[..*i].contains(h)).map(|(_, h)| h) {
            return Err(format!("--host {h} is given twice: one node per host"));
        }
        crate::node_count_problem(self.hosts.len() as u16)?;
        if !crate::core::route::valid_name(&self.zone) {
            return Err(format!("--zone {:?}: a domain, such as shop.example.com", self.zone));
        }
        match self.acme.as_str() {
            "none" => {}
            "staging" | "production" => {
                if !self.agree_tos {
                    return Err("certificates from Let's Encrypt need --agree-tos (its terms: https://letsencrypt.org/repository/), or --acme none for no HTTPS".into());
                }
                if let Some(c) = self.contact.iter().find(|c| !c.starts_with("mailto:")) {
                    return Err(format!("--contact {c}: a mailto: URL, such as mailto:ops@example.com"));
                }
            }
            other => return Err(format!("--acme {other}: production, staging (the ACME test server) or none")),
        }
        if let Some(base) = self.port_base
            && !(1024..=u16::MAX - (BLOCK - 1)).contains(&base)
        {
            return Err(format!("--port-base {base}: from 1024 to {}, leaving room for its block of {BLOCK} ports", u16::MAX - (BLOCK - 1)));
        }
        crate::core::route::debian_arch(&self.target).map_err(|e| format!("--{e}"))?;
        for (ip, target) in &self.host_targets {
            if !self.hosts.contains(ip) {
                return Err(format!("--host-target {ip}={target}: {ip} isn't one of the --host addresses"));
            }
            crate::core::route::debian_arch(target).map_err(|e| format!("--host-target {ip}={target}: {e}"))?;
        }
        let size = self.staging_memory_max.trim_end_matches(['K', 'M', 'G', 'T']);
        if size.is_empty() || !size.chars().all(|c| c.is_ascii_digit()) || self.staging_memory_max.len() - size.len() > 1 {
            return Err(format!("--staging-memory-max {:?}: a size, such as 1G or 512M", self.staging_memory_max));
        }
        Ok(())
    }

    /// The package's name, for the app whose binary is `app`.
    pub fn package(&self, app: &str) -> Result<String, String> {
        package_name(app, self.staging)
    }

    /// The first of the package's ports: `port_base`, else the one suggested for its name.
    pub fn port_base_for(&self, package: &str) -> u16 {
        self.port_base.unwrap_or_else(|| suggest_port_base(package))
    }

    /// Host `ip`'s target: its `host_targets` entry, else `target`.
    pub fn target_of(&self, ip: &str) -> &str {
        self.host_targets.iter().find(|(h, _)| h == ip).map(|(_, t)| t.as_str()).unwrap_or(&self.target)
    }

    /// Every target in use, each once, `target` first if any host uses it.
    pub fn targets(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for h in &self.hosts {
            let t = self.target_of(h);
            if !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }
}

/// The sibling zone a `staging-` package gets by default, from production's:
/// `shop.example.com` becomes `staging-shop.example.com`, delegated by the parent like
/// production's (a child zone would need production's DNS to hand out referrals).
pub fn staging_zone(production: &str) -> String {
    format!("{STAGING}{production}")
}

/// A new secret: 32 random bytes, as 64 hex digits (from the operating system's generator).
pub fn new_secret() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "cli")]
    #[test]
    fn the_flags_fill_the_same_struct_as_deploy_json() {
        use clap::{Args, FromArgMatches};
        let cmd = DeployConfig::augment_args(clap::Command::new("init"));
        cmd.clone().debug_assert();
        let parse = |args: &[&str]| DeployConfig::from_arg_matches(&cmd.clone().try_get_matches_from(std::iter::once("init").chain(args.iter().copied())).unwrap()).unwrap();
        let d = parse(&["--host", "192.0.2.1", "--zone", "shop.example"]);
        assert_eq!(d, DeployConfig { hosts: vec!["192.0.2.1".into()], zone: "shop.example".into(), ..DeployConfig::default() }, "the flags' defaults are Default's");
        let d = parse(&["--host", "192.0.2.1", "--direct", "--staging", "--port-base", "30000", "--host-target", "192.0.2.1=aarch64-unknown-linux-musl"]);
        assert_eq!((d.form, d.staging, d.port_base), (Form::Direct, true, Some(30000)));
        assert_eq!(d.target_of("192.0.2.1"), "aarch64-unknown-linux-musl");
        let json = serde_json::to_value(&d).unwrap();
        assert_eq!(json["form"], "direct");
        assert_eq!(json["host_targets"]["192.0.2.1"], "aarch64-unknown-linux-musl");
        assert_eq!(serde_json::from_value::<DeployConfig>(json).unwrap(), d);
    }

    #[test]
    fn targets_in_use() {
        let d = DeployConfig {
            hosts: vec!["192.0.2.1".into(), "192.0.2.2".into(), "192.0.2.3".into()],
            host_targets: vec![("192.0.2.2".into(), "aarch64-unknown-linux-musl".into())],
            ..DeployConfig::default()
        };
        assert_eq!(d.targets(), ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"]);
        assert_eq!(staging_zone("shop.example.com"), "staging-shop.example.com");
    }
}
