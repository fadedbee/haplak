//! Every node's config, as JSON, for a cluster laid out on machines: the same function for a
//! cluster on one machine ([`dev_layout`]) and on many (the creator's `deploy init`).

use super::config::{DeployConfig, DevConfig};
use crate::pure::route::{FIRST_CLAIMED, Form};
use serde_json::{Value, json};

/// Where one node runs, and keeps its data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub id: u16,
    /// Its name besides `nodeN`, if it has one.
    pub name: Option<String>,
    /// Its peer address (`host:port`), as the other nodes reach it.
    pub peer: String,
    /// Where it serves its pages (`host:port`).
    pub http: String,
    /// Where it serves HTTPS, with certificates (`None`: the default, `[::]:443`).
    pub https: Option<String>,
    /// Where its DNS listens, if not on the default port at its own addresses.
    pub dns: Option<String>,
    /// The public ports it claims, each with where it serves it (`host:port`).
    pub ports: Vec<(u16, String)>,
    /// Its consensus log and blobs.
    pub data_dir: String,
    /// Its database file.
    pub db_path: String,
}

/// A cluster's nodes, and the files every node shares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The cluster's name: frames from another cluster are dropped.
    pub cluster: String,
    pub places: Vec<Place>,
    /// The secret the app signs cookies and forms with.
    pub secret_file: String,
    /// The secret the nodes sign (or encrypt) their peer frames with: a separate key, so
    /// neither use can be turned against the other.
    pub node_secret_file: String,
    /// The site's address, for links in emails; `None` for the address a request came to.
    pub base_url: Option<String>,
    /// For a cluster on the internet: its DNS zone, and its certificates.
    pub public: Option<Public>,
    /// Whether its HTTP and HTTPS connections start with a PROXY protocol header (behind
    /// haplak-mux).
    pub proxy_protocol: bool,
    /// Whether the nodes print emails' whole text (for an app with email); if not, their
    /// configs don't mention it.
    pub print_mail_text: bool,
    /// Whether admins must log in with a code, if the app's code isn't to say.
    pub admins_need_2fa: Option<bool>,
}

/// What a cluster on the internet has beside a local one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Public {
    /// The domain delegated to the cluster's nodes, which serve its DNS.
    pub zone: String,
    /// The ACME server certificates come from, and the account's contacts; `None` for no
    /// HTTPS (plain HTTP on port 80 only).
    pub acme: Option<(String, Vec<String>)>,
}

/// Let's Encrypt's servers: staging (certificates no browser trusts, and generous limits),
/// then production.
pub const LETS_ENCRYPT_STAGING: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";
pub const LETS_ENCRYPT: &str = "https://acme-v02.api.letsencrypt.org/directory";

/// Where a deployed node of package `package` keeps its config and secrets, on its host.
pub fn etc(package: &str) -> String {
    format!("/etc/haplak/{package}")
}

/// Where a deployed node of package `package` keeps its data: its log, database and
/// certificates (systemd's `StateDirectory=haplak/<package>`).
pub fn var(package: &str) -> String {
    format!("/var/lib/haplak/{package}")
}

/// A cluster on the hosts `deploy` names, one node each, for the app whose binary is `app`.
/// In mux form each node's peer port is the block's first, on its host's address, and its
/// HTTP, HTTPS and DNS are the next three, on loopback, behind haplak-mux, then any ports it
/// claims; in direct form they are ports 80, 443 and 53, and the claimed ports, on every
/// address.
pub fn deploy_layout(deploy: &DeployConfig, app: &str) -> Result<Layout, String> {
    deploy.check()?;
    let package = deploy.package(app)?;
    let base = deploy.port_base_for(&package);
    let var = var(&package);
    let places = deploy
        .hosts
        .iter()
        .enumerate()
        .map(|(i, host)| {
            let local = |n: u16| format!("127.0.0.1:{}", base + n);
            let (http, https, dns) = match deploy.form {
                Form::Mux => (local(1), Some(local(2)), Some(local(3))),
                Form::Direct => ("[::]:80".into(), Some("[::]:443".into()), None),
            };
            let ports = (deploy.ports.iter().enumerate())
                .map(|(j, &port)| match deploy.form {
                    Form::Mux => (port, local(FIRST_CLAIMED + j as u16)),
                    Form::Direct => (port, format!("[::]:{port}")),
                })
                .collect();
            Place { id: i as u16, name: host.name.clone(), peer: std::net::SocketAddr::new(host.ip, base).to_string(), http, https, dns, ports, data_dir: format!("{var}/log"), db_path: format!("{var}/{package}.redb") }
        })
        .collect();
    let acme = match deploy.acme.as_str() {
        "none" => None,
        "staging" => Some((LETS_ENCRYPT_STAGING.to_string(), deploy.contact.clone())),
        _ => Some((LETS_ENCRYPT.to_string(), deploy.contact.clone())),
    };
    let scheme = if acme.is_some() { "https" } else { "http" };
    Ok(Layout {
        cluster: package.clone(),
        places,
        secret_file: format!("{}/secret", etc(&package)),
        node_secret_file: format!("{}/node-secret", etc(&package)),
        base_url: Some(format!("{scheme}://{}", deploy.zone)),
        public: Some(Public { zone: deploy.zone.clone(), acme }),
        proxy_protocol: deploy.form == Form::Mux,
        print_mail_text: deploy.print_mail_text == Some(true),
        admins_need_2fa: deploy.admins_need_2fa,
    })
}

