//! A cluster's settings, as files and as flags: on this machine, and on machines of its own.

use super::host::Host;
use super::route::{DEFAULT_TARGET, Form, STAGING, block_size, package_name, suggest_port_base};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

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
    /// Whether each node prints the whole text of the emails it sends, with their links, as
    /// there is no mail server [default: true, if only this machine can reach `host`].
    #[cfg_attr(feature = "cli", arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub print_mail_text: Option<bool>,
    /// Whether admins must log in with a code from an app [default: as the app's code says].
    /// It may be false only if only this machine can reach `host`.
    #[cfg_attr(feature = "cli", arg(long, value_name = "BOOL"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admins_need_2fa: Option<bool>,
}

impl DevConfig {
    /// Refuses a cluster that can't work, or one that others can reach with a protection
    /// switched off.
    pub fn check(&self) -> Result<(), String> {
        super::cluster::node_count_problem(self.nodes)?;
        match switched_off(self.print_mail_text, self.admins_need_2fa) {
            Some(setting) if !self.is_private() => Err(format!("{setting}: only for a cluster that no other machine can reach, and others can reach {}", self.host)),
            _ => Ok(()),
        }
    }

    /// Whether only this machine can reach the nodes.
    pub fn is_private(&self) -> bool {
        let host = self.host.trim_start_matches('[').trim_end_matches(']');
        host.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
    }

    /// Whether the nodes print emails' text: as told, or if only this machine can reach them.
    pub fn prints_mail_text(&self) -> bool {
        self.print_mail_text.unwrap_or(self.is_private())
    }
}

/// The first of the two protections that these settings switch off, as a flag.
fn switched_off(print_mail_text: Option<bool>, admins_need_2fa: Option<bool>) -> Option<&'static str> {
    if print_mail_text == Some(true) {
        Some("--print-mail-text")
    } else if admins_need_2fa == Some(false) {
        Some("--admins-need-2fa false")
    } else {
        None
    }
}

impl Default for DevConfig {
    fn default() -> Self {
        DevConfig {
            nodes: 3,
            base_port: 7400,
            http_base: 8080,
            host: "127.0.0.1".into(),
            print_mail_text: None,
            admins_need_2fa: None,
        }
    }
}

/// A cluster on machines of its own, for `haplak deploy init`: `deploy/production/deploy.json`
/// (or `deploy/staging/`), and the same fields as flags.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct DeployConfig {
    /// A node's host, as its IP address (the other nodes, and the DNS delegation, reach it
    /// there), and optionally a name for the node besides `nodeN`: `192.0.2.10`, or
    /// `192.0.2.10,ev`; repeat for each node, in order: node 0 first.
    #[cfg_attr(
        feature = "cli",
        arg(long = "host", value_name = "IP[,NAME]", required = true)
    )]
    pub hosts: Vec<Host>,
    /// The domain the cluster serves, delegated to its nodes: `shop.example.com` [default
    /// with --staging: production's, as a sibling, `staging-shop.example.com`].
    #[cfg_attr(
        feature = "cli",
        arg(
            long,
            value_name = "DOMAIN",
            default_value = "",
            hide_default_value = true
        )
    )]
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
    /// loopback, behind haplak-mux), or twenty with --ports; distinct for every app sharing a
    /// host [default: from a hash of the package's name, kept in deploy.json].
    #[cfg_attr(feature = "cli", arg(long, value_name = "PORT"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_base: Option<u16>,
    /// Public TCP ports the app serves whole, beside 53, 80 and 443: a mail server's
    /// `25,110,143,465,587,993,995`. Behind haplak-mux, which forwards each to the app's
    /// block, only one app on a host may claim a port.
    #[cfg_attr(
        feature = "cli",
        arg(long, value_name = "PORT,...", value_delimiter = ',')
    )]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
    /// Certificates from Let's Encrypt: `production`, `staging` (its ACME test server,
    /// whose certificates no browser trusts, but whose limits are generous), or `none` (no
    /// HTTPS).
    #[cfg_attr(
        feature = "cli",
        arg(long, value_name = "SERVER", default_value = "production")
    )]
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
    /// Whether each node prints the whole text of the emails it sends, with their links, if
    /// it has no mail server [default: false]. It may be true only if the zone begins
    /// `staging-`.
    #[cfg_attr(feature = "cli", arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub print_mail_text: Option<bool>,
    /// Whether admins must log in with a code from an app [default: as the app's code says].
    /// It may be false only if the zone begins `staging-`.
    #[cfg_attr(feature = "cli", arg(long, value_name = "BOOL"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admins_need_2fa: Option<bool>,
}

impl Default for DeployConfig {
    fn default() -> Self {
        DeployConfig {
            hosts: Vec::new(),
            zone: String::new(),
            staging: false,
            form: Form::Mux,
            port_base: None,
            ports: Vec::new(),
            acme: "production".into(),
            agree_tos: false,
            contact: Vec::new(),
            ssh_user: None,
            target: DEFAULT_TARGET.into(),
            host_targets: Vec::new(),
            staging_memory_max: "1G".into(),
            print_mail_text: None,
            admins_need_2fa: None,
        }
    }
}

