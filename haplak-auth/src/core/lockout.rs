//! Failed logins, by client network (an IPv4 address, or an IPv6 /64), and lockouts: after
//! `max_failures` failures in a row from one network, it is locked out for `lock_ms`. Per
//! node and in memory, as haplak-view's rate limits are: it slows down password guessing
//! against this node, and costs no consensus.
//!
//! Pure: the caller passes the time in.

use haplak_view::Network;
use std::collections::HashMap;

/// Most networks remembered; past this, the oldest entries not locked out are dropped.
const MAX_ENTRIES: usize = 100_000;

#[derive(Debug)]
pub struct Lockout {
    max_failures: u32,
    lock_ms: u64,
    /// Failures in a row, when the last was, and until when the network is locked out.
    by_network: HashMap<Network, Entry>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Entry {
    failures: u32,
    last_ms: u64,
    locked_until_ms: u64,
}

impl Lockout {
    pub fn new(max_failures: u32, lock_ms: u64) -> Lockout {
        Lockout { max_failures: max_failures.max(1), lock_ms, by_network: HashMap::new() }
    }

    /// Until when (ms) `net` is locked out, if it is at `now_ms`.
    pub fn locked(&self, net: Network, now_ms: u64) -> Option<u64> {
        self.by_network.get(&net).map(|e| e.locked_until_ms).filter(|&u| u > now_ms)
    }

    /// A failed login from `net`. Returns until when it is now locked out, if it is.
    pub fn failed(&mut self, net: Network, now_ms: u64) -> Option<u64> {
        if self.by_network.len() >= MAX_ENTRIES && !self.by_network.contains_key(&net) {
            self.forget_oldest(now_ms);
        }
        let e = self.by_network.entry(net).or_default();
        e.failures += 1;
        e.last_ms = now_ms;
        if e.failures >= self.max_failures {
            e.failures = 0;
            e.locked_until_ms = now_ms + self.lock_ms;
        }
        (e.locked_until_ms > now_ms).then_some(e.locked_until_ms)
    }

    /// A successful login from `net`: its failures are forgiven.
    pub fn succeeded(&mut self, net: Network) {
        self.by_network.remove(&net);
    }

    fn forget_oldest(&mut self, now_ms: u64) {
        let mut free: Vec<(u64, Network)> = self.by_network.iter().filter(|(_, e)| e.locked_until_ms <= now_ms).map(|(n, e)| (e.last_ms, *n)).collect();
        free.sort_unstable_by_key(|(last, _)| *last);
        for (_, n) in free.into_iter().take(MAX_ENTRIES / 10) {
            self.by_network.remove(&n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn net(s: &str) -> Network {
        Network::of(s.parse::<IpAddr>().unwrap())
    }

    #[test]
    fn locks_out_after_too_many_failures_then_forgives() {
        let mut l = Lockout::new(3, 1_000);
        let a = net("192.0.2.1");
        assert_eq!(l.failed(a, 0), None);
        assert_eq!(l.failed(a, 10), None);
        assert_eq!(l.failed(a, 20), Some(1_020), "the third failure locks it out");
        assert_eq!(l.locked(a, 500), Some(1_020));
        assert_eq!(l.locked(net("192.0.2.2"), 500), None, "another address is not");
        assert_eq!(l.locked(a, 1_020), None, "until the time is up");
        l.failed(a, 2_000);
        l.succeeded(a);
        assert_eq!(l.failed(a, 2_010), None, "a success forgives earlier failures");
    }

    #[test]
    fn an_ipv6_network_is_its_slash_64() {
        let mut l = Lockout::new(2, 1_000);
        l.failed(net("2001:db8::1"), 0);
        assert!(l.failed(net("2001:db8::ffff"), 1).is_some(), "the same /64");
        assert_eq!(l.locked(net("2001:db8:0:1::1"), 2), None, "another /64");
    }
}
