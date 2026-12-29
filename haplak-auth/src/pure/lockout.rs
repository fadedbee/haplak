//! Failed logins, and who has to wait because of them.
//!
//! - **By network** (an IPv4 address, or an IPv6 /64): after so many failures, it is locked out
//!   for a while. Logging in to an account forgives only the failures against that account, so
//!   nobody can go on guessing by logging in to one of their own in between.
//! - **By account**, whether or not there is one by that name: after so many failures within an
//!   hour from networks that haven't logged in to it before, only one attempt a minute from such
//!   networks is looked at. A network that has logged in to it is *familiar*, and never waits for
//!   this: locking the account would let anyone keep its owner out.
//!
//! Per node and in memory, as haplak-view's rate limits are: it slows guessing down on this node,
//! and costs no consensus.
//!
//! Pure: the caller passes the time in.

use haplak_db::ClusterTime;
use haplak_view::Network;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::time::Duration;

/// Most entries remembered in each table; past this, the oldest are dropped, those holding
/// someone back last.
const MAX_ENTRIES: usize = 100_000;
/// Most networks remembered as familiar for one account.
const MAX_FAMILIAR: usize = 8;
/// Failures against one account count for this long.
const GUESSES_COUNT_FOR: Duration = Duration::from_secs(3600);
/// How often an attempt from an unfamiliar network is looked at, once there are too many.
const ONE_EVERY: Duration = Duration::from_secs(60);

/// What someone tries to log in to: a user, or a name that nobody has (its hash, so that long
/// names take no more memory).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Account {
    User(u64),
    Nobody([u8; 16]),
}

impl Account {
    /// The account that `typed` names: user `id`, if somebody has that name.
    pub fn of(id: Option<u64>, typed: &str) -> Account {
        match id {
            Some(id) => Account::User(id),
            None => {
                let name = typed.trim().to_lowercase();
                let hash = ring::digest::digest(&ring::digest::SHA256, name.as_bytes());
                let mut short = [0; 16];
                short.copy_from_slice(&hash.as_ref()[..16]);
                Account::Nobody(short)
            }
        }
    }
}

/// Why an attempt is refused without being looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The network is locked out.
    Network,
    /// The account is being guessed at, and this network isn't familiar to it.
    Account,
}

#[derive(Debug)]
pub struct Lockout {
    network_failures: u32,
    network_lock: Duration,
    account_failures: usize,
    max_entries: usize,
    by_network: HashMap<Network, Failures>,
    by_account: HashMap<Account, Guesses>,
    familiar: HashMap<Account, Vec<(Network, ClusterTime)>>,
}

/// A network's failures.
#[derive(Debug)]
struct Failures {
    /// How many, against each account.
    against: Vec<(Account, u32)>,
    last: ClusterTime,
    locked_until: Option<ClusterTime>,
}

impl Failures {
    fn locked(&self, now: ClusterTime) -> bool {
        self.locked_until.is_some_and(|until| until > now)
    }
}

/// The failures against an account, from networks that aren't familiar to it.
#[derive(Debug)]
struct Guesses {
    /// When the latest of them were: no more than it takes to slow them down.
    failures: VecDeque<ClusterTime>,
    /// When one was last looked at.
    tried: ClusterTime,
}

impl Guesses {
    fn slowed(&self, enough: usize, now: ClusterTime) -> bool {
        self.failures.len() >= enough && self.failures.front().is_some_and(|&first| first + GUESSES_COUNT_FOR > now)
    }
}

impl Lockout {
    /// Locks a network out for `network_lock` after `network_failures`, and slows guesses at an
    /// account down after `account_failures` in an hour.
    pub fn new(network_failures: u32, network_lock: Duration, account_failures: u32) -> Lockout {
        Lockout {
            network_failures: network_failures.max(1),
            network_lock,
            account_failures: account_failures.max(1) as usize,
            max_entries: MAX_ENTRIES,
            by_network: HashMap::new(),
            by_account: HashMap::new(),
            familiar: HashMap::new(),
        }
    }

    /// Whether `net` is locked out.
    pub fn network_locked(&self, net: Network, now: ClusterTime) -> bool {
        self.by_network.get(&net).is_some_and(|f| f.locked(now))
    }

    /// Whether, and why, an attempt from `net` to log in to `account` would be refused.
    pub fn refuses(&self, net: Network, account: Account, now: ClusterTime) -> Option<Wait> {
        if self.network_locked(net, now) {
            return Some(Wait::Network);
        }
        let guesses = self.by_account.get(&account)?;
        let wait = guesses.slowed(self.account_failures, now) && guesses.tried + ONE_EVERY > now && !self.is_familiar(net, account);
        wait.then_some(Wait::Account)
    }

