//! A host's firewall, as ufw rules, from the routes of the app nodes on it: ssh, DNS, HTTP and
//! HTTPS from anyone, the ports an app claims (a mail server's 25 and others) from anyone,
//! and each app's peer port from that app's own nodes only. ufw's own default (`deny
//! incoming`) drops everything else.
//!
//! ssh, DNS, HTTP and HTTPS are added as plain rules, and never deleted: ufw skips one that
//! is already there, so a host's own rules stay its own, and updating or removing an app can't
//! lock anyone out. Each app's peer-port and claimed-port rules carry the comment `haplak:<package>`, so they
//! can be found again: applying the rules deletes every rule so marked, then adds them afresh.
//! haplak-mux applies them in mux form (`haplak-mux firewall --apply`), and a direct-form app's
//! install script in direct form, from the same file.

use crate::core::route::RouteConfig;
use std::net::IpAddr;

/// The comment that marks the rules haplak may delete: `haplak:<package>`.
pub const TAG: &str = "haplak:";

/// The rules for a host running `routes`' nodes, with ssh on `ssh_port`: each the arguments to
/// one `ufw` command, separated by spaces (no argument has one).
pub fn rules(routes: &[RouteConfig], ssh_port: u16) -> Vec<String> {
    let mut rules = vec![format!("allow {ssh_port}/tcp"), "allow 53".to_string(), "allow 80/tcp".to_string(), "allow 443/tcp".to_string()];
    for r in routes {
        let mut peers: Vec<&IpAddr> = r.peers.iter().collect();
        peers.sort();
        peers.dedup();
        for ip in peers {
            for proto in ["tcp", "udp"] {
                rules.push(format!("allow proto {proto} from {ip} to any port {} comment {TAG}{}", r.port_base, r.package));
            }
        }
        for port in r.ports.keys() {
            rules.push(format!("allow proto tcp to any port {port} comment {TAG}{}", r.package));
        }
    }
    rules
}

/// The file the rules are kept in (`firewall.ufw`): a line per rule, after a comment saying
/// what it is.
pub fn ruleset(routes: &[RouteConfig], ssh_port: u16) -> String {
    let mut out = String::from(
        "# Written by haplak-mux (or a direct-form app's package): do not edit. Each line is\n\
         # one ufw rule; each app's own rules are marked haplak:<package>, and replaced\n\
         # whenever an app is installed or removed.\n",
    );
    for rule in rules(routes, ssh_port) {
        out.push_str(&rule);
        out.push('\n');
    }
    out
}

/// The rules in a ruleset file: its lines, but for comments and blank ones.
pub fn rules_in(ruleset: &str) -> Vec<String> {
    ruleset.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect()
}

/// The numbers of the rules `ufw status numbered` shows marked as haplak's (for `package`
/// only, if given), last first, as they must be deleted (each deletion renumbers the rules
/// after it).
pub fn marked(status_numbered: &str, package: Option<&str>) -> Vec<u32> {
    let mark = match package {
        Some(p) => format!("# {TAG}{p}"),
        None => format!("# {TAG}"),
    };
    let mut numbers: Vec<u32> = status_numbered
        .lines()
        .filter(|l| match package {
            Some(_) => l.trim_end().ends_with(&mark),
            None => l.contains(&mark),
        })
        .filter_map(|l| l.trim_start().strip_prefix('[')?.split(']').next()?.trim().parse().ok())
        .collect();
    numbers.sort_unstable_by(|a, b| b.cmp(a));
    numbers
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
            ports: Default::default(),
        }
    }

    #[test]
    fn each_app_lets_in_its_own_peers() {
        let routes = [route("shop", 21470, &["192.0.2.10", "2001:db8::30"]), route("staging-shop", 30000, &["192.0.2.10"])];
        let rules = rules(&routes, 22);
        assert_eq!(&rules[..4], ["allow 22/tcp", "allow 53", "allow 80/tcp", "allow 443/tcp"], "never marked: never deleted");
        assert!(rules.contains(&"allow proto tcp from 192.0.2.10 to any port 21470 comment haplak:shop".to_string()));
        assert!(rules.contains(&"allow proto udp from 2001:db8::30 to any port 21470 comment haplak:shop".to_string()));
        assert!(rules.contains(&"allow proto udp from 192.0.2.10 to any port 30000 comment haplak:staging-shop".to_string()));
        assert_eq!(rules.len(), 4 + 2 * 2 + 2);
        assert!(rules.iter().all(|r| !r.contains('\'') && !r.contains('"')), "split on spaces alone");
        // The file holds the same rules.
        let file = ruleset(&routes, 22);
        assert!(file.starts_with("# Written by haplak-mux"));
        assert_eq!(rules_in(&file), rules);
        assert_eq!(super::rules(&[], 2222), ["allow 2222/tcp", "allow 53", "allow 80/tcp", "allow 443/tcp"]);
    }

    #[test]
    fn claimed_ports_are_open_to_anyone() {
        let mut mail = route("mailcluster", 30000, &["192.0.2.10"]);
        mail.ports = [(25, "127.0.0.1:30004"), (993, "127.0.0.1:30005")].map(|(p, a)| (p, a.parse().unwrap())).into();
        let rules = rules(&[mail], 22);
        assert_eq!(&rules[6..], ["allow proto tcp to any port 25 comment haplak:mailcluster", "allow proto tcp to any port 993 comment haplak:mailcluster"]);
    }

    #[test]
    fn haplak_s_rules_are_found_by_their_mark() {
        let status = "Status: active\n\n     To                         Action      From\n     --                         ------      ----\n\
[ 1] 22/tcp                     ALLOW IN    Anywhere\n\
[ 2] 20410/tcp                  ALLOW IN    192.0.2.10                 # haplak:shop\n\
[ 3] 20410/udp                  ALLOW IN    192.0.2.10                 # haplak:shop\n\
[ 4] 30000/tcp                  ALLOW IN    192.0.2.10                 # haplak:staging-shop\n\
[ 5] 8080/tcp                   ALLOW IN    Anywhere                   # someone else's\n\
[10] 20410/tcp (v6)             ALLOW IN    2001:db8::30               # haplak:shop\n";
        assert_eq!(marked(status, None), [10, 4, 3, 2], "last first");
        assert_eq!(marked(status, Some("shop")), [10, 3, 2], "not staging-shop's");
        assert_eq!(marked("Status: inactive\n", None), Vec::<u32>::new());
    }
}
