//! Rate limiting: at most a [`Rate`]'s count of requests in its period,
//! per [`Who`], per limit (a name, such as `"open-account"`).
//!
//! - **Per node, in memory,** like haplak-auth's login lockout: nothing is
//!   agreed by the cluster, which would cost a write per request.  A
//!   cluster of five allows five times the rate, and a restart forgets.
//! - **Against the user, else the network.** The logged-in user when there
//!   is one (so an office behind one address isn't limited as one person,
//!   and one account can't loop from many addresses), else the client's
//!   network: an IPv4 address (IPv4-mapped IPv6 as IPv4), or an IPv6 /64,
//!   which one home or server usually holds whole.  A request with neither
//!   (a server started without connect info) isn't limited.
//! - **Smooth, with a burst:** the generic cell rate algorithm, a token
//!   bucket kept as one time per key.  `Rate::per_minute(60)` allows 60 at
//!   once, then one a second; a refused request costs nothing.
//! - **Bounded.** At most [`MAX_KEYS`] are tracked: when full, those owing
//!   nothing go first, then the one that will owe nothing soonest.
//!
//! Pure: times are milliseconds, passed in.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use std::time::Duration;

/// Most (limit, who) pairs tracked at once.
pub const MAX_KEYS: usize = 100_000;

/// How many requests a period allows: all at once, or spread out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    pub count: u32,
    pub period_ms: u64,
}

impl Rate {
    /// `count` in each `period`.
    pub fn new(count: u32, period: Duration) -> Rate {
        Rate { count: count.max(1), period_ms: (period.as_millis() as u64).max(1) }
    }

    pub fn per_second(count: u32) -> Rate {
        Rate::new(count, Duration::from_secs(1))
    }

    pub fn per_minute(count: u32) -> Rate {
        Rate::new(count, Duration::from_secs(60))
    }

    pub fn per_hour(count: u32) -> Rate {
        Rate::new(count, Duration::from_secs(3600))
    }

    pub fn per_day(count: u32) -> Rate {
        Rate::new(count, Duration::from_secs(86_400))
    }

    /// The ms one request uses up.
    fn interval(&self) -> u64 {
        (self.period_ms / self.count as u64).max(1)
    }
}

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

/// Who a request is counted against.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Who {
    /// A logged-in user, as the app's `who` names them.
    User(String),
    Network(Network),
    /// Neither is known: not limited.
    Unknown,
}

impl Who {
    /// The user if there is one, else the client's network.
    pub fn of(user: Option<String>, client: Option<IpAddr>) -> Who {
        match (user, client) {
            (Some(u), _) => Who::User(u),
            (None, Some(ip)) => Who::Network(Network::of(ip)),
            (None, None) => Who::Unknown,
        }
    }
}

/// Each (limit, period, who)'s theoretical arrival time: when it will owe
/// nothing.
#[derive(Debug, Default)]
pub struct RateLimiter {
    due: HashMap<(String, u64, Who), u64>,
}

impl RateLimiter {
    /// Counts a request against limit `name` for `who` at `now`, if every
    /// one of `rates` allows it (`&[Rate::per_hour(2), Rate::per_day(10)]`:
    /// both, each with a different period); otherwise refuses it, with the
    /// ms until all would, and counts it against none.
    pub fn check(&mut self, name: &str, who: &Who, rates: &[Rate], now: u64) -> Result<(), u64> {
        if *who == Who::Unknown {
            return Ok(());
        }
        let mut wait = 0;
        let mut next = Vec::with_capacity(rates.len());
        for rate in rates {
            let key = (name.to_string(), rate.period_ms, who.clone());
            let burst = rate.period_ms.saturating_sub(rate.interval());
            let due = self.due.get(&key).copied().unwrap_or(now).max(now);
            if due > now + burst {
                wait = wait.max(due - now - burst);
            }
            next.push((key, due + rate.interval()));
        }
        if wait > 0 {
            return Err(wait);
        }
        for (key, due) in next {
            if !self.due.contains_key(&key) && self.due.len() >= MAX_KEYS {
                self.make_room(now);
            }
            self.due.insert(key, due);
        }
        Ok(())
    }

    /// How many (limit, who) pairs are tracked.
    pub fn len(&self) -> usize {
        self.due.len()
    }

    pub fn is_empty(&self) -> bool {
        self.due.is_empty()
    }

