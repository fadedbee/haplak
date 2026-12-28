//! What haplak-mux needs to know of each app node on its host: its `route.json`, which the
//! app writes (`shop route`, from its config) and the mux reads, so the two can't drift
//! apart. Also the names and numbers both sides agree on: package names, port blocks, and
//! the targets packages are built for.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

/// How a deployed node meets the internet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Form {
    /// Behind haplak-mux, which owns ports 53, 80 and 443 and forwards each connection to the
    /// app's loopback ports by name: many apps per host.
    #[default]
    Mux,
    /// The app binds 53, 80 and 443 itself: one app per host, with nothing in between.
    Direct,
}

impl Form {
    /// The form `--direct` asks for.
    pub fn of_direct(direct: bool) -> Form {
        if direct { Form::Direct } else { Form::Mux }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Form::Mux => "mux",
            Form::Direct => "direct",
        }
    }
}

/// How many ports from its `port_base` each package uses.
pub const BLOCK: u16 = 10;

/// How many a package that claims public ports of its own (a mail server's 25, 587 and
/// others) uses: the four of [`BLOCK`]'s it uses, then one for each claimed port.
pub const PORT_BLOCK: u16 = 20;

/// The first port of a block that serves a claimed port: after the peer port, HTTP, HTTPS
/// and DNS.
pub const FIRST_CLAIMED: u16 = 4;

/// The ports haplak-mux routes by name, which no package may claim whole.
pub const ROUTED_BY_NAME: [u16; 3] = [53, 80, 443];

/// The size of a package's block: [`PORT_BLOCK`] if it claims ports, else [`BLOCK`].
pub fn block_size(claims_ports: bool) -> u16 {
    if claims_ports { PORT_BLOCK } else { BLOCK }
}

/// Why a package can't claim `ports`, if it can't: one given twice, port 0, one haplak-mux
/// routes by name, or more than its block has room for.
pub fn claimable(ports: &[u16]) -> Result<(), String> {
    for (i, p) in ports.iter().enumerate() {
        if *p == 0 || ROUTED_BY_NAME.contains(p) {
            return Err(format!("port {p} can't be claimed: 53, 80 and 443 are shared by name, and 0 is no port"));
        }
        if ports[..i].contains(p) {
            return Err(format!("port {p} is given twice"));
        }
    }
    let room = PORT_BLOCK - FIRST_CLAIMED;
    if ports.len() > room as usize {
        return Err(format!("{} ports are claimed, and a block has room for {room}", ports.len()));
    }
    Ok(())
}

/// The range [`suggest_port_base`] chooses from: the lowest and highest bases.
pub const PORT_BASES: (u16, u16) = (20000, 59990);

/// The package a `staging-` cluster gets its name from is prefixed with this.
pub const STAGING: &str = "staging-";

/// haplak-mux's own package: no app may take its name.
pub const MUX: &str = "haplak-mux";

/// The Rust targets packages are built for, with their Debian architectures.
pub const TARGETS: [(&str, &str); 2] = [("x86_64-unknown-linux-musl", "amd64"), ("aarch64-unknown-linux-musl", "arm64")];

/// The target packages are built for unless a host says otherwise.
pub const DEFAULT_TARGET: &str = TARGETS[0].0;

/// A target's Debian architecture, or why it can't be packaged.
pub fn debian_arch(target: &str) -> Result<&'static str, String> {
    TARGETS.iter().find(|(t, _)| *t == target).map(|(_, a)| *a).ok_or_else(|| {
        let known: Vec<&str> = TARGETS.iter().map(|(t, _)| *t).collect();
        format!("target {target}: packages are built for {}", known.join(" or "))
    })
}

/// The package (and cluster, system user, unit and installed binary) for the app whose
/// binary is `app`: `shop`, or `staging-shop`. Debian names allow only `[a-z0-9+.-]`, so
/// `_` becomes `-` and capitals become small.
pub fn package_name(app: &str, staging: bool) -> Result<String, String> {
    let base: String = app.chars().map(|c| if c == '_' { '-' } else { c.to_ascii_lowercase() }).collect();
    let name = if staging { format!("{STAGING}{base}") } else { base };
    let ok = name.len() >= 2 && name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c));
    if !ok {
        return Err(format!("{app}: a package needs a name of letters, digits, '-', '+' and '.' (it was {name:?})"));
    }
    if name == MUX {
        return Err(format!("{name} is haplak-mux's own package"));
    }
    Ok(name)
}

/// A port block for `package`, from a hash of its name: the same name always gets the same
/// one, and two names rarely share one. A multiple of [`BLOCK`] in [`PORT_BASES`].
pub fn suggest_port_base(package: &str) -> u16 {
    // FNV-1a: stable across Rust versions and platforms, unlike `DefaultHasher`.
    let hash = package.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
    let blocks = (PORT_BASES.1 - PORT_BASES.0) / BLOCK + 1;
    PORT_BASES.0 + (hash % blocks as u64) as u16 * BLOCK
}

