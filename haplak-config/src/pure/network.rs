//! Client networks, how many connections are open, in all and from each, and whether another
//! may be.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv6Addr};

/// A client's network: an IPv4 address, or an IPv6 /64.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Network(IpAddr);

impl Network {
    pub fn of(ip: IpAddr) -> Network {
        match ip {
            IpAddr::V4(v4) => Network(IpAddr::V4(v4)),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => Network(IpAddr::V4(v4)),
                None => Network(IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !((1u128 << 64) - 1)))),
            },
        }
    }
}

/// "192.0.2.1", or "2001:db8:1:2::/64".
impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            IpAddr::V4(v4) => write!(f, "{v4}"),
            IpAddr::V6(v6) => write!(f, "{v6}/64"),
        }
    }
}

/// The most connections a service holds open at once (haplak's `Context::serve_tcp`, say).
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

/// Which limit another connection would go past.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Full {
    InAll,
    /// Its network has as many as it may.
    Network,
}

/// The connections open now.
#[derive(Debug, Default)]
pub struct Open {
    total: usize,
    by_network: HashMap<Network, usize>,
}

impl Open {
    /// Counts a new connection from `net`, if the limits allow it.
    pub fn enter(&mut self, net: Network, limits: &TcpLimits) -> Result<(), Full> {
        self.may(net, limits)?;
        self.total += 1;
        *self.by_network.entry(net).or_insert(0) += 1;
        Ok(())
    }

    /// Whether the limits would allow a new connection from `net`.
    pub fn may(&self, net: Network, limits: &TcpLimits) -> Result<(), Full> {
        if self.total >= limits.total {
            return Err(Full::InAll);
        }
        if self.by_network.get(&net).is_some_and(|n| *n >= limits.per_network) || limits.per_network == 0 {
            return Err(Full::Network);
        }
        Ok(())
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
        assert_eq!((open.enter(net("192.0.2.1"), &limits), open.enter(net("192.0.2.1"), &limits)), (Ok(()), Ok(())));
        assert_eq!(open.enter(net("192.0.2.1"), &limits), Err(Full::Network), "two from one address");
        assert_eq!(open.enter(net("2001:db8::1"), &limits), Ok(()));
        assert_eq!(open.enter(net("192.0.2.2"), &limits), Err(Full::InAll), "three in all");
        open.leave(net("192.0.2.1"));
        assert_eq!(open.enter(net("2001:db8::2"), &limits), Ok(()), "the same /64, now its second");
        open.leave(net("192.0.2.9"));
        assert_eq!(open.total, 3, "one never counted changes nothing");
    }

    #[test]
    fn networks_show_as_addresses_or_prefixes() {
        assert_eq!(Network::of("192.0.2.1".parse().unwrap()).to_string(), "192.0.2.1");
        assert_eq!(Network::of("2001:db8:1:2:3:4:5:6".parse().unwrap()).to_string(), "2001:db8:1:2::/64");
    }
}
