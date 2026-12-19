//! The names on a node's certificate, and where each one's DNS-01
//! challenge is published.
//!
//! A name inside the cluster's zone is validated at
//! `_acme-challenge.<name>`, which the zone serves.  A name anywhere else
//! (`www.other.org`) is validated at `_acme-challenge.www.other.org.<zone>`;
//! the operator points the name's own challenge record there once, with
//!
//! ```text
//! _acme-challenge.www.other.org.  CNAME  _acme-challenge.www.other.org.<zone>.
//! ```
//!
//! and the ACME server follows it.  A wildcard `*.x` is validated at the
//! same place as `x`.

/// Lower-cased, without a trailing dot.
pub fn normalise(name: &str) -> String {
    name.trim().strip_suffix('.').unwrap_or(name.trim()).to_ascii_lowercase()
}

/// Whether `name` is `zone` or below it.
pub fn in_zone(name: &str, zone: &str) -> bool {
    let (name, zone) = (normalise(name), normalise(zone));
    name == zone || name.ends_with(&format!(".{zone}"))
}

/// Checks a name that may go on a certificate: letters, digits and `-` in
/// labels of 1 to 63 bytes, at least two labels, optionally `*.` in front.
pub fn check(name: &str) -> Result<(), String> {
    let n = normalise(name);
    let base = n.strip_prefix("*.").unwrap_or(&n);
    let labels: Vec<&str> = base.split('.').collect();
    let ok = n.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    if ok { Ok(()) } else { Err(format!("{name:?} is not a name a certificate can carry")) }
}

/// Where the DNS-01 challenge for `name` is published.
pub fn challenge_name(name: &str, zone: &str) -> String {
    let n = normalise(name);
    let base = n.strip_prefix("*.").unwrap_or(&n);
    if in_zone(base, zone) { format!("_acme-challenge.{base}") } else { format!("_acme-challenge.{base}.{}", normalise(zone)) }
}

/// The CNAME the operator must add for a name outside the zone (`None`
/// for a name inside it).
pub fn cname_needed(name: &str, zone: &str) -> Option<String> {
    let n = normalise(name);
    let base = n.strip_prefix("*.").unwrap_or(&n);
    (!in_zone(base, zone)).then(|| format!("_acme-challenge.{base}. CNAME {}.", challenge_name(base, zone)))
}

/// Node `id`'s own name: the zone's node-name template filled in.
pub fn node_name(template: &str, id: u16, zone: &str) -> String {
    format!("{}.{}", template.replace("{id}", &id.to_string()), normalise(zone)).to_ascii_lowercase()
}

/// The config's names, then the app's, without repeats.
pub fn with_extra(base: &[String], extra: &[String]) -> Vec<String> {
    let mut out = base.to_vec();
    for n in extra.iter().map(|n| normalise(n)) {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// Whether two sets of names are the same, ignoring case and order.
pub fn same_names(a: &[String], b: &[String]) -> bool {
    let set = |v: &[String]| v.iter().map(|n| normalise(n)).collect::<std::collections::BTreeSet<_>>();
    set(a) == set(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenges_inside_and_outside_the_zone() {
        let zone = "Cluster.Example.com.";
        assert_eq!(challenge_name("WWW.cluster.example.com", zone), "_acme-challenge.www.cluster.example.com");
        assert_eq!(challenge_name("*.cluster.example.com", zone), "_acme-challenge.cluster.example.com");
        assert_eq!(challenge_name("www.other.org.", zone), "_acme-challenge.www.other.org.cluster.example.com");
        assert_eq!(cname_needed("www.other.org", zone).as_deref(), Some("_acme-challenge.www.other.org. CNAME _acme-challenge.www.other.org.cluster.example.com."));
        assert_eq!(cname_needed("node3.cluster.example.com", zone), None);
        assert!(!in_zone("notcluster.example.com", zone), "a suffix of the text is not enough");
        assert_eq!(node_name("node{id}", 3, zone), "node3.cluster.example.com");
        assert!(same_names(&["A.x".into(), "b.x".into()], &["b.x.".into(), "a.x".into()]));
        assert!(!same_names(&["a.x".into()], &["a.x".into(), "b.x".into()]));
    }

    #[test]
    fn certificate_names() {
        for good in ["www.example.com", "*.example.com", "xn--bcher-kva.example", "a-b.c"] {
            assert!(check(good).is_ok(), "{good}");
        }
        for bad in ["localhost", "*.com.", "a..b", "-a.b", "a_b.c", "*.*.b.c", "a.b/c", ""] {
            assert!(check(bad).is_err(), "{bad}");
        }
    }
}