    /// Drops those owing nothing at `now`, then (if none were) the one that
    /// will owe nothing soonest.
    fn make_room(&mut self, now: u64) {
        self.due.retain(|_, due| *due > now);
        if self.due.len() >= MAX_KEYS
            && let Some(soonest) = self.due.iter().min_by_key(|(_, due)| **due).map(|(k, _)| k.clone())
        {
            self.due.remove(&soonest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ann() -> Who {
        Who::User("ann".into())
    }

    #[test]
    fn a_burst_then_a_steady_rate() {
        let mut r = RateLimiter::default();
        let rate = Rate::per_minute(3);
        for _ in 0..3 {
            assert_eq!(r.check("open", &ann(), &[rate], 1_000), Ok(()));
        }
        assert_eq!(r.check("open", &ann(), &[rate], 1_000), Err(20_000), "one every 20 s after the burst");
        assert_eq!(r.check("open", &ann(), &[rate], 20_999), Err(1));
        assert_eq!(r.check("open", &ann(), &[rate], 21_000), Ok(()));
        assert!(r.check("open", &ann(), &[rate], 21_000).is_err(), "a refused request costs nothing, but a granted one does");
        // A minute's quiet: the whole burst again.
        for _ in 0..3 {
            assert_eq!(r.check("open", &ann(), &[rate], 200_000), Ok(()));
        }
    }

    #[test]
    fn limits_and_people_are_counted_apart() {
        let mut r = RateLimiter::default();
        let rate = Rate::per_hour(1);
        assert!(r.check("open", &ann(), &[rate], 0).is_ok());
        assert!(r.check("open", &ann(), &[rate], 0).is_err());
        assert!(r.check("close", &ann(), &[rate], 0).is_ok(), "another limit");
        assert!(r.check("open", &Who::User("bob".into()), &[rate], 0).is_ok(), "another user");
        let net = |ip: &str| Who::of(None, Some(ip.parse().unwrap()));
        assert!(r.check("open", &net("2001:db8:1:2::1"), &[rate], 0).is_ok());
        assert!(r.check("open", &net("2001:db8:1:2:ffff::9"), &[rate], 0).is_err(), "the same /64");
        assert!(r.check("open", &net("2001:db8:1:3::1"), &[rate], 0).is_ok());
        assert!(r.check("open", &net("192.0.2.1"), &[rate], 0).is_ok());
        assert!(r.check("open", &net("::ffff:192.0.2.1"), &[rate], 0).is_err(), "IPv4-mapped IPv6 is IPv4");
        assert_eq!(Who::of(Some("ann".into()), Some("192.0.2.1".parse().unwrap())), ann(), "the user, not the network");
        for _ in 0..10 {
            assert!(r.check("open", &Who::Unknown, &[rate], 0).is_ok(), "nothing to count against");
        }
    }

    #[test]
    fn several_rates_must_all_allow_and_a_refusal_costs_none() {
        let mut r = RateLimiter::default();
        let both = [Rate::per_minute(2), Rate::per_hour(3)];
        assert!(r.check("email", &ann(), &both, 0).is_ok());
        assert!(r.check("email", &ann(), &both, 0).is_ok());
        // The minute's burst is spent: refused, and the hour's not charged.
        assert_eq!(r.check("email", &ann(), &both, 0), Err(30_000));
        assert!(r.check("email", &ann(), &both, 30_000).is_ok(), "the hour still had one");
        // The hour's three are spent: its wait, the longer, is given.
        assert_eq!(r.check("email", &ann(), &both, 60_000), Err(1_200_000 - 60_000));
        assert_eq!(r.len(), 2, "one entry per rate");
    }

    #[test]
    fn networks_show_as_addresses_or_prefixes() {
        assert_eq!(Network::of("192.0.2.1".parse().unwrap()).to_string(), "192.0.2.1");
        assert_eq!(Network::of("2001:db8:1:2:3:4:5:6".parse().unwrap()).to_string(), "2001:db8:1:2::/64");
    }

    #[test]
    fn the_table_is_bounded() {
        let mut r = RateLimiter::default();
        let rate = Rate::per_second(1);
        for i in 0..MAX_KEYS {
            r.check("x", &Who::User(i.to_string()), &[rate], 0).unwrap();
        }
        // All still owe something at 500 ms: the soonest goes.
        r.check("x", &Who::User("new".into()), &[rate], 500).unwrap();
        assert_eq!(r.len(), MAX_KEYS);
        // By 2 s, none owe anything: all go.
        r.check("x", &Who::User("newer".into()), &[rate], 2_000).unwrap();
        assert_eq!(r.len(), 1, "only the newest, which owes until 3 s");
    }
}
