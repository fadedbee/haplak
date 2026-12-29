//! Where a node runs, as far as its own config says: whether anyone but its developer could use
//! it. Some protections may be switched off on this machine or on a staging domain, and nowhere
//! else. The place only permits that: it never switches one off.

/// Where a node runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// On this machine, where no other can reach it.
    Local,
    /// On a domain that begins `staging-`.
    Staging,
    /// Anywhere else, so in production for all it knows.
    Elsewhere,
}

/// Where a node runs: from its `base_url`, whether every address it serves on is a loopback one
/// (`private`), and whether a proxy is in front of it. Production nodes behind haplak-mux
/// listen on loopback too, so that alone doesn't make a node local.
pub fn place(base_url: Option<&str>, private: bool, proxy_protocol: bool) -> Place {
    match base_url.map(host) {
        Some(host) if haplak_config::is_staging(host) => Place::Staging,
        Some(host) if !is_this_machine(host) => Place::Elsewhere,
        _ if private && !proxy_protocol => Place::Local,
        _ => Place::Elsewhere,
    }
}

/// The host a URL names: without its scheme, user, port or path, or an IPv6 address's brackets.
fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(v6),
        None => host.split(':').next().unwrap_or(host),
    }
}

fn is_this_machine(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_says_where_it_runs() {
        use Place::*;
        for (base_url, private, proxy_protocol, expected) in [
            // On this machine: no address of its own, or a loopback one.
            (None, true, false, Local),
            (Some("http://127.0.0.1:8080"), true, false, Local),
            (Some("http://localhost:8080/"), true, false, Local),
            (Some("http://[::1]:8080"), true, false, Local),
            // Others can reach it, or a proxy may let them.
            (None, false, false, Elsewhere),
            (Some("http://localhost"), false, false, Elsewhere),
            (None, true, true, Elsewhere),
            (Some("http://localhost"), true, true, Elsewhere),
            // Production behind haplak-mux listens on loopback.
            (Some("https://shop.example"), true, true, Elsewhere),
            (Some("https://shop.example"), true, false, Elsewhere),
            // A staging domain, in either form.
            (Some("https://staging-shop.example"), true, true, Staging),
            (Some("https://staging-shop.example"), false, false, Staging),
            (Some("https://STAGING-shop.example:8443/x"), false, false, Staging),
            // `staging-` anywhere but at the host's start.
            (Some("https://shop.staging-x.example"), true, true, Elsewhere),
            (Some("https://mystaging-shop.example"), true, true, Elsewhere),
            (Some("https://staging.example"), true, true, Elsewhere),
            (Some("https://staging-x@evil.example"), true, true, Elsewhere),
            (Some("https://staging-x:y@evil.example"), true, true, Elsewhere),
            (Some("https://evil.example/staging-x"), true, true, Elsewhere),
            (Some("https://evil.example?@staging-x.example"), true, true, Elsewhere),
            (Some("https://evil.example\\@staging-x.example"), true, true, Elsewhere),
            (Some(""), true, true, Elsewhere),
        ] {
            assert_eq!(place(base_url, private, proxy_protocol), expected, "{base_url:?}, private: {private}, proxy_protocol: {proxy_protocol}");
        }
    }
}
