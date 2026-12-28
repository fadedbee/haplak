//! The routing table: which app node each name, and each claimed port, goes to, built from
//! the host's `route.json` files, and refused as a whole if they conflict.

use haplak_config::pure::route::{Form, RouteConfig};
use std::collections::BTreeMap;

/// The host's routes, checked: no name claimed twice, no zone inside another, no public
/// port claimed twice, no port blocks overlapping, and no direct-form app (which owns the
/// public ports itself).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    routes: Vec<RouteConfig>,
    /// Each name outside a zone, to its route.
    exact: BTreeMap<String, usize>,
    /// Each claimed public port, to its route.
    ports: BTreeMap<u16, usize>,
}

impl Table {
    /// The table for `routes`, or every reason it can't be.
    pub fn build(routes: Vec<RouteConfig>) -> Result<Table, String> {
        let mut problems = Vec::new();
        for r in &routes {
            if let Err(e) = r.check() {
                problems.push(e);
            }
            if r.form == Form::Direct {
                problems.push(format!("{} is a direct-form app, which binds ports 53, 80 and 443 itself: it can't share a host with haplak-mux", r.package));
            }
        }
        for (i, a) in routes.iter().enumerate() {
            for b in &routes[..i] {
                if a.package == b.package {
                    problems.push(format!("{} has two routes", a.package));
                    continue;
                }
                if a.claims(&b.zone) || b.claims(&a.zone) {
                    problems.push(format!("{}'s zone {} and {}'s zone {} overlap", b.package, b.zone, a.package, a.zone));
                }
                for (x, y) in [(a, b), (b, a)] {
                    for n in x.names.iter().filter(|n| y.claims(n)) {
                        problems.push(format!("{} claims {n}, which is {}'s", x.package, y.package));
                    }
                }
                for port in a.ports.keys().filter(|p| b.ports.contains_key(p)) {
                    problems.push(format!("{} claims port {port}, which {} holds: one package per port on a host", a.package, b.package));
                }
                if a.block().start < b.block().end && b.block().start < a.block().end {
                    let show = |r: &RouteConfig| format!("{} ({} to {})", r.package, r.block().start, r.block().end - 1);
                    problems.push(format!("the port blocks of {} and {} overlap", show(b), show(a)));
                }
            }
        }
        if !problems.is_empty() {
            problems.dedup();
            return Err(problems.join("; "));
        }
        let (mut exact, mut ports) = (BTreeMap::new(), BTreeMap::new());
        for (i, r) in routes.iter().enumerate() {
            for n in &r.names {
                exact.insert(n.clone(), i);
            }
            for p in r.ports.keys() {
                ports.insert(*p, i);
            }
        }
        Ok(Table { routes, exact, ports })
    }

    /// The route that claims public port `port`, and where it serves it.
    pub fn port(&self, port: u16) -> Option<(&RouteConfig, std::net::SocketAddr)> {
        let r = &self.routes[*self.ports.get(&port)?];
        Some((r, r.ports[&port]))
    }

    /// Every claimed public port, in order.
    pub fn claimed_ports(&self) -> Vec<u16> {
        self.ports.keys().copied().collect()
    }

    /// The route for `name` (lower case, no final dot): a name outside a zone exactly, else
    /// the zone it is in (the longest, though zones never overlap in a built table).
    pub fn lookup(&self, name: &str) -> Option<&RouteConfig> {
        if let Some(&i) = self.exact.get(name) {
            return Some(&self.routes[i]);
        }
        self.routes.iter().filter(|r| r.claims(name)).max_by_key(|r| r.zone.len())
    }

