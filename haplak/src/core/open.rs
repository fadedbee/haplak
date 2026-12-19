//! How many connections are open, in all and from each client network, and whether another
//! may be.

use haplak_view::Network;
use std::collections::HashMap;

/// The most connections a TCP service holds open at once ([`crate::Context::serve_tcp`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcpLimits {
    /// In all.
    pub total: usize,
    /// From one client network (an IPv4 address, or an IPv6 /64).
    pub per_network: usize,
}

impl Default for TcpLimits {
    fn default() -> TcpLimits {
        TcpLimits { total: 1000, per_network: 50 }
    }
}

/// The connections open now.
#[derive(Debug, Default)]
pub struct Open {
    total: usize,
    by_network: HashMap<Network, usize>,
}

impl Open {
    /// Counts a new connection from `net`, if the limits allow it.
    pub fn enter(&mut self, net: Network, limits: &TcpLimits) -> bool {
        let here = self.by_network.get(&net).copied().unwrap_or(0);
        if self.total >= limits.total || here >= limits.per_network {
            return false;
        }
        self.total += 1;
        self.by_network.insert(net, here + 1);
        true
    }

    /// A connection [`enter`](Open::enter) counted has closed.
    pub fn leave(&mut self, net: Network) {
        if let Some(n) = self.by_network.get_mut(&net) {
            self.total -= 1;
            *n -= 1;
            if *n == 0 {
                self.by_network.remove(&net);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_hold_in_all_and_for_each_network() {
        let net = |s: &str| Network::of(s.parse().unwrap());
        let limits = TcpLimits { total: 3, per_network: 2 };
        let mut open = Open::default();
        assert!(open.enter(net("192.0.2.1"), &limits) && open.enter(net("192.0.2.1"), &limits));
        assert!(!open.enter(net("192.0.2.1"), &limits), "two from one address");
        assert!(open.enter(net("2001:db8::1"), &limits));
        assert!(!open.enter(net("192.0.2.2"), &limits), "three in all");
        open.leave(net("192.0.2.1"));
        assert!(open.enter(net("2001:db8::2"), &limits), "the same /64, now its second");
        open.leave(net("192.0.2.9"));
        assert_eq!(open.total, 3, "one never counted changes nothing");
    }
}
