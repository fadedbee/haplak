//! Whether, and where, a live page whose node has gone may move to another node
//! (haplak-view's [`Rehome`]), from the node's config: its `rehome` setting, the cluster's DNS
//! names and its certificate's.

use haplak_view::Rehome;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::fmt;
use std::str::FromStr;

/// The `rehome` setting: whether a live page whose node has gone may move to another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RehomeSetting {
    /// With the cluster's DNS and `tls` (`"auto"`, or no setting): a page tries a fresh name
    /// under `live.<zone>`, which the certificate then also carries.
    #[default]
    Auto,
    /// With the cluster's DNS, with or without `tls` (`true`): for a cluster without HTTPS, such
    /// as one being tried out.
    On,
    /// Never (`false`): a page reconnects by its own name, as the browser chooses.
    Off,
    /// Every node's address (`["127.0.0.1:8080", "127.0.0.1:8081"]`), tried in turn: a cluster
    /// on one machine, which has no DNS of its own.
    Hosts(Vec<String>),
}

impl FromStr for RehomeSetting {
    type Err = String;

    /// `auto`, `true`, `false`, or the nodes' addresses separated by commas.
    fn from_str(s: &str) -> Result<RehomeSetting, String> {
        match s.trim() {
            "auto" => Ok(RehomeSetting::Auto),
            "true" => Ok(RehomeSetting::On),
            "false" => Ok(RehomeSetting::Off),
            "" => Err("auto, true, false, or every node's HOST:PORT, separated by commas".into()),
            list => {
                let hosts: Vec<String> = list.split(',').map(|h| h.trim().to_string()).collect();
                match hosts.iter().find(|h| !h.contains(':') || h.contains(char::is_whitespace)) {
                    Some(bad) => Err(format!("{bad:?} isn't auto, true, false or a HOST:PORT")),
                    None => Ok(RehomeSetting::Hosts(hosts)),
                }
            }
        }
    }
}

impl fmt::Display for RehomeSetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RehomeSetting::Auto => f.write_str("auto"),
            RehomeSetting::On => f.write_str("true"),
            RehomeSetting::Off => f.write_str("false"),
            RehomeSetting::Hosts(h) => f.write_str(&h.join(",")),
        }
    }
}

impl Serialize for RehomeSetting {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            RehomeSetting::Auto => s.serialize_str("auto"),
            RehomeSetting::On => s.serialize_bool(true),
            RehomeSetting::Off => s.serialize_bool(false),
            RehomeSetting::Hosts(h) => h.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for RehomeSetting {
    /// `true`, `false`, `"auto"` (or nothing), or a list of addresses.
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<RehomeSetting, D::Error> {
        use serde::de::Error;
        match Value::deserialize(d)? {
            Value::Null => Ok(RehomeSetting::Auto),
            Value::Bool(true) => Ok(RehomeSetting::On),
            Value::Bool(false) => Ok(RehomeSetting::Off),
            Value::String(s) => s.parse().map_err(D::Error::custom),
            Value::Array(a) => {
                let hosts = a.iter().map(|h| h.as_str().map(str::to_string)).collect::<Option<Vec<String>>>();
                let hosts = hosts.ok_or_else(|| D::Error::custom("rehome: a list of HOST:PORT strings"))?;
                RehomeSetting::from_str(&hosts.join(",")).map_err(D::Error::custom)
            }
            other => Err(D::Error::custom(format!("rehome: true, false, \"auto\" or a list of HOST:PORT, not {other}"))),
        }
    }
}

/// The cluster's names, from its DNS config.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
    /// The zone (`shop.example`).
    pub zone: String,
    /// Its aliases, whole (`www.shop.example`).
    pub aliases: Vec<String>,
    /// Each node's names, whole, by id: `node2.shop.example`, then `f00.shop.example` if the
    /// node has a name.
    pub nodes: Vec<Vec<String>>,
    /// The parent of the fresh names, `live.shop.example`.
    pub live: String,
    /// With `tls`: the certificate's names, and whether each node's also carries the node's
    /// own names (`tls.node_name`), without which no page can be sent to them.
    pub tls: Option<(Vec<String>, bool)>,
}

