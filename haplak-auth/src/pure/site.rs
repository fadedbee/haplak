//! Which addresses a link may be made from.

use std::net::IpAddr;

/// The address of the site, for links to it: `configured`, else `host` (what a request says it
/// was sent to) if that is this machine. Any other host is only what somebody claims, and a link
/// made from it, in someone else's email, would lead to them.
pub fn base_url(configured: Option<&str>, host: Option<&str>) -> Option<String> {
    match configured {
        Some(url) => Some(url.trim_end_matches('/').to_string()),
        None => host.filter(|h| is_this_machine(h)).map(|h| format!("http://{h}")),
    }
}

/// Whether a `Host` header (`localhost:8080`, `127.0.0.1`, `[::1]:8080`) can only be this machine.
fn is_this_machine(host: &str) -> bool {
    let (name, port) = match host.strip_prefix('[') {
        Some(rest) => match rest.split_once(']') {
            Some((v6, port)) if v6.contains(':') => (v6, port),
            _ => return false,
        },
        None => host.split_at(host.find(':').unwrap_or(host.len())),
    };
    let port_ok = port.is_empty() || port.strip_prefix(':').is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    port_ok && (name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_believed_only_if_it_is_this_machine() {
        for good in ["localhost", "LOCALHOST:8080", "127.0.0.1:8080", "127.1.2.3", "[::1]", "[::1]:8080", "[::ffff:127.0.0.1]:80"] {
            assert_eq!(base_url(None, Some(good)), Some(format!("http://{good}")));
        }
        for bad in [
            "",
            "evil.example",
            "192.168.0.7:8080",
            "0.0.0.0",
            "localhost.evil.example",
            "127.0.0.1.evil.example",
            "localhost:80@evil.example",
            "localhost:",
            "localhost/x",
            "localhost:80/x",
            "::1",
            "[::1",
            "[::1]evil.example",
            "[127.0.0.1]",
            "[2001:db8::1]",
        ] {
            assert_eq!(base_url(None, Some(bad)), None, "{bad}");
        }
        assert_eq!(base_url(None, None), None);
    }

    #[test]
    fn a_configured_address_is_all_that_counts() {
        for host in [None, Some("evil.example"), Some("localhost:8080")] {
            assert_eq!(base_url(Some("https://shop.example/"), host).as_deref(), Some("https://shop.example"));
        }
    }
}