    /// As [`Lockout::refuses`], for an attempt that is looked at if this allows it: while the
    /// account is being guessed at, that uses up the one allowed for now.
    pub fn admit(&mut self, net: Network, account: Account, now: ClusterTime) -> Result<(), Wait> {
        if let Some(wait) = self.refuses(net, account, now) {
            return Err(wait);
        }
        if !self.is_familiar(net, account)
            && let Some(g) = self.by_account.get_mut(&account)
        {
            g.tried = now;
        }
        Ok(())
    }

    /// An attempt from `net` to log in to `account` failed. Whether `net` is now locked out.
    pub fn failed(&mut self, net: Network, account: Account, now: ClusterTime) -> bool {
        if !self.is_familiar(net, account) {
            make_room(&mut self.by_account, &account, self.max_entries, |g| (g.slowed(self.account_failures, now), g.tried));
            let g = self.by_account.entry(account).or_insert(Guesses { failures: VecDeque::new(), tried: now });
            if g.failures.len() >= self.account_failures {
                g.failures.pop_front();
            }
            g.failures.push_back(now);
            g.tried = now;
        }
        make_room(&mut self.by_network, &net, self.max_entries, |f| (f.locked(now), f.last));
        let f = self.by_network.entry(net).or_insert(Failures { against: Vec::new(), last: now, locked_until: None });
        if f.last + self.network_lock <= now {
            f.against.clear();
        }
        f.last = now;
        match f.against.iter_mut().find(|(a, _)| *a == account) {
            Some((_, n)) => *n += 1,
            None => f.against.push((account, 1)),
        }
        if f.against.iter().map(|(_, n)| n).sum::<u32>() >= self.network_failures {
            f.against.clear();
            f.locked_until = Some(now + self.network_lock);
        }
        f.locked(now)
    }

    /// Someone logged in to `account` from `net`: that network's failures against it are
    /// forgiven, and it is familiar from now on.
    pub fn succeeded(&mut self, net: Network, account: Account, now: ClusterTime) {
        if let Some(f) = self.by_network.get_mut(&net) {
            f.against.retain(|(a, _)| *a != account);
            if f.against.is_empty() && !f.locked(now) {
                self.by_network.remove(&net);
            }
        }
        self.recognise(net, account, now);
    }

    /// Someone on `net` has shown that `account` is theirs: it is familiar from now on.
    pub fn recognise(&mut self, net: Network, account: Account, now: ClusterTime) {
        make_room(&mut self.familiar, &account, self.max_entries, |nets| (false, nets.iter().map(|(_, at)| *at).max().unwrap_or(now)));
        let nets = self.familiar.entry(account).or_default();
        nets.retain(|(n, _)| *n != net);
        if nets.len() >= MAX_FAMILIAR {
            nets.remove(0); // the one used longest ago
        }
        nets.push((net, now));
    }

    fn is_familiar(&self, net: Network, account: Account) -> bool {
        self.familiar.get(&account).is_some_and(|nets| nets.iter().any(|(n, _)| *n == net))
    }
}