/// What haplak-view is given, if pages may move: `None` when they may not (`false`, or `auto`
/// without DNS and `tls`). `true` without DNS is a mistake in the config.
pub fn rehome(setting: &RehomeSetting, names: Option<&Names>) -> Result<Option<Rehome>, String> {
    match setting {
        RehomeSetting::Off => Ok(None),
        RehomeSetting::Hosts(hosts) => Ok(Some(Rehome { hosts: hosts.clone(), ..Rehome::default() })),
        RehomeSetting::Auto => Ok(names.filter(|n| n.tls.is_some()).map(with_dns)),
        RehomeSetting::On => match names {
            Some(n) => Ok(Some(with_dns(n))),
            None => Err("rehome is true, which needs the cluster's DNS (node.dns) for its fresh names: add it, or list every node's HOST:PORT".into()),
        },
    }
}

fn with_dns(n: &Names) -> Rehome {
    let mut names = vec![n.zone.clone()];
    names.extend(n.aliases.iter().cloned());
    if let Some((tls_names, _)) = &n.tls {
        // A wildcard's names can't be listed; a page at one reconnects by its own name.
        names.extend(tls_names.iter().filter(|t| !t.starts_with("*.")).cloned());
    }
    let mut seen = std::collections::BTreeSet::new();
    names.retain(|x| seen.insert(x.to_ascii_lowercase()));
    let reachable = n.tls.as_ref().is_none_or(|(_, node_names)| *node_names);
    Rehome { live: Some(n.live.clone()), hosts: Vec::new(), names, nodes: if reachable { n.nodes.concat() } else { Vec::new() } }
}

/// The name the certificate must also carry for the fresh names: `*.live.shop.example`.
pub fn certificate_name(r: &Rehome) -> Option<String> {
    r.live.as_ref().map(|l| format!("*.{l}"))
}

/// The Content Security Policy's `connect-src` sources a page needs to move: the fresh names,
/// each node's names, or each node's address, each for sockets and for asking first over HTTP
/// (`haplak_view::pure::ready`).
pub fn connect_sources(r: &Rehome, https: bool) -> Vec<String> {
    let schemes = if https { ["wss", "https"] } else { ["ws", "http"] };
    let live = r.live.iter().map(|l| format!("*.{l}"));
    live.chain(r.nodes.iter().cloned()).chain(r.hosts.iter().cloned()).flat_map(|h| schemes.map(|s| format!("{s}://{h}"))).collect()
}