/// `--host-target IP=TARGET`.
#[cfg(feature = "cli")]
fn parse_host_target(s: &str) -> Result<(String, String), String> {
    let (ip, target) = s
        .split_once('=')
        .ok_or_else(|| format!("{s:?}: IP=TARGET"))?;
    Ok((ip.to_string(), target.to_string()))
}

/// `host_targets` as a JSON object, `{"198.51.100.20": "aarch64-unknown-linux-musl"}`.
mod pairs {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer>(pairs: &[(String, String)], s: S) -> Result<S::Ok, S::Error> {
        pairs
            .iter()
            .map(|(k, v)| (k, v))
            .collect::<BTreeMap<_, _>>()
            .serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(String, String)>, D::Error> {
        Ok(BTreeMap::<String, String>::deserialize(d)?
            .into_iter()
            .collect())
    }
}

impl DeployConfig {
    /// Refuses a deployment that can't work: a host or a node's name given twice, a cluster
    /// of 2, no zone, certificates without agreeing to the terms, ports below 1024, or a
    /// target packages aren't built for.
    pub fn check(&self) -> Result<(), String> {
        for (i, h) in self.hosts.iter().enumerate() {
            let before = &self.hosts[..i];
            if before.iter().any(|b| b.ip == h.ip) {
                return Err(format!(
                    "--host {h}: {} is given twice: one node per host",
                    h.ip
                ));
            }
            if let Some(name) = &h.name
                && before.iter().any(|b| b.name.as_ref() == Some(name))
            {
                return Err(format!("--host {h}: two nodes are named {name}"));
            }
        }
        super::cluster::node_count_problem(self.hosts.len() as u16)?;
        if !crate::pure::route::valid_name(&self.zone) {
            return Err(format!(
                "--zone {:?}: a domain, such as shop.example.com",
                self.zone
            ));
        }
        if let Some(setting) = switched_off(self.print_mail_text, self.admins_need_2fa)
            && !is_staging(&self.zone)
        {
            return Err(format!(
                "{setting}: only for a cluster whose zone begins {STAGING}, and {} doesn't",
                self.zone
            ));
        }
        match self.acme.as_str() {
            "none" => {}
            "staging" | "production" => {
                if !self.agree_tos {
                    return Err("certificates from Let's Encrypt need --agree-tos (its terms: https://letsencrypt.org/repository/), or --acme none for no HTTPS".into());
                }
                if let Some(c) = self.contact.iter().find(|c| !c.starts_with("mailto:")) {
                    return Err(format!(
                        "--contact {c}: a mailto: URL, such as mailto:ops@example.com"
                    ));
                }
            }
            other => {
                return Err(format!(
                    "--acme {other}: production, staging (the ACME test server) or none"
                ));
            }
        }
        crate::pure::route::claimable(&self.ports).map_err(|e| format!("--ports: {e}"))?;
        let size = block_size(!self.ports.is_empty());
        if let Some(base) = self.port_base
            && !(1024..=u16::MAX - (size - 1)).contains(&base)
        {
            return Err(format!(
                "--port-base {base}: from 1024 to {}, leaving room for its block of {size} ports",
                u16::MAX - (size - 1)
            ));
        }
        crate::pure::route::debian_arch(&self.target).map_err(|e| format!("--{e}"))?;
        for (ip, target) in &self.host_targets {
            if !self.hosts.iter().any(|h| same_ip(ip, h.ip)) {
                return Err(format!(
                    "--host-target {ip}={target}: {ip} isn't one of the --host addresses"
                ));
            }
            crate::pure::route::debian_arch(target)
                .map_err(|e| format!("--host-target {ip}={target}: {e}"))?;
        }
        let size = self
            .staging_memory_max
            .trim_end_matches(['K', 'M', 'G', 'T']);
        if size.is_empty()
            || !size.chars().all(|c| c.is_ascii_digit())
            || self.staging_memory_max.len() - size.len() > 1
        {
            return Err(format!(
                "--staging-memory-max {:?}: a size, such as 1G or 512M",
                self.staging_memory_max
            ));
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
    pub fn target_of(&self, ip: IpAddr) -> &str {
        self.host_targets
            .iter()
            .find(|(h, _)| same_ip(h, ip))
            .map(|(_, t)| t.as_str())
            .unwrap_or(&self.target)
    }

    /// Every target in use, each once, `target` first if any host uses it.
    pub fn targets(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for h in &self.hosts {
            let t = self.target_of(h.ip);
            if !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }
}

/// Whether `text` is the address `ip`, however it's written (IPv6 has several ways).
fn same_ip(text: &str, ip: IpAddr) -> bool {
    text.parse() == Ok(ip)
}

/// The sibling zone a `staging-` package gets by default, from production's:
/// `shop.example.com` becomes `staging-shop.example.com`, delegated by the parent like
/// production's (a child zone would need production's DNS to hand out referrals).
pub fn staging_zone(production: &str) -> String {
    format!("{STAGING}{production}")
}

/// Whether `domain` is a staging cluster's: it begins `staging-`. That permits a protection to
/// be switched off there; it never switches one off.
pub fn is_staging(domain: &str) -> bool {
    domain
        .get(..STAGING.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(STAGING))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protections_are_switched_off_only_where_no_one_else_is() {
        let dev = |host: &str, print, codes| DevConfig { host: host.into(), print_mail_text: print, admins_need_2fa: codes, ..DevConfig::default() };
        for host in ["127.0.0.1", "127.0.0.2", "[::1]"] {
            assert!(dev(host, None, None).prints_mail_text() && !dev(host, Some(false), None).prints_mail_text());
            dev(host, Some(true), Some(false)).check().unwrap();
        }
        for host in ["0.0.0.0", "[::]", "192.168.1.2"] {
            assert!(!dev(host, None, None).prints_mail_text());
            dev(host, Some(false), Some(true)).check().unwrap();
            assert!(dev(host, Some(true), None).check().unwrap_err().contains("--print-mail-text"));
            assert!(dev(host, None, Some(false)).check().unwrap_err().contains("--admins-need-2fa"));
        }

        let deploy = |zone: &str, print, codes| {
            DeployConfig { hosts: vec!["192.0.2.1".parse().unwrap()], zone: zone.into(), staging: true, acme: "staging".into(), agree_tos: true, print_mail_text: print, admins_need_2fa: codes, ..DeployConfig::default() }.check()
        };
        deploy("staging-shop.example", Some(true), Some(false)).unwrap();
        // Neither the package nor Let's Encrypt's test server makes a zone a staging one.
        for zone in ["shop.example", "shop.staging-x.example", "mystaging-shop.example", "staging.example"] {
            deploy(zone, None, None).unwrap();
            deploy(zone, Some(false), Some(true)).unwrap();
            assert!(deploy(zone, Some(true), None).unwrap_err().contains(zone), "{zone}");
            assert!(deploy(zone, None, Some(false)).unwrap_err().contains(zone), "{zone}");
        }
        assert!(is_staging("Staging-shop.example") && !is_staging("stag") && !is_staging("stagingé"));
    }

    #[cfg(feature = "cli")]
    #[test]
    fn the_flags_fill_the_same_struct_as_deploy_json() {
        use clap::{Args, FromArgMatches};
        let cmd = DeployConfig::augment_args(clap::Command::new("init"));
        cmd.clone().debug_assert();
        let parse = |args: &[&str]| {
            DeployConfig::from_arg_matches(
                &cmd.clone()
                    .try_get_matches_from(std::iter::once("init").chain(args.iter().copied()))
                    .unwrap(),
            )
            .unwrap()
        };
        let d = parse(&["--host", "192.0.2.1", "--zone", "shop.example"]);
        assert_eq!(
            d,
            DeployConfig {
                hosts: vec!["192.0.2.1".parse().unwrap()],
                zone: "shop.example".into(),
                ..DeployConfig::default()
            },
            "the flags' defaults are Default's"
        );
        let d = parse(&[
            "--host",
            "192.0.2.1",
            "--direct",
            "--staging",
            "--port-base",
            "30000",
            "--host-target",
            "192.0.2.1=aarch64-unknown-linux-musl",
            "--ports",
            "25,587",
        ]);
        assert_eq!(
            (d.form, d.staging, d.port_base, d.ports.as_slice()),
            (Form::Direct, true, Some(30000), &[25, 587][..])
        );
        assert_eq!(
            d.target_of("192.0.2.1".parse().unwrap()),
            "aarch64-unknown-linux-musl"
        );
        let json = serde_json::to_value(&d).unwrap();
        assert_eq!(json["form"], "direct");
        assert_eq!(
            json["host_targets"]["192.0.2.1"],
            "aarch64-unknown-linux-musl"
        );
        assert_eq!(serde_json::from_value::<DeployConfig>(json).unwrap(), d);
        // Hosts with names: the same text in the file as in the flag.
        let d = parse(&["--host", "192.0.2.1,ev", "--host", "192.0.2.2"]);
        assert_eq!(d.hosts[0].name.as_deref(), Some("ev"));
        assert_eq!(
            serde_json::to_value(&d).unwrap()["hosts"],
            serde_json::json!(["192.0.2.1,ev", "192.0.2.2"])
        );
        let refused = cmd
            .clone()
            .try_get_matches_from(["init", "--host", "192.0.2.1,www"])
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("--host") && refused.contains("already means"),
            "{refused}"
        );
    }

    #[test]
    fn targets_in_use() {
        let d = DeployConfig {
            hosts: ["192.0.2.1", "192.0.2.2", "192.0.2.3"]
                .map(|h| h.parse().unwrap())
                .into(),
            host_targets: vec![("192.0.2.2".into(), "aarch64-unknown-linux-musl".into())],
            ..DeployConfig::default()
        };
        assert_eq!(
            d.targets(),
            ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"]
        );
        assert_eq!(staging_zone("shop.example.com"), "staging-shop.example.com");
    }
}