    pub fn routes(&self) -> &[RouteConfig] {
        &self.routes
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn route(package: &str, zone: &str, names: &[&str], port_base: u16) -> RouteConfig {
        let local = |n: u16| format!("127.0.0.1:{}", port_base + n).parse().unwrap();
        RouteConfig {
            package: package.into(),
            form: Form::Mux,
            zone: zone.into(),
            names: names.iter().map(|n| n.to_string()).collect(),
            port_base,
            http: local(1),
            https: Some(local(2)),
            dns: Some(local(3)),
            peers: vec!["192.0.2.10".parse().unwrap()],
            ports: BTreeMap::new(),
        }
    }

    /// A route that also claims `ports`, served from the fifth of its block on.
    pub fn claiming(package: &str, zone: &str, port_base: u16, ports: &[u16]) -> RouteConfig {
        let mut r = route(package, zone, &[], port_base);
        r.ports = ports.iter().enumerate().map(|(i, p)| (*p, format!("127.0.0.1:{}", port_base + 4 + i as u16).parse().unwrap())).collect();
        r
    }

    #[test]
    fn names_go_to_their_apps() {
        let t = Table::build(vec![route("shop", "shop.example.com", &["www.example.org"], 21470), route("blog", "blog.example.org", &[], 30000)]).unwrap();
        let to = |n: &str| t.lookup(n).map(|r| r.package.as_str());
        assert_eq!(to("shop.example.com"), Some("shop"));
        assert_eq!(to("node2.shop.example.com"), Some("shop"));
        assert_eq!(to("www.example.org"), Some("shop"));
        assert_eq!(to("blog.example.org"), Some("blog"));
        assert_eq!(to("example.org"), None);
        assert_eq!(to("other.example.com"), None);
        assert_eq!(to("xblog.example.org"), None);
    }

    #[test]
    fn conflicts_are_refused_as_a_whole() {
        let err = |routes| Table::build(routes).unwrap_err();
        let shop = || route("shop", "shop.example.com", &["www.example.org"], 21470);
        assert!(err(vec![shop(), route("shop", "other.example", &[], 30000)]).contains("two routes"));
        assert!(err(vec![shop(), route("blog", "shop.example.com", &[], 30000)]).contains("overlap"));
        assert!(err(vec![shop(), route("blog", "x.shop.example.com", &[], 30000)]).contains("zone"));
        assert!(err(vec![shop(), route("blog", "example.com", &[], 30000)]).contains("zone"));
        assert!(err(vec![shop(), route("blog", "blog.example.org", &["www.example.org"], 30000)]).contains("blog claims www.example.org, which is shop's"));
        assert!(err(vec![shop(), route("blog", "blog.example.org", &["node0.shop.example.com"], 30000)]).contains("which is shop's"));
        assert!(err(vec![shop(), route("blog", "blog.example.org", &[], 21475)]).contains("port blocks of shop (21470 to 21479) and blog (21475 to 21484) overlap"));
        let mut direct = route("blog", "blog.example.org", &[], 30000);
        direct.form = Form::Direct;
        assert!(err(vec![direct]).contains("direct-form"));
        assert!(Table::build(vec![shop(), route("blog", "blog.example.org", &[], 21480)]).is_ok(), "adjacent blocks are fine");
        assert_eq!(Table::build(vec![]), Ok(Table::default()));
    }

    #[test]
    fn each_claimed_port_has_one_package() {
        let mail = claiming("mailcluster", "mail.example.com", 30000, &[25, 587, 993]);
        let t = Table::build(vec![route("shop", "shop.example.com", &[], 21470), mail.clone()]).unwrap();
        let (r, at) = t.port(587).unwrap();
        assert_eq!((r.package.as_str(), at.port()), ("mailcluster", 30005));
        assert_eq!((t.port(143), t.claimed_ports()), (None, vec![25, 587, 993]));
        let staging = claiming("staging-mailcluster", "staging-mail.example.com", 40000, &[25]);
        let err = Table::build(vec![mail.clone(), staging]).unwrap_err();
        assert!(err.contains("staging-mailcluster claims port 25, which mailcluster holds"), "{err}");
        // Its block is twenty: a neighbour ten on overlaps.
        assert!(Table::build(vec![mail, route("blog", "blog.example.org", &[], 30010)]).unwrap_err().contains("30000 to 30019"));
    }
}