/// A cluster of `dev.nodes` nodes on this machine, keeping everything in `dir`.
pub fn dev_layout(dev: &DevConfig, dir: &str, cluster: &str) -> Layout {
    let places = (0..dev.nodes)
        .map(|i| Place {
            id: i,
            name: None,
            peer: format!("{}:{}", dev.host, dev.base_port + i),
            http: format!("{}:{}", dev.host, dev.http_base + i),
            https: None,
            dns: None,
            ports: Vec::new(),
            data_dir: format!("{dir}/n{i}"),
            db_path: format!("{dir}/n{i}.redb"),
        })
        .collect();
    Layout { cluster: cluster.into(), places, secret_file: format!("{dir}/secret"), node_secret_file: format!("{dir}/node-secret"), base_url: None, public: None, proxy_protocol: false, print_mail_text: dev.prints_mail_text(), admins_need_2fa: dev.admins_need_2fa }
}

/// Each node's config file: its name (`n0.json`) and contents.
pub fn configs(layout: &Layout) -> Vec<(String, Value)> {
    let peer = |p: &Place| match &p.name {
        Some(name) => json!({"id": p.id, "addr": p.peer, "name": name}),
        None => json!({"id": p.id, "addr": p.peer}),
    };
    let peers: Vec<Value> = layout.places.iter().map(peer).collect();
    layout
        .places
        .iter()
        .map(|p| {
            let mut config = json!({
                "node": {
                    "id": p.id,
                    "cluster": layout.cluster,
                    "data_dir": p.data_dir,
                    "quiet": true,
                    "peers": peers,
                    "secret_file": layout.node_secret_file,
                },
                "db": {"path": p.db_path},
                "http": p.http,
                "secret_file": layout.secret_file,
            });
            if let Some(url) = &layout.base_url {
                config["base_url"] = json!(url);
            }
            if layout.proxy_protocol {
                config["proxy_protocol"] = json!(true);
            }
            if layout.print_mail_text {
                config["mail"] = json!({"print_text": true});
            }
            if let Some(needed) = layout.admins_need_2fa {
                config["auth"] = json!({"admins_need_2fa": needed});
            }
            // On one machine there's no DNS to find another node by, so a live page whose node
            // has gone tries each node's address in turn (in order of id). Not when they listen
            // on every address, which no browser can be sent to.
            if layout.public.is_none() && layout.places.len() > 1 && layout.places.iter().all(|q| q.http.parse::<std::net::SocketAddr>().is_ok_and(|a| !a.ip().is_unspecified())) {
                config["rehome"] = layout.places.iter().map(|q| json!(q.http)).collect();
            }
            if !p.ports.is_empty() {
                config["ports"] = p.ports.iter().map(|(port, at)| (port.to_string(), json!(at))).collect::<serde_json::Map<_, _>>().into();
            }
            // On the internet: peer traffic encrypted, the log written through to disk, the
            // cluster's own DNS, and HTTPS.
            if let Some(public) = &layout.public {
                config["node"]["encrypt"] = json!(true);
                config["node"]["fsync"] = json!(true);
                config["node"]["dns"] = json!({"zone": public.zone});
                if let Some(dns) = &p.dns {
                    config["node"]["dns"]["listen"] = json!([dns]);
                }
                if let Some((directory, contact)) = &public.acme {
                    config["https"] = json!(p.https.as_deref().unwrap_or("[::]:443"));
                    config["tls"] = json!({
                        "agree_tos": true,
                        "names": [public.zone, format!("www.{}", public.zone)],
                        "directory": directory,
                        "contact": contact,
                    });
                }
            }
            (format!("n{}.json", p.id), config)
        })
        .collect()
}

