//! Moving a page to another node: which sockets may arrive at a name other than their page's,
//! and the ticket that carries the session there.
//!
//! A page whose node has gone opens its next socket at a name never asked for
//! (`t1734459.live.shop.example`, answered by the cluster's DNS as the zone itself), or at a
//! node's own name (`node2.shop.example`) when told where to go. The browser sends cookies by
//! the socket's address, not the page's, so the session cookie doesn't arrive there. The page
//! sends a **ticket** instead: the session's values, signed for sockets only, for
//! [`TICKET_SECS`], in the `Sec-WebSocket-Protocol` header (as the Phoenix client's
//! `authToken` puts a token), out of addresses and logs.
//!
//! A ticket is only used for a socket whose `Host` differs from its page's (its `Origin`),
//! and only from and to the app's own names ([`Rehome::admits`]). A socket to the page's own
//! name uses the cookie, as before.

use crate::pure::token::Signer;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::net::IpAddr;

/// What a ticket is signed for, so that it passes as nothing else (a cookie, a CSRF token).
pub const TICKET_PURPOSE: &str = "socket";
/// How long a ticket opens sockets for.
pub const TICKET_SECS: i64 = 600;
/// How often an open socket is sent a new ticket, so a page open all day keeps a good one.
pub const RENEW_SECS: u64 = 300;
/// The event a new ticket is sent with, on [`crate::pure::leave::TOPIC`]'s topic:
/// `[null, null, "haplak", "ticket", {"ticket": ..}]`.
pub const TICKET_EVENT: &str = "ticket";
/// What precedes the ticket, base64url-encoded, among the socket's protocols.
pub const BEARER_PREFIX: &str = "base64url.bearer.phx.";
/// The protocol a node answers with when offered it; a browser that offered protocols drops a
/// socket whose answer chooses none.
pub const PROTOCOL: &str = "phoenix";

/// Where a page may move, as the page's script and the node's checks need it. Given to
/// [`OpenPages::set_rehome`](crate::OpenPages::set_rehome) (haplak does, from its config);
/// without it, pages move only as they did before, by their own name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rehome {
    /// The parent of the fresh names, `live.shop.example`: a page tries
    /// `t<tenths of a second>.live.shop.example` when its own name fails. None without the
    /// cluster's DNS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<String>,
    /// Every node's address (`127.0.0.1:8081`), tried in turn when there's no DNS to ask: a
    /// cluster on one machine. If all are loopback addresses, a page may also be at `localhost`,
    /// at any of their ports.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    /// The app's own names (the zone, its aliases, the certificate's names): pages at these may
    /// move. A name with a port (`shop.example:8443`) must match it exactly; one without matches
    /// any port.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// Each node's own name (`node2.shop.example`), where a page told to leave is sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
}

impl Rehome {
    /// Whether a socket from a page at `origin` (the `Origin` header's host, with any port) may
    /// arrive at `host` (the `Host` header) carrying a ticket: the page must be at one of the
    /// app's names or nodes, and the socket at a node's name, a fresh name, or another of the
    /// app's names. Never "any name ending in the zone", which would let staging's pages in.
    pub fn admits(&self, origin: &str, host: &str) -> bool {
        let page = matches(&self.names, origin) || matches(&self.hosts, origin) || matches(&self.nodes, origin) || self.at_localhost(origin);
        let here = matches(&self.nodes, host) || matches(&self.hosts, host) || matches(&self.names, host) || self.is_fresh(host);
        page && here
    }

    /// Whether `origin` is a node of this machine's, opened as `localhost:8081` where
    /// [`hosts`](Self::hosts) has `127.0.0.1:8081`. Never where any node has an address that other
    /// machines can reach.
    fn at_localhost(&self, origin: &str) -> bool {
        let Some((name, port)) = origin.split_once(':') else { return false };
        name.eq_ignore_ascii_case("localhost")
            && self.hosts.iter().all(|h| is_loopback(host_part(h)))
            && self.hosts.iter().any(|h| h.rsplit_once(':').is_some_and(|(_, p)| p == port))
    }

    /// Whether `host` is a fresh name: one label under [`live`](Self::live).
    pub fn is_fresh(&self, host: &str) -> bool {
        let Some(live) = &self.live else { return false };
        let name = host_part(host).to_ascii_lowercase();
        let suffix = format!(".{}", live.to_ascii_lowercase());
        name.strip_suffix(&suffix).is_some_and(|label| !label.is_empty() && !label.contains('.'))
    }

    /// What the page's script is given (in a `<meta>`), with its first ticket.
    pub fn page_json(&self, ticket: &str) -> Value {
        let mut v = json!({"ticket": ticket});
        if let Some(live) = &self.live {
            v["live"] = json!(live);
        }
        if !self.hosts.is_empty() {
            v["hosts"] = json!(self.hosts);
        }
        v
    }
}

