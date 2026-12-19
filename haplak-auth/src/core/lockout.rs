//! Failed logins, by client network (an IPv4 address, or an IPv6 /64), and lockouts: after
//! `max_failures` failures in a row from one network, it is locked out for `lock`. Per
//! node and in memory, as haplak-view's rate limits are: it slows down password guessing
//! against this node, and costs no consensus.
//!
//! Pure: the caller passes the time in.

use haplak_db::ClusterTime;
use haplak_view::Network;
use std::collections::HashMap;
use std::time::Duration;

/// Most networks remembered; past this, the oldest entries not locked out are dropped.
const MAX_ENTRIES: usize = 100_000;

#[derive(Debug)]
pub struct Lockout {
    max_failures: u32,
    lock: Duration,
    /// Failures in a row, when the last was, and until when the network is locked out.
    by_network: HashMap<Network, Entry>,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    failures: u32,
    last: ClusterTime,
    locked_until: Option<ClusterTime>,
}

impl Entry {
    fn locked(&self, now: ClusterTime) -> Option<ClusterTime> {
        self.locked_until.filter(|&u| u > now)
    }
}

impl Lockout {
    pub fn new(max_failures: u32, lock: Duration) -> Lockout {
        Lockout { max_failures: max_failures.max(1), lock, by_network: HashMap::new() }
    }

    /// Until when `net` is locked out, if it is at `now`.
    pub fn locked(&self, net: Network, now: ClusterTime) -> Option<ClusterTime> {
        self.by_network.get(&net).and_then(|e| e.locked(now))
    }

    /// A failed login from `net`. Returns until when it is now locked out, if it is.
    pub fn failed(&mut self, net: Network, now: ClusterTime) -> Option<ClusterTime> {
        if self.by_network.len() >= MAX_ENTRIES && !self.by_network.contains_key(&net) {
            self.forget_oldest(now);
        }
        let e = self.by_network.entry(net).or_insert(Entry { failures: 0, last: now, locked_until: None });
        e.failures += 1;
        e.last = now;
        if e.failures >= self.max_failures {
            e.failures = 0;
            e.locked_until = Some(now + self.lock);
        }
        e.locked(now)
    }

    /// A successful login from `net`: its failures are forgiven.
    pub fn succeeded(&mut self, net: Network) {
        self.by_network.remove(&net);
    }

    fn forget_oldest(&mut self, now: ClusterTime) {
        let mut free: Vec<(ClusterTime, Network)> = self.by_network.iter().filter(|(_, e)| e.locked(now).is_none()).map(|(n, e)| (e.last, *n)).collect();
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

    fn at(ms: u64) -> ClusterTime {
        ClusterTime::from_unix_ms(ms)
    }
    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn locks_out_after_too_many_failures_then_forgives() {
        let mut l = Lockout::new(3, SECOND);
        let a = net("192.0.2.1");
        assert_eq!(l.failed(a, at(0)), None);
        assert_eq!(l.failed(a, at(10)), None);
        assert_eq!(l.failed(a, at(20)), Some(at(1_020)), "the third failure locks it out");
        assert_eq!(l.locked(a, at(500)), Some(at(1_020)));
        assert_eq!(l.locked(net("192.0.2.2"), at(500)), None, "another address is not");
        assert_eq!(l.locked(a, at(1_020)), None, "until the time is up");
        l.failed(a, at(2_000));
        l.succeeded(a);
        assert_eq!(l.failed(a, at(2_010)), None, "a success forgives earlier failures");
    }

    #[test]
    fn an_ipv6_network_is_its_slash_64() {
        let mut l = Lockout::new(2, SECOND);
        l.failed(net("2001:db8::1"), at(0));
        assert!(l.failed(net("2001:db8::ffff"), at(1)).is_some(), "the same /64");
        assert_eq!(l.locked(net("2001:db8:0:1::1"), at(2)), None, "another /64");
    }
}