/// One app node, as its host's haplak-mux sees it: `/etc/haplak/<package>/route.json`.
/// Nothing in it is secret (the file is world-readable).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    /// The package, which is also the cluster's name.
    pub package: String,
    pub form: Form,
    /// The domain delegated to the cluster: every name in it is the app's.
    pub zone: String,
    /// The names outside the zone the app has certificates for (`www.example.org`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// Its peer port, and the first of its block of [`BLOCK`] ports.
    pub port_base: u16,
    /// Where it serves HTTP.
    pub http: SocketAddr,
    /// Where it serves HTTPS, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<SocketAddr>,
    /// Where its DNS listens (in mux form; in direct form, port 53 on its host's addresses).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<SocketAddr>,
    /// Its cluster's nodes' addresses (its own included), which the firewall lets reach
    /// `port_base`.
    pub peers: Vec<IpAddr>,
    /// Public TCP ports it claims whole (a mail server's 25, 587 and others), each with where
    /// it serves that port: in mux form a loopback port in its block, which haplak-mux
    /// forwards to with a PROXY header; in direct form the port itself. Only one package on
    /// a host may claim a port, and the firewall opens them to anyone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ports: BTreeMap<u16, SocketAddr>,
}

impl RouteConfig {
    /// The node's route, from its config file (as JSON: this crate knows configs' shape,
    /// not their types). It needs the cluster's DNS, since the zone is what the mux routes.
    pub fn of_config(config: &Value) -> Result<RouteConfig, String> {
        let at = |path: &[&str]| path.iter().fold(config, |v, key| v.get(key).unwrap_or(&Value::Null));
        let text = |path: &[&str]| at(path).as_str().map(str::to_string);
        let addr = |path: &[&str]| -> Result<Option<SocketAddr>, String> {
            match text(path) {
                None => Ok(None),
                Some(s) => s.parse().map(Some).map_err(|e| format!("{}: {s:?}: {e}", path.join("."))),
            }
        };
        let package = text(&["node", "cluster"]).ok_or("the config has no node.cluster")?;
        let zone = text(&["node", "dns", "zone"]).filter(|_| !at(&["node", "dns"]).is_null()).ok_or("the config has no node.dns: a node behind haplak-mux needs the cluster's DNS")?;
        let id = at(&["node", "id"]).as_u64().ok_or("the config has no node.id")?;
        let peers = at(&["node", "peers"]).as_array().ok_or("the config has no node.peers")?;
        let mut ips = Vec::new();
        let mut port_base = None;
        for p in peers {
            let a: SocketAddr = p.get("addr").and_then(Value::as_str).and_then(|a| a.parse().ok()).ok_or_else(|| format!("node.peers: {p} has no addr as IP:PORT"))?;
            ips.push(a.ip());
            if p.get("id").and_then(Value::as_u64) == Some(id) {
                port_base = Some(a.port());
            }
        }
        let port_base = port_base.ok_or_else(|| format!("node.peers has no node {id}, this node"))?;
        let http = addr(&["http"])?.ok_or("the config has no http address")?;
        let tls = !at(&["tls"]).is_null();
        let https = if tls { Some(addr(&["https"])?.ok_or("the config has tls but no https address")?) } else { None };
        let in_zone = |n: &str| n == zone || n.ends_with(&format!(".{zone}"));
        let names = if tls { at(&["tls", "names"]).as_array().into_iter().flatten().filter_map(Value::as_str).filter(|n| !in_zone(n)).map(str::to_string).collect() } else { Vec::new() };
        let listen: Vec<SocketAddr> = at(&["node", "dns", "listen"]).as_array().into_iter().flatten().filter_map(Value::as_str).filter_map(|a| a.parse().ok()).collect();
        let form = if at(&["proxy_protocol"]).as_bool() == Some(true) { Form::Mux } else { Form::Direct };
        let dns = match (form, listen.as_slice()) {
            (Form::Mux, [one]) => Some(*one),
            (Form::Mux, _) => return Err("behind haplak-mux, node.dns.listen must be one loopback address".into()),
            (Form::Direct, _) => None,
        };
        let mut ports = BTreeMap::new();
        if let Some(claimed) = at(&["ports"]).as_object() {
            for (port, a) in claimed {
                let public: u16 = port.parse().map_err(|_| format!("ports: {port:?} isn't a port"))?;
                let a = a.as_str().ok_or_else(|| format!("ports.{port}: not an address"))?;
                ports.insert(public, a.parse().map_err(|e| format!("ports.{port}: {a:?}: {e}"))?);
            }
        }
        let route = RouteConfig { package, form, zone, names, port_base, http, https, dns, peers: ips, ports };
        route.check()?;
        Ok(route)
    }