/// Whether `hostport` is in `names`: a name with a port matches exactly, one without matches
/// the host, whatever its port. Letters' case doesn't matter.
fn matches(names: &[String], hostport: &str) -> bool {
    names.iter().any(|n| if has_port(n) { n.eq_ignore_ascii_case(hostport) } else { n.eq_ignore_ascii_case(host_part(hostport)) })
}

/// Whether `host` is an address that only this machine reaches: `127.0.0.1`, `[::1]`. No name
/// is, as names can come to mean something else.
fn is_loopback(host: &str) -> bool {
    host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
}

fn has_port(hostport: &str) -> bool {
    host_part(hostport).len() != hostport.len()
}

/// `hostport` without its port: `shop.example:8443` is `shop.example`, `[::1]:80` is `[::1]`.
pub fn host_part(hostport: &str) -> &str {
    match hostport.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && (!host.contains(':') || host.ends_with(']')) => host,
        _ => hostport,
    }
}

/// The host (with any port) an `Origin` header names: `https://shop.example` is
/// `shop.example`.
pub fn origin_host(origin: &str) -> Option<&str> {
    origin.split_once("://").map(|(_, h)| h.trim_end_matches('/')).filter(|h| !h.is_empty())
}

/// A ticket for `session`, signed at `now`.
pub fn ticket(signer: &Signer, session: &BTreeMap<String, String>, now: i64) -> String {
    signer.sign(TICKET_PURPOSE, &json!(session), now)
}

/// The session a ticket carries, if it is one, unexpired at `now`.
pub fn session_of(signer: &Signer, ticket: &str, now: i64) -> Option<BTreeMap<String, String>> {
    let data = signer.verify(TICKET_PURPOSE, ticket, now, TICKET_SECS).ok()?;
    data.as_object()?.iter().map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()
}

/// The ticket among a `Sec-WebSocket-Protocol` header's protocols, if there is one.
pub fn bearer(protocols: &str) -> Option<String> {
    let encoded = protocols.split(',').map(str::trim).find_map(|p| p.strip_prefix(BEARER_PREFIX))?;
    let bytes = URL_SAFE_NO_PAD.decode(encoded).or_else(|_| STANDARD_NO_PAD.decode(encoded)).ok()?;
    String::from_utf8(bytes).ok()
}

/// Whether a `Sec-WebSocket-Protocol` header offers [`PROTOCOL`].
pub fn offers_protocol(protocols: &str) -> bool {
    protocols.split(',').any(|p| p.trim() == PROTOCOL)
}

