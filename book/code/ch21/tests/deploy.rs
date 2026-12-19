//! The deployments `haplak deploy init` wrote: the shop (in `deploy/production/`) and its
//! `staging-` package (in `deploy/staging/`). Each node's config is one the shop accepts,
//! with HTTPS from Let's Encrypt, the cluster's own DNS, encrypted peer traffic, and its
//! own block of ports behind haplak-mux.

use haplak::Config;
use haplak::cluster_config::RouteConfig;

/// Node `i`'s config, as `deploy/<kind>/` holds it.
fn config(kind: &str, i: u16) -> Config {
    let dir = env!("CARGO_MANIFEST_DIR");
    let path = format!("{dir}/deploy/{kind}/n{i}/config.json");
    Config::load(std::path::Path::new(&path)).unwrap()
}

// ANCHOR: configs
#[test]
fn every_deployed_config_is_one_the_shop_accepts() {
    for i in 0..3 {
        let config = config("production", i);
        let node = config.node.clone().normalise().unwrap(); // <1>
        let tls = config.tls.clone().unwrap().normalise(&node).unwrap();
        assert_eq!(node.id, i);
        assert!(node.encrypt && node.fsync);
        let names = tls.identifiers(&node); // <2>
        assert_eq!(
            names,
            [
                "kettle-and-crumb.example".to_string(),
                "www.kettle-and-crumb.example".to_string(),
                format!("node{i}.kettle-and-crumb.example"),
            ]
        );
        assert!(tls.directory.starts_with("https://acme-v02")); // <3>
        let json = serde_json::to_value(&config).unwrap();
        let route = RouteConfig::of_config(&json).unwrap(); // <4>
        assert_eq!(route.zone, "kettle-and-crumb.example");
        assert!(route.http.ip().is_loopback() && config.proxy_protocol);
    }
}
// ANCHOR_END: configs

// ANCHOR: staging
#[test]
fn staging_is_a_cluster_of_its_own() {
    let shop = config("production", 0);
    let staging = config("staging", 0);
    assert_eq!(staging.node.cluster, "staging-shop");
    let dns = staging.node.dns.as_ref().unwrap();
    assert_eq!(dns.zone, "staging-kettle-and-crumb.example");
    let route = |c: &Config| {
        RouteConfig::of_config(&serde_json::to_value(c).unwrap())
            .unwrap()
    };
    let (a, b) = (route(&shop).block(), route(&staging).block());
    assert!(a.end <= b.start || b.end <= a.start, "{a:?} overlaps {b:?}");
    assert_ne!(staging.secret_file, shop.secret_file);
}
// ANCHOR_END: staging

// ANCHOR: firewall
/// `firewall.ufw`: the firewall rules haplak-mux makes (`haplak-mux firewall`) for a host
/// running both the shop and its staging cluster, from their routes.
#[test]
fn the_hosts_firewall_is_made_from_the_routes() {
    let route = |kind| {
        let json = serde_json::to_value(config(kind, 0)).unwrap();
        RouteConfig::of_config(&json).unwrap()
    };
    let routes = [route("production"), route("staging")];
    let made = haplak::cluster_config::core::firewall::ruleset(&routes, 22);
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/firewall.ufw");
    if std::env::var_os("BLESS").is_some() {
        std::fs::write(path, &made).unwrap();
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), made);
}
// ANCHOR_END: firewall