/// Drops a tenth of `table`, if it is full and `key` isn't in it: those with the lowest `rank`.
fn make_room<K: Copy + Eq + Hash, V, R: Ord + Copy>(table: &mut HashMap<K, V>, key: &K, max: usize, rank: impl Fn(&V) -> R) {
    if table.len() < max || table.contains_key(key) {
        return;
    }
    let mut ranked: Vec<(R, K)> = table.iter().map(|(k, v)| (rank(v), *k)).collect();
    ranked.sort_unstable_by_key(|(r, _)| *r);
    for (_, k) in ranked.into_iter().take(max.div_ceil(10)) {
        table.remove(&k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    const HOUR: u64 = 3_600_000;
    const MINUTE: u64 = 60_000;
    const ANN: Account = Account::User(1);
    const EVE: Account = Account::User(2);

    fn net(s: &str) -> Network {
        Network::of(s.parse::<IpAddr>().unwrap())
    }

    /// The `n`th of many networks.
    fn nth(n: u32) -> Network {
        Network::of(IpAddr::V4(Ipv4Addr::from_bits(0x0a00_0000 + n)))
    }

    fn at(ms: u64) -> ClusterTime {
        ClusterTime::from_unix_ms(ms)
    }

    fn lockout(network_failures: u32) -> Lockout {
        Lockout::new(network_failures, Duration::from_secs(3600), 20)
    }

    #[test]
    fn a_network_is_locked_out_after_too_many_failures() {
        let mut l = lockout(3);
        let a = net("192.0.2.1");
        assert!(!l.failed(a, ANN, at(0)));
        assert!(!l.failed(a, EVE, at(10)), "whoever they are against");
        assert!(l.failed(a, ANN, at(20)), "the third locks it out");
        assert_eq!(l.refuses(a, Account::User(9), at(500)), Some(Wait::Network));
        assert_eq!(l.refuses(net("192.0.2.2"), ANN, at(500)), None, "another isn't");
        assert_eq!(l.refuses(a, ANN, at(20 + HOUR)), None, "until the time is up");
        // Failures are forgotten an hour after the last.
        let t = 3 * HOUR;
        l.failed(a, ANN, at(t));
        l.failed(a, ANN, at(t + 10));
        assert!(!l.failed(a, ANN, at(t + 10 + HOUR)));
    }

    #[test]
    fn a_success_forgives_only_the_failures_against_that_account() {
        let mut l = lockout(3);
        let a = net("192.0.2.1");
        l.failed(a, ANN, at(0));
        l.failed(a, ANN, at(1));
        l.succeeded(a, ANN, at(2));
        assert!(!l.failed(a, ANN, at(3)) && !l.failed(a, ANN, at(4)), "ann mistyped, then logged in");
        // Eve guesses at ann's, logging in to her own account in between.
        let b = net("192.0.2.2");
        for t in 0..2 {
            assert!(!l.failed(b, ANN, at(10 + t)));
            l.succeeded(b, EVE, at(10 + t));
        }
        assert!(l.failed(b, ANN, at(20)));
        l.succeeded(b, EVE, at(21));
        assert!(l.network_locked(b, at(22)), "nor does a success end a lockout");
    }

    #[test]
    fn many_networks_guessing_at_one_account_are_slowed_down() {
        let mut l = lockout(5);
        let home = net("192.0.2.1");
        l.succeeded(home, ANN, at(0));
        let mut looked_at = 0;
        // A thousand networks, ten a second.
        for n in 0..1000 {
            let now = at(1 + 100 * u64::from(n));
            if l.admit(nth(n), ANN, now).is_ok() {
                looked_at += 1;
                l.failed(nth(n), ANN, now);
            }
        }
        assert_eq!(looked_at, 21, "20, then one a minute, for 100 seconds");
        let now = at(100_000);
        assert_eq!(l.refuses(nth(5000), ANN, now), Some(Wait::Account));
        assert_eq!(l.refuses(home, ANN, now), None, "she can still log in at home");
        assert_eq!(l.refuses(nth(5000), EVE, now), None, "nor is anyone else held back");
        // Somewhere new, she is looked at within a minute, and then it is familiar.
        let new = net("198.51.100.1");
        let later = at(100_000 + MINUTE);
        assert_eq!(l.admit(new, ANN, later), Ok(()));
        assert_eq!(l.admit(nth(5001), ANN, later), Err(Wait::Account), "only one");
        l.succeeded(new, ANN, later);
        assert_eq!(l.refuses(new, ANN, later), None);
        // An hour after the guessing stops, nobody waits.
        assert_eq!(l.refuses(nth(5000), ANN, at(100_000 + HOUR)), None);
    }

    #[test]
    fn failures_from_a_familiar_network_slow_nobody_down() {
        let mut l = lockout(1000);
        let home = net("192.0.2.1");
        l.succeeded(home, ANN, at(0));
        for t in 1..100 {
            l.failed(home, ANN, at(t));
        }
        assert_eq!(l.refuses(nth(1), ANN, at(100)), None);
    }

    #[test]
    fn a_name_nobody_has_is_treated_as_an_account() {
        let nobody = Account::of(None, " Nobody ");
        assert_eq!(nobody, Account::of(None, "nobody"));
        assert_ne!(nobody, Account::of(None, "someone"));
        assert_eq!(Account::of(Some(7), "ann"), Account::User(7));
        for account in [nobody, ANN] {
            let mut l = lockout(5);
            for n in 0..20 {
                assert_eq!(l.admit(nth(n), account, at(0)), Ok(()));
                l.failed(nth(n), account, at(0));
            }
            assert_eq!(l.admit(nth(20), account, at(1)), Err(Wait::Account));
        }
    }

    #[test]
    fn an_ipv6_network_is_its_slash_64() {
        let mut l = lockout(2);
        l.failed(net("2001:db8::1"), ANN, at(0));
        assert!(l.failed(net("2001:db8::ffff"), ANN, at(1)), "the same /64");
        assert!(!l.network_locked(net("2001:db8:0:1::1"), at(2)), "another /64");
    }

    #[test]
    fn the_tables_stay_within_their_limit() {
        let mut l = Lockout { max_entries: 50, ..lockout(1) };
        for n in 0..20 {
            l.failed(nth(n), ANN, at(0)); // each locked out, and ann guessed at
        }
        for n in 0..500 {
            let account = Account::User(100 + u64::from(n));
            l.failed(nth(1000 + n), account, at(1 + u64::from(n)));
            l.recognise(nth(1000 + n), account, at(1 + u64::from(n)));
            assert!(l.by_network.len() <= 50 && l.by_account.len() <= 50 && l.familiar.len() <= 50);
        }
        assert_eq!(l.refuses(nth(5000), ANN, at(502)), Some(Wait::Account), "what holds someone back goes last");
        for n in 0..100 {
            l.recognise(nth(n), ANN, at(1000 + u64::from(n)));
        }
        assert_eq!(l.familiar[&ANN].len(), MAX_FAMILIAR);
        assert!(l.is_familiar(nth(99), ANN) && !l.is_familiar(nth(0), ANN));
    }
}