    /// Whether it can work: in mux form, every address the mux forwards to on loopback and
    /// in the block; names that are names.
    pub fn check(&self) -> Result<(), String> {
        let p = &self.package;
        if !valid_name(&self.zone) {
            return Err(format!("{p}: zone {:?} isn't a domain", self.zone));
        }
        if let Some(n) = self.names.iter().find(|n| !valid_name(n)) {
            return Err(format!("{p}: name {n:?} isn't a domain"));
        }
        let size = block_size(!self.ports.is_empty());
        if self.port_base.checked_add(size - 1).is_none() || self.port_base < 1024 {
            return Err(format!("{p}: port_base {} leaves no room for its block of {size} ports above 1023", self.port_base));
        }
        let claimed: Vec<u16> = self.ports.keys().copied().collect();
        claimable(&claimed).map_err(|e| format!("{p}: {e}"))?;
        match self.form {
            Form::Mux => {
                let block = self.port_base..self.port_base + size;
                let claims = self.ports.iter().map(|(port, a)| (format!("port {port}"), Some(*a)));
                let named = [("http", Some(self.http)), ("https", self.https), ("dns", self.dns)].map(|(w, a)| (w.to_string(), a));
                for (what, a) in named.into_iter().chain(claims) {
                    let Some(a) = a else { continue };
                    if !a.ip().is_loopback() || !block.contains(&a.port()) {
                        return Err(format!("{p}: its {what} address {a} must be a loopback address with a port in its block, {} to {}", block.start, block.end - 1));
                    }
                }
            }
            Form::Direct => {
                if let Some((port, a)) = self.ports.iter().find(|(port, a)| a.port() != **port) {
                    return Err(format!("{p}: in direct form it serves port {port} itself, not at {a}"));
                }
            }
        }
        Ok(())
    }

    /// Whether `name` (in lower case, without a final dot) is the app's: in its zone, or
    /// one of its other names.
    pub fn claims(&self, name: &str) -> bool {
        name == self.zone || name.strip_suffix(&self.zone).is_some_and(|s| s.ends_with('.')) || self.names.iter().any(|n| n == name)
    }

    /// Its block of ports: [`PORT_BLOCK`] of them if it claims ports, else [`BLOCK`].
    pub fn block(&self) -> std::ops::Range<u16> {
        self.port_base..self.port_base.saturating_add(block_size(!self.ports.is_empty()))
    }
}