/// Where pages told to leave a stopping node `me` go first: the other functioning nodes,
/// nearest first (by the lowest round trip measured to each; those not measured last, by id),
/// by each one's first name, or on one machine by its address (`rehome.hosts`, in order of
/// id). Nothing if they can't be sent to nodes' names.
pub fn go(me: u16, nodes: &[(u16, bool, Option<u64>)], names: &[Vec<String>], rehome: &Rehome) -> Vec<String> {
    let by_address: Vec<Vec<String>>;
    let names = if rehome.hosts.is_empty() {
        if rehome.nodes.is_empty() {
            return Vec::new();
        }
        names
    } else {
        by_address = rehome.hosts.iter().map(|h| vec![h.clone()]).collect();
        &by_address
    };
    let mut others: Vec<&(u16, bool, Option<u64>)> = nodes.iter().filter(|(id, working, _)| *id != me && *working).collect();
    others.sort_by_key(|(id, _, rtt)| (rtt.is_none(), *rtt, *id));
    others.iter().filter_map(|(id, _, _)| names.get(*id as usize)?.first().cloned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop(tls: Option<(Vec<String>, bool)>) -> Names {
        Names {
            zone: "shop.example".into(),
            aliases: vec!["www.shop.example".into()],
            nodes: vec![vec!["node0.shop.example".into()], vec!["node1.shop.example".into(), "ev.shop.example".into()], vec!["node2.shop.example".into()]],
            live: "live.shop.example".into(),
            tls,
        }
    }

    #[test]
    fn the_setting_is_read_from_json_and_flags() {
        let read = |j: &str| serde_json::from_str::<RehomeSetting>(j);
        assert_eq!(read("true").unwrap(), RehomeSetting::On);
        assert_eq!(read("false").unwrap(), RehomeSetting::Off);
        assert_eq!(read("\"auto\"").unwrap(), RehomeSetting::Auto);
        assert_eq!(read("null").unwrap(), RehomeSetting::Auto);
        assert_eq!(read(r#"["127.0.0.1:8080", "127.0.0.1:8081"]"#).unwrap(), RehomeSetting::Hosts(vec!["127.0.0.1:8080".into(), "127.0.0.1:8081".into()]));
        assert!(read(r#"["localhost"]"#).is_err());
        assert!(read("3").is_err());
        assert_eq!("127.0.0.1:8080, 127.0.0.1:8081".parse::<RehomeSetting>().unwrap(), RehomeSetting::Hosts(vec!["127.0.0.1:8080".into(), "127.0.0.1:8081".into()]));
        for s in [RehomeSetting::Auto, RehomeSetting::On, RehomeSetting::Off, RehomeSetting::Hosts(vec!["[::1]:80".into()])] {
            assert_eq!(s.to_string().parse::<RehomeSetting>().unwrap(), s, "{s}");
            assert_eq!(read(&serde_json::to_string(&s).unwrap()).unwrap(), s);
        }
    }

    #[test]
    fn pages_move_with_dns_and_tls_unless_told_otherwise() {
        let tls = Some((vec!["shop.example".to_string(), "www.shop.example.org".to_string(), "*.other.org".to_string()], true));
        let r = rehome(&RehomeSetting::Auto, Some(&shop(tls.clone()))).unwrap().unwrap();
        assert_eq!(r.live.as_deref(), Some("live.shop.example"));
        assert_eq!(r.names, ["shop.example", "www.shop.example", "www.shop.example.org"], "the zone, its aliases, the certificate's names but wildcards");
        assert_eq!(r.nodes, ["node0.shop.example", "node1.shop.example", "ev.shop.example", "node2.shop.example"]);
        assert_eq!(certificate_name(&r).as_deref(), Some("*.live.shop.example"));
        // Without HTTPS, only when asked; without DNS, not at all, unless given the addresses.
        assert_eq!(rehome(&RehomeSetting::Auto, Some(&shop(None))).unwrap(), None);
        assert!(rehome(&RehomeSetting::On, Some(&shop(None))).unwrap().is_some());
        assert_eq!(rehome(&RehomeSetting::Auto, None).unwrap(), None);
        assert!(rehome(&RehomeSetting::On, None).unwrap_err().contains("node.dns"));
        assert_eq!(rehome(&RehomeSetting::Off, Some(&shop(tls))).unwrap(), None);
        let laptop = rehome(&RehomeSetting::Hosts(vec!["127.0.0.1:8080".into()]), None).unwrap().unwrap();
        assert_eq!((laptop.live, laptop.hosts), (None, vec!["127.0.0.1:8080".to_string()]));
        // Certificates without the nodes' own names: no page can be sent to them.
        let r = rehome(&RehomeSetting::Auto, Some(&shop(Some((vec![], false))))).unwrap().unwrap();
        assert!(r.nodes.is_empty());
    }

    #[test]
    fn the_policy_lets_pages_connect_where_they_may_move() {
        let r = rehome(&RehomeSetting::On, Some(&shop(None))).unwrap().unwrap();
        let sources = connect_sources(&r, true);
        assert_eq!(sources[..2], ["wss://*.live.shop.example", "https://*.live.shop.example"]);
        assert_eq!(sources.len(), 10, "each name to connect to, and to ask");
        let laptop = Rehome { hosts: vec!["127.0.0.1:8081".into()], ..Rehome::default() };
        assert_eq!(connect_sources(&laptop, false), ["ws://127.0.0.1:8081", "http://127.0.0.1:8081"]);
    }

    #[test]
    fn a_stopping_node_sends_its_pages_to_the_nearest_working_nodes() {
        let names = shop(None).nodes;
        let r = rehome(&RehomeSetting::On, Some(&shop(None))).unwrap().unwrap();
        let nodes = [(0, true, None), (1, true, Some(900)), (2, true, Some(300))];
        assert_eq!(go(0, &nodes, &names, &r), ["node2.shop.example", "node1.shop.example"]);
        let nodes = [(0, true, None), (1, true, None), (2, false, Some(300))];
        assert_eq!(go(1, &nodes, &names, &r), ["node0.shop.example"], "not one that isn't working, nor itself");
        assert!(go(0, &nodes, &names, &Rehome { nodes: vec![], ..r }).is_empty());
        // On one machine, by address.
        let laptop = Rehome { hosts: vec!["127.0.0.1:8080".into(), "127.0.0.1:8081".into(), "127.0.0.1:8082".into()], ..Rehome::default() };
        let nodes = [(0, true, Some(50)), (1, true, Some(40)), (2, true, Some(30))];
        assert_eq!(go(0, &nodes, &[], &laptop), ["127.0.0.1:8082", "127.0.0.1:8081"]);
    }
}