/// What a page's token records of the session it was drawn with, so that a socket arriving
/// elsewhere with a ticket for another session (logged in or out since) is refused, rather than
/// showing a logged-in customer an anonymous page.
pub fn fingerprint(session: &BTreeMap<String, String>) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, json!(session).to_string().as_bytes());
    URL_SAFE_NO_PAD.encode(&digest.as_ref()[..12])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop() -> Rehome {
        Rehome {
            live: Some("live.shop.example".into()),
            hosts: Vec::new(),
            names: vec!["shop.example".into(), "www.shop.example".into(), "www.shop.example.org".into()],
            nodes: vec!["node0.shop.example".into(), "node1.shop.example".into()],
        }
    }

    #[test]
    fn sockets_may_arrive_elsewhere_only_from_and_to_the_app_s_names() {
        let r = shop();
        assert!(r.admits("shop.example", "t1734459.live.shop.example"));
        assert!(r.admits("www.shop.example.org", "node1.shop.example"), "a name outside the zone, from tls.names");
        assert!(r.admits("shop.example:8443", "T5.LIVE.shop.example:8443"), "ports and case");
        assert!(r.admits("node0.shop.example", "t1.live.shop.example"), "a page already moved by `go`");
        // Staging's pages, and anyone else's, are not the app's.
        assert!(!r.admits("staging.shop.example", "t1.live.shop.example"));
        assert!(!r.admits("evil.example", "node1.shop.example"));
        // Nor is anywhere else in the zone a place to arrive.
        assert!(!r.admits("shop.example", "staging.shop.example"));
        assert!(!r.admits("shop.example", "a.b.live.shop.example"), "one label only");
        assert!(!r.admits("shop.example", "live.shop.example"));
        // Without DNS, the nodes' addresses, exactly.
        let laptop = Rehome { hosts: vec!["127.0.0.1:8080".into(), "127.0.0.1:8081".into()], ..Rehome::default() };
        assert!(laptop.admits("127.0.0.1:8080", "127.0.0.1:8081"));
        assert!(!laptop.admits("127.0.0.1:8080", "127.0.0.1:9999"));
        assert!(!Rehome::default().admits("shop.example", "t1.live.shop.example"), "off");
    }

    #[test]
    fn on_one_machine_a_page_may_be_at_localhost() {
        let hosts = |h: &[&str]| Rehome { hosts: h.iter().map(|h| h.to_string()).collect(), ..Rehome::default() };
        for r in [hosts(&["127.0.0.1:8080", "127.0.0.1:8081"]), hosts(&["[::1]:8080", "[::1]:8081"])] {
            assert!(r.admits("localhost:8081", &r.hosts[0]));
            assert!(r.admits("LocalHost:8080", &r.hosts[1]));
            // Only at the nodes' ports, and only to the nodes' own addresses.
            assert!(!r.admits("localhost:9999", &r.hosts[0]));
            assert!(!r.admits("localhost", &r.hosts[0]));
            assert!(!r.admits("localhost:8081", "localhost:9999"));
            assert!(!r.admits("localhost:8081", "evil.example:8080"));
            // Nor at a name that only looks like it.
            for name in ["localhost.evil.example:8081", "evil.localhost:8081", "notlocalhost:8081", "localhost:8081:8081"] {
                assert!(!r.admits(name, &r.hosts[0]), "{name}");
            }
        }
        // Nodes on other machines, or only one of them: as before.
        for r in [hosts(&["192.0.2.1:8080", "192.0.2.2:8081"]), hosts(&["127.0.0.1:8080", "192.0.2.2:8081"]), hosts(&["shop.example:8080", "127.0.0.1:8081"])] {
            assert!(!r.admits("localhost:8080", &r.hosts[1]), "{:?}", r.hosts);
            assert!(!r.admits("localhost:8081", &r.hosts[0]), "{:?}", r.hosts);
        }
        assert!(!shop().admits("localhost:8080", "node1.shop.example"), "a deployment, with its DNS");
        assert!(!Rehome::default().admits("localhost:8080", "127.0.0.1:8081"), "off");
    }

    #[test]
    fn hosts_and_origins_are_taken_apart() {
        assert_eq!(host_part("shop.example:8443"), "shop.example");
        assert_eq!(host_part("shop.example"), "shop.example");
        assert_eq!(host_part("[2001:db8::1]:80"), "[2001:db8::1]");
        assert_eq!(host_part("[2001:db8::1]"), "[2001:db8::1]");
        assert_eq!(origin_host("https://shop.example"), Some("shop.example"));
        assert_eq!(origin_host("http://127.0.0.1:8080/"), Some("127.0.0.1:8080"));
        assert_eq!(origin_host("null"), None);
    }

    #[test]
    fn a_ticket_carries_the_session_for_sockets_only_for_ten_minutes() {
        let signer = Signer::new(b"secret");
        let session = BTreeMap::from([("user".to_string(), "ada".to_string()), ("_iat".to_string(), "1000".to_string())]);
        let t = ticket(&signer, &session, 1_000);
        assert_eq!(session_of(&signer, &t, 1_000 + TICKET_SECS), Some(session.clone()));
        assert_eq!(session_of(&signer, &t, 1_001 + TICKET_SECS), None, "expired");
        assert_eq!(session_of(&Signer::new(b"other"), &t, 1_000), None, "another app's");
        // It is no other kind of token, and no other token is a ticket.
        assert!(signer.verify("cookie", &t, 1_000, TICKET_SECS).is_err());
        assert_eq!(session_of(&signer, &signer.sign("cookie", &json!({"user": "ada"}), 1_000), 1_000), None);
        // It arrives among the socket's protocols, base64url-encoded (or plain base64, as the
        // Phoenix client encodes).
        let header = format!("{PROTOCOL}, {BEARER_PREFIX}{}", URL_SAFE_NO_PAD.encode(&t));
        assert_eq!(bearer(&header).as_deref(), Some(t.as_str()));
        assert_eq!(bearer(&format!("{BEARER_PREFIX}{}", STANDARD_NO_PAD.encode("a?b>c"))).as_deref(), Some("a?b>c"));
        assert!(offers_protocol(&header));
        assert_eq!(bearer(PROTOCOL), None);
        assert!(!offers_protocol("chat"));
    }

    #[test]
    fn a_session_s_fingerprint_changes_with_it() {
        let mut s = BTreeMap::from([("user".to_string(), "ada".to_string())]);
        let before = fingerprint(&s);
        assert_eq!(fingerprint(&s.clone()), before);
        s.insert("user".into(), "bob".into());
        assert_ne!(fingerprint(&s), before);
        assert_ne!(fingerprint(&BTreeMap::new()), before);
    }

    #[test]
    fn the_page_is_given_what_its_script_needs() {
        assert_eq!(shop().page_json("tk"), json!({"ticket": "tk", "live": "live.shop.example"}));
        let laptop = Rehome { hosts: vec!["127.0.0.1:8080".into()], ..Rehome::default() };
        assert_eq!(laptop.page_json("tk"), json!({"ticket": "tk", "hosts": ["127.0.0.1:8080"]}));
    }
}