/// A DNS name of labels (letters, digits, `-`), at most 253 bytes.
pub fn valid_name(name: &str) -> bool {
    let label = |l: &str| !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !l.starts_with('-') && !l.ends_with('-');
    !name.is_empty() && name.len() <= 253 && name.split('.').all(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn package_names() {
        assert_eq!(package_name("shop", false).unwrap(), "shop");
        assert_eq!(package_name("my_shop", true).unwrap(), "staging-my-shop");
        assert_eq!(package_name("Shop", false).unwrap(), "shop");
        assert!(package_name("haplak-mux", false).is_err());
        assert!(package_name("s", false).is_err());
        assert!(package_name("café", false).is_err());
    }

    #[test]
    fn port_bases_are_stable_blocks_in_range() {
        assert_eq!(suggest_port_base("shop"), suggest_port_base("shop"));
        assert_ne!(suggest_port_base("shop"), suggest_port_base("staging-shop"));
        for name in ["shop", "blog", "staging-shop", "a", "x".repeat(200).as_str()] {
            let b = suggest_port_base(name);
            assert!((PORT_BASES.0..=PORT_BASES.1).contains(&b) && b.is_multiple_of(BLOCK), "{name}: {b}");
        }
    }

    #[test]
    fn targets() {
        assert_eq!(debian_arch("x86_64-unknown-linux-musl"), Ok("amd64"));
        assert_eq!(debian_arch("aarch64-unknown-linux-musl"), Ok("arm64"));
        assert!(debian_arch("x86_64-unknown-linux-gnu").unwrap_err().contains("musl"));
    }

    fn mux_config() -> Value {
        json!({
            "node": {"id": 1, "cluster": "shop", "peers": [{"id": 0, "addr": "192.0.2.10:21470"}, {"id": 1, "addr": "[2001:db8::20]:21470"}, {"id": 2, "addr": "192.0.2.30:21470"}],
                     "dns": {"zone": "shop.example.com", "listen": ["127.0.0.1:21473"]}},
            "http": "127.0.0.1:21471", "https": "127.0.0.1:21472", "proxy_protocol": true,
            "tls": {"names": ["shop.example.com", "www.shop.example.com", "www.example.org"]},
        })
    }

    #[test]
    fn a_route_from_a_config() {
        let r = RouteConfig::of_config(&mux_config()).unwrap();
        assert_eq!((r.package.as_str(), r.form, r.zone.as_str(), r.port_base), ("shop", Form::Mux, "shop.example.com", 21470));
        assert_eq!(r.names, ["www.example.org"], "only the names outside the zone");
        assert_eq!((r.http.port(), r.https.map(|a| a.port()), r.dns.map(|a| a.port())), (21471, Some(21472), Some(21473)));
        assert_eq!(r.peers.len(), 3);
        let again: RouteConfig = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(again, r);
    }

    #[test]
    fn named_nodes_have_the_same_route() {
        let mut named = mux_config();
        named["node"]["peers"][0]["name"] = json!("ev");
        named["node"]["peers"][1]["name"] = json!("ny");
        assert_eq!(RouteConfig::of_config(&named), RouteConfig::of_config(&mux_config()));
        assert!(RouteConfig::of_config(&named).unwrap().claims("ev.shop.example.com"), "in its zone, like any name");
    }

    #[test]
    fn a_route_needs_what_the_mux_uses() {
        let err = |f: &dyn Fn(&mut Value)| {
            let mut c = mux_config();
            f(&mut c);
            RouteConfig::of_config(&c).unwrap_err()
        };
        assert!(err(&|c| c["node"]["dns"] = Value::Null).contains("node.dns"));
        assert!(err(&|c| c["http"] = json!("0.0.0.0:21471")).contains("loopback"));
        assert!(err(&|c| c["https"] = json!("127.0.0.1:443")).contains("block"));
        assert!(err(&|c| c["node"]["dns"]["listen"] = json!([])).contains("listen"));
        assert!(err(&|c| c["node"]["id"] = json!(7)).contains("no node 7"));
    }

    #[test]
    fn a_direct_route() {
        let mut c = mux_config();
        c["proxy_protocol"] = Value::Null;
        c["http"] = json!("[::]:80");
        c["https"] = json!("[::]:443");
        c["node"]["dns"]["listen"] = json!([]);
        let r = RouteConfig::of_config(&c).unwrap();
        assert_eq!((r.form, r.dns), (Form::Direct, None));
    }

    #[test]
    fn a_route_claiming_ports() {
        let mut c = mux_config();
        c["ports"] = json!({"25": "127.0.0.1:21474", "587": "127.0.0.1:21475", "993": "127.0.0.1:21489"});
        let r = RouteConfig::of_config(&c).unwrap();
        assert_eq!(r.ports.get(&25), Some(&"127.0.0.1:21474".parse().unwrap()));
        assert_eq!(r.block(), 21470..21490, "a block of twenty");
        let again: RouteConfig = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(again, r);
        assert!(!serde_json::to_string(&RouteConfig::of_config(&mux_config()).unwrap()).unwrap().contains("ports"), "none, none written");
        let err = |ports: Value| {
            let mut c = mux_config();
            c["ports"] = ports;
            RouteConfig::of_config(&c).unwrap_err()
        };
        assert!(err(json!({"25": "127.0.0.1:21490"})).contains("block"), "past the twenty");
        assert!(err(json!({"25": "0.0.0.0:21474"})).contains("loopback"));
        assert!(err(json!({"443": "127.0.0.1:21474"})).contains("shared by name"));
        assert!(err(json!({"smtp": "127.0.0.1:21474"})).contains("isn't a port"));
        // In direct form, the port itself.
        let mut d = c.clone();
        d["proxy_protocol"] = Value::Null;
        d["http"] = json!("[::]:80");
        d["https"] = json!("[::]:443");
        d["node"]["dns"]["listen"] = json!([]);
        d["ports"] = json!({"25": "[::]:25"});
        assert_eq!(RouteConfig::of_config(&d).unwrap().ports.len(), 1);
        d["ports"] = json!({"25": "[::]:2525"});
        assert!(RouteConfig::of_config(&d).unwrap_err().contains("itself"));
    }

    #[test]
    fn what_can_be_claimed() {
        assert_eq!(claimable(&[25, 110, 143, 465, 587, 993, 995]), Ok(()));
        assert!(claimable(&[25, 25]).unwrap_err().contains("twice"));
        assert!(claimable(&[53]).is_err() && claimable(&[0]).is_err());
        let many: Vec<u16> = (1000..1017).collect();
        assert!(claimable(&many).unwrap_err().contains("room for 16"));
    }

    #[test]
    fn what_a_route_claims() {
        let r = RouteConfig::of_config(&mux_config()).unwrap();
        for name in ["shop.example.com", "www.shop.example.com", "node1.shop.example.com", "www.example.org"] {
            assert!(r.claims(name), "{name}");
        }
        for name in ["example.com", "xshop.example.com", "example.org", "blog.example.org", "shop.example.com.evil"] {
            assert!(!r.claims(name), "{name}");
        }
    }
}
