//! A host's firewall (nftables), from the routes of the app nodes on it: one table, `inet
//! haplak`, which lets in ssh, DNS, HTTP and HTTPS from anyone, and each app's peer port
//! from that app's own nodes only. Everything else arriving is dropped.
//!
//! One table for the host, not one per app: each table's `policy drop` would drop the
//! others' peer traffic. haplak-mux writes it in mux form, and a direct-form app's
//! package in direct form, under the same name, so the two can never stack.

use crate::core::route::RouteConfig;
use std::net::IpAddr;

/// The table's name.
pub const TABLE: &str = "inet haplak";

/// The ruleset for a host running `routes`' nodes, with ssh on `ssh_port`. Loading it
/// replaces the table whole (the `delete` makes loading it again idempotent).
pub fn ruleset(routes: &[RouteConfig], ssh_port: u16) -> String {
    let mut sets = Vec::new();
    let mut rules = Vec::new();
    for (i, r) in routes.iter().enumerate() {
        rules.push(format!("        # {}: its nodes' own traffic, from its nodes only.", r.package));
        let (v4, v6): (Vec<&IpAddr>, Vec<&IpAddr>) = r.peers.iter().partition(|ip| ip.is_ipv4());
        for (suffix, family, kind, set) in [("4", "ip", "ipv4_addr", &v4), ("6", "ip6", "ipv6_addr", &v6)] {
            if set.is_empty() {
                continue;
            }
            // Set names may not hold every character a package name can.
            let name = format!("peers{i}_{suffix}");
            let elements = set.iter().map(|ip| ip.to_string()).collect::<Vec<_>>().join(", ");
            sets.push(format!("    # {}\n    set {name} {{\n        type {kind}\n        elements = {{ {elements} }}\n    }}", r.package));
            rules.push(format!("        {family} saddr @{name} meta l4proto {{ tcp, udp }} th dport {} accept", r.port_base));
        }
    }
    let mut out = format!(
        "# Written by haplak-mux (or a direct-form app's package): do not edit; it is\n\
         # written again whenever an app is installed or removed.\n\
         table {TABLE}\n\
         delete table {TABLE}\n\
         table {TABLE} {{\n"
    );
    for s in &sets {
        out.push_str(s);
        out.push('\n');
    }
    out.push_str(&format!(
        "    chain input {{\n\
         \x20       type filter hook input priority filter; policy drop;\n\
         \x20       ct state established,related accept\n\
         \x20       ct state invalid drop\n\
         \x20       iif lo accept\n\
         \x20       meta l4proto {{ icmp, ipv6-icmp }} accept\n\
         \x20       tcp dport {ssh_port} accept\n\
         \x20       # Every app's DNS, and its pages, through haplak-mux.\n\
         \x20       meta l4proto {{ tcp, udp }} th dport 53 accept\n\
         \x20       tcp dport {{ 80, 443 }} accept\n"
    ));
    for r in &rules {
        out.push_str(r);
        out.push('\n');
    }
    out.push_str("    }\n}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::route::Form;

    fn route(package: &str, port_base: u16, peers: &[&str]) -> RouteConfig {
        RouteConfig {
            package: package.into(),
            form: Form::Mux,
            zone: format!("{package}.example"),
            names: vec![],
            port_base,
            http: format!("127.0.0.1:{}", port_base + 1).parse().unwrap(),
            https: None,
            dns: None,
            peers: peers.iter().map(|p| p.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn each_app_lets_in_its_own_peers() {
        let nft = ruleset(&[route("shop", 21470, &["192.0.2.10", "2001:db8::30"]), route("staging-shop", 30000, &["192.0.2.10"])], 22);
        assert!(nft.starts_with("# Written by haplak-mux"));
        assert!(nft.contains("delete table inet haplak\n"));
        assert!(nft.contains("set peers0_4 {\n        type ipv4_addr\n        elements = { 192.0.2.10 }"), "{nft}");
        assert!(nft.contains("set peers0_6 {\n        type ipv6_addr\n        elements = { 2001:db8::30 }"), "{nft}");
        assert!(nft.contains("ip saddr @peers0_4 meta l4proto { tcp, udp } th dport 21470 accept"));
        assert!(nft.contains("ip6 saddr @peers0_6 meta l4proto { tcp, udp } th dport 21470 accept"));
        assert!(nft.contains("ip saddr @peers1_4 meta l4proto { tcp, udp } th dport 30000 accept"));
        assert!(!nft.contains("peers1_6"), "no empty set");
        assert!(nft.contains("tcp dport 22 accept"));
        assert!(nft.contains("policy drop"));
        let none = ruleset(&[], 2222);
        assert!(none.contains("tcp dport 2222 accept") && !none.contains("set "), "{none}");
    }
}