/// Refuses a cluster that can't work as one: 0 nodes, or an even number (2 nodes stop when
/// either does, and any even number tolerates no more failures than one node fewer), as
/// every node would refuse it when it starts.
pub fn node_count_problem(nodes: u16) -> Result<(), String> {
    match nodes {
        0 => Err("a cluster needs at least one node".into()),
        2 => Err("2 nodes stop when either does: use 3 (or --nodes 1 for a single node)".into()),
        n if n % 2 == 0 => Err(format!("{n} nodes tolerate no more failures than {}: use {} or {}", n - 1, n - 1, n + 1)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dev_cluster_has_a_config_per_node() {
        let layout = dev_layout(&DevConfig::default(), ".haplak/dev", "shop");
        let configs = configs(&layout);
        assert_eq!(configs.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["n0.json", "n1.json", "n2.json"]);
        let (_, n1) = &configs[1];
        assert_eq!(n1["node"]["id"], 1);
        assert_eq!(n1["node"]["cluster"], "shop");
        assert_eq!(n1["node"]["data_dir"], ".haplak/dev/n1");
        assert_eq!(n1["node"]["peers"][2]["addr"], "127.0.0.1:7402");
        assert_eq!(n1["node"]["secret_file"], ".haplak/dev/node-secret");
        assert_eq!(n1["db"]["path"], ".haplak/dev/n1.redb");
        assert_eq!(n1["http"], "127.0.0.1:8081");
        assert_eq!(n1["secret_file"], ".haplak/dev/secret");
        assert!(n1.get("base_url").is_none());
        assert!(n1["node"].get("dns").is_none() && n1.get("tls").is_none());
        assert_eq!(n1["rehome"], json!(["127.0.0.1:8080", "127.0.0.1:8081", "127.0.0.1:8082"]), "every node's address, for pages to move to");
        assert_eq!((&n1["mail"], n1.get("auth")), (&json!({"print_text": true}), None), "only this machine can reach it");
        let codes = super::configs(&dev_layout(&DevConfig { admins_need_2fa: Some(false), print_mail_text: Some(false), ..DevConfig::default() }, "d", "shop"));
        assert_eq!((codes[0].1.get("mail"), &codes[0].1["auth"]), (None, &json!({"admins_need_2fa": false})));
        // Not for one node, nor for nodes listening on every address.
        let one = super::configs(&dev_layout(&DevConfig { nodes: 1, ..DevConfig::default() }, "d", "shop"));
        assert!(one[0].1.get("rehome").is_none());
        let everywhere = super::configs(&dev_layout(&DevConfig { host: "0.0.0.0".into(), ..DevConfig::default() }, "d", "shop"));
        assert!(everywhere[0].1.get("rehome").is_none() && everywhere[0].1.get("mail").is_none());
    }

    fn hosts(hosts: &[&str]) -> Vec<crate::pure::host::Host> {
        hosts.iter().map(|h| h.parse().unwrap()).collect()
    }

    fn deploy() -> DeployConfig {
        DeployConfig {
            hosts: hosts(&["192.0.2.10", "198.51.100.20", "2001:db8::30"]),
            zone: "shop.example".into(),
            contact: vec!["mailto:ops@shop.example".into()],
            agree_tos: true,
            ..DeployConfig::default()
        }
    }

    #[test]
    fn a_deployed_cluster_has_a_config_per_host() {
        let layout = deploy_layout(&DeployConfig { port_base: Some(21470), ..deploy() }, "shop").unwrap();
        let configs = configs(&layout);
        assert_eq!(configs.len(), 3);
        let (_, n2) = &configs[2];
        assert_eq!(n2["node"]["id"], 2);
        assert_eq!(n2["node"]["cluster"], "shop");
        assert_eq!(n2["node"]["peers"][0]["addr"], "192.0.2.10:21470");
        assert_eq!(n2["node"]["peers"][2]["addr"], "[2001:db8::30]:21470");
        assert_eq!(n2["node"]["data_dir"], "/var/lib/haplak/shop/log");
        assert_eq!(n2["node"]["secret_file"], "/etc/haplak/shop/node-secret");
        assert_eq!(n2["secret_file"], "/etc/haplak/shop/secret");
        assert_eq!((n2["node"]["encrypt"].as_bool(), n2["node"]["fsync"].as_bool()), (Some(true), Some(true)));
        assert_eq!(n2["node"]["dns"]["zone"], "shop.example");
        assert_eq!(n2["db"]["path"], "/var/lib/haplak/shop/shop.redb");
        // Behind haplak-mux: the block's next three ports, on loopback, with PROXY headers.
        assert_eq!((n2["http"].as_str(), n2["https"].as_str()), (Some("127.0.0.1:21471"), Some("127.0.0.1:21472")));
        assert_eq!(n2["node"]["dns"]["listen"], json!(["127.0.0.1:21473"]));
        assert_eq!(n2["proxy_protocol"], true);
        assert_eq!(n2["base_url"], "https://shop.example");
        assert_eq!(n2["tls"]["names"], json!(["shop.example", "www.shop.example"]));
        assert_eq!(n2["tls"]["directory"], LETS_ENCRYPT, "browser-trusted unless the test server is chosen");
        let route = crate::pure::route::RouteConfig::of_config(n2).unwrap();
        assert_eq!((route.package.as_str(), route.port_base, route.form), ("shop", 21470, Form::Mux));

        let plain = deploy_layout(&DeployConfig { acme: "none".into(), agree_tos: false, ..deploy() }, "shop").unwrap();
        let (_, n0) = &super::configs(&plain)[0];
        assert!(n0.get("tls").is_none() && n0.get("https").is_none());
        assert_eq!(n0["base_url"], "http://shop.example");
        let test = deploy_layout(&DeployConfig { acme: "staging".into(), ..deploy() }, "shop").unwrap();
        assert_eq!(super::configs(&test)[0].1["tls"]["directory"], LETS_ENCRYPT_STAGING);
    }

    #[test]
    fn named_hosts_name_their_peers() {
        let named = DeployConfig { hosts: hosts(&["192.0.2.10,ev", "198.51.100.20", "2001:db8::30,hk"]), ..deploy() };
        let named = configs(&deploy_layout(&named, "shop").unwrap());
        for (_, config) in &named {
            let peers = &config["node"]["peers"];
            assert_eq!((&peers[0]["name"], &peers[2]["name"]), (&json!("ev"), &json!("hk")), "every node knows every name");
            assert!(peers[1].get("name").is_none(), "and node 1 has none: {peers}");
        }
        // Names change nothing else.
        let plain = configs(&deploy_layout(&deploy(), "shop").unwrap());
        for ((_, mut named), (_, plain)) in named.into_iter().zip(plain) {
            for peer in named["node"]["peers"].as_array_mut().unwrap() {
                peer.as_object_mut().unwrap().remove("name");
            }
            assert_eq!(named, plain);
        }
    }

    #[test]
    fn a_hosts_target_is_found_by_address() {
        let d = DeployConfig { host_targets: vec![("2001:DB8:0::30".into(), "aarch64-unknown-linux-musl".into())], ..deploy() };
        assert_eq!(d.check(), Ok(()));
        assert_eq!(d.target_of("2001:db8::30".parse().unwrap()), "aarch64-unknown-linux-musl");
    }

    #[test]
    fn a_staging_cluster_is_another_package() {
        let layout = deploy_layout(&DeployConfig { staging: true, zone: "staging-shop.example".into(), ..deploy() }, "shop").unwrap();
        let (_, n0) = &configs(&layout)[0];
        assert_eq!(n0["node"]["cluster"], "staging-shop", "its own cluster: no frames cross");
        assert_eq!(n0["node"]["data_dir"], "/var/lib/haplak/staging-shop/log");
        assert_eq!(n0["secret_file"], "/etc/haplak/staging-shop/secret");
        let base = crate::pure::route::suggest_port_base("staging-shop");
        assert_eq!(n0["http"], format!("127.0.0.1:{}", base + 1), "its own block");
        assert_ne!(base, crate::pure::route::suggest_port_base("shop"));
        // Being a staging cluster switches nothing off; only being told to does.
        assert!(n0.get("mail").is_none() && n0.get("auth").is_none(), "{n0}");
        let told = DeployConfig { staging: true, zone: "staging-shop.example".into(), print_mail_text: Some(true), admins_need_2fa: Some(false), ..deploy() };
        let (_, n0) = &configs(&deploy_layout(&told, "shop").unwrap())[0];
        assert_eq!((&n0["mail"], &n0["auth"]), (&json!({"print_text": true}), &json!({"admins_need_2fa": false})));
        assert!(deploy_layout(&DeployConfig { zone: "shop.example".into(), ..told }, "shop").is_err());
    }

    #[test]
    fn a_direct_cluster_binds_the_public_ports() {
        let layout = deploy_layout(&DeployConfig { form: Form::Direct, ..deploy() }, "shop").unwrap();
        let (_, n1) = &configs(&layout)[1];
        assert_eq!((n1["http"].as_str(), n1["https"].as_str()), (Some("[::]:80"), Some("[::]:443")));
        assert!(n1["node"]["dns"].get("listen").is_none(), "port 53 on its own addresses");
        assert!(n1.get("proxy_protocol").is_none());
        let route = crate::pure::route::RouteConfig::of_config(n1).unwrap();
        assert_eq!(route.form, Form::Direct);
    }

    #[test]
    fn a_cluster_claiming_ports_has_twenty() {
        let mail = DeployConfig { port_base: Some(30000), ports: vec![25, 587, 993], ..deploy() };
        let (_, n1) = &configs(&deploy_layout(&mail, "mailcluster").unwrap())[1];
        assert_eq!(n1["ports"], json!({"25": "127.0.0.1:30004", "587": "127.0.0.1:30005", "993": "127.0.0.1:30006"}));
        let route = crate::pure::route::RouteConfig::of_config(n1).unwrap();
        assert_eq!((route.ports.len(), route.block()), (3, 30000..30020));
        let direct = DeployConfig { form: Form::Direct, ..mail.clone() };
        let (_, n0) = &configs(&deploy_layout(&direct, "mailcluster").unwrap())[0];
        assert_eq!(n0["ports"]["25"], "[::]:25");
        assert_eq!(
            crate::pure::route::RouteConfig::of_config(n0)
                .unwrap()
                .ports
                .len(),
            3
        );
        let (_, plain) = &configs(&deploy_layout(&deploy(), "shop").unwrap())[0];
        assert!(plain.get("ports").is_none());
        let err = |d: DeployConfig| deploy_layout(&d, "mailcluster").unwrap_err();
        assert!(err(DeployConfig { ports: vec![25, 443], ..mail.clone() }).contains("--ports"));
        assert!(err(DeployConfig { port_base: Some(65520), ..mail.clone() }).contains("block of 20"));
    }

    #[test]
    fn a_deployment_is_checked() {
        let err = |d: DeployConfig| deploy_layout(&d, "shop").unwrap_err();
        assert!(err(DeployConfig { hosts: hosts(&["192.0.2.1", "192.0.2.2"]), ..deploy() }).contains("2 nodes"));
        assert!(err(DeployConfig { hosts: hosts(&["192.0.2.1", "192.0.2.1,ny", "192.0.2.3"]), ..deploy() }).contains("twice"));
        assert!(err(DeployConfig { hosts: hosts(&["2001:db8::1", "2001:DB8:0::1", "192.0.2.3"]), ..deploy() }).contains("twice"), "one address, written two ways");
        assert!(err(DeployConfig { hosts: hosts(&["192.0.2.1,ny", "192.0.2.2", "192.0.2.3,NY"]), ..deploy() }).contains("two nodes are named ny"));
        assert!(err(DeployConfig { zone: "".into(), ..deploy() }).contains("--zone"));
        assert!(err(DeployConfig { agree_tos: false, ..deploy() }).contains("--agree-tos"));
        assert!(err(DeployConfig { contact: vec!["ops@shop.example".into()], ..deploy() }).contains("mailto:"));
        assert!(err(DeployConfig { acme: "other".into(), ..deploy() }).contains("--acme"));
        assert!(err(DeployConfig { port_base: Some(80), ..deploy() }).contains("--port-base"));
        assert!(err(DeployConfig { port_base: Some(65530), ..deploy() }).contains("--port-base"));
        assert!(err(DeployConfig { target: "x86_64-unknown-linux-gnu".into(), ..deploy() }).contains("musl"));
        assert!(err(DeployConfig { host_targets: vec![("192.0.2.99".into(), "aarch64-unknown-linux-musl".into())], ..deploy() }).contains("isn't one of"));
        assert!(err(DeployConfig { host_targets: vec![("192.0.2.10".into(), "armv7".into())], ..deploy() }).contains("--host-target"));
        assert!(err(DeployConfig { staging_memory_max: "lots".into(), ..deploy() }).contains("--staging-memory-max"));
    }

    #[test]
    fn counts_of_nodes() {
        assert!(node_count_problem(0).is_err());
        assert_eq!(node_count_problem(1), Ok(()));
        assert!(node_count_problem(2).is_err());
        assert_eq!(node_count_problem(3), Ok(()));
        assert!(node_count_problem(4).unwrap_err().contains("use 3 or 5"));
        assert_eq!(node_count_problem(5), Ok(()));
        assert!(node_count_problem(6).is_err());
    }
}
