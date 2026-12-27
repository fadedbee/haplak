//! What a node counts about its live pages' sockets, for `/metrics` (haplak renders it): the
//! round trips its WebSocket pings measure to visitors' browsers, and the sockets that came back
//! after their page lost one, by why and by the name they came back at.
//!
//! A browser answers a ping by itself, so the page needs no script for the round trips. Why a
//! socket came back is the page's to say: its script adds [`MOVED_PARAM`] (and [`TRIES_PARAM`],
//! how many attempts it took) to the address of each socket it opens after a loss, so only pages
//! that may move (see [`crate::core::rehome`]) are counted.

use crate::core::rehome::{Rehome, host_part};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The upper bounds of the round trips' buckets, in seconds: Prometheus's own defaults, which
/// run from a visitor in the same city (5 ms) to one on a satellite link or a bad mobile signal.
pub const RTT_BUCKETS: [f64; 11] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0];

/// The socket address's query parameter saying why the page is connecting again.
pub const MOVED_PARAM: &str = "haplak_moved";

/// The socket address's query parameter saying how many attempts this is, since the loss.
pub const TRIES_PARAM: &str = "haplak_tries";

/// The most attempts one socket is counted as taking (a page's word isn't trusted further).
pub const MAX_TRIES: u64 = 100;

/// Why a page's socket came back.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// Its last socket closed, or went silent, without its node saying why.
    Lost,
    /// Its node said it was stopping.
    Stopping,
    /// Its node said it couldn't serve.
    CannotServe,
}

impl Why {
    pub const ALL: [Why; 3] = [Why::Lost, Why::Stopping, Why::CannotServe];

    /// As the page says it, and as `/metrics` labels it.
    pub fn as_str(self) -> &'static str {
        match self {
            Why::Lost => "lost",
            Why::Stopping => "stopping",
            Why::CannotServe => "cannot-serve",
        }
    }

    pub fn parse(s: &str) -> Option<Why> {
        Why::ALL.into_iter().find(|w| w.as_str() == s)
    }
}

/// The name a socket came back at: how its move ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum By {
    /// The page's own name, as the browser's copy of DNS answered it: perhaps this node all
    /// along (restarted), perhaps another.
    Own,
    /// A node's own name, as a stopping node's `go` gave it.
    Node,
    /// A fresh name, `t<tenths>.live.<zone>`, which the cluster's DNS answered.
    Fresh,
    /// A node's address, on a cluster on one machine.
    Host,
    /// Another of the app's names (an alias, or a certificate's name).
    Name,
}

impl By {
    pub const ALL: [By; 5] = [By::Own, By::Node, By::Fresh, By::Host, By::Name];

    /// As `/metrics` labels it.
    pub fn as_str(self) -> &'static str {
        match self {
            By::Own => "own",
            By::Node => "node",
            By::Fresh => "fresh",
            By::Host => "host",
            By::Name => "name",
        }
    }

    /// The name a socket at `host` came back at: its page's own (`moved` false), or which of
    /// `rehome`'s.
    pub fn of(rehome: Option<&Rehome>, moved: bool, host: &str) -> By {
        let Some(r) = rehome.filter(|_| moved) else { return By::Own };
        let name = host_part(host);
        let is = |list: &[String]| list.iter().any(|n| n.eq_ignore_ascii_case(host) || n.eq_ignore_ascii_case(name));
        if r.is_fresh(host) {
            By::Fresh
        } else if is(&r.hosts) {
            By::Host
        } else if is(&r.nodes) {
            By::Node
        } else {
            By::Name
        }
    }
}

/// Why a socket's page says it came back, and in how many attempts, from its address's query
/// parameters; None for a page's first socket, or one that says nothing this node knows.
pub fn came_back(moved: Option<&str>, tries: Option<&str>) -> Option<(Why, u64)> {
    let why = Why::parse(moved?)?;
    let tries = tries.and_then(|t| t.parse::<u64>().ok()).unwrap_or(1).clamp(1, MAX_TRIES);
    Some((why, tries))
}

/// The counts, kept as sockets open and pongs arrive. Shared by every socket on a node.
#[derive(Default, Debug)]
pub struct Figures {
    /// Round trips in each bucket (not cumulative), the last for those beyond every bound.
    rtt: [AtomicU64; RTT_BUCKETS.len() + 1],
    rtt_sum_us: AtomicU64,
    /// Sockets that came back, and their attempts, by [`Why`] then [`By`].
    sockets: [[AtomicU64; By::ALL.len()]; Why::ALL.len()],
    tries: [[AtomicU64; By::ALL.len()]; Why::ALL.len()],
}

impl Figures {
    /// Counts a round trip.
    pub fn round_trip(&self, took: Duration) {
        let secs = took.as_secs_f64();
        let i = RTT_BUCKETS.iter().position(|&b| secs <= b).unwrap_or(RTT_BUCKETS.len());
        self.rtt[i].fetch_add(1, Ordering::Relaxed);
        self.rtt_sum_us.fetch_add(u64::try_from(took.as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// Counts a socket that came back, why, at which name, and in how many attempts.
    pub fn came_back(&self, why: Why, by: By, tries: u64) {
        let (w, b) = (why as usize, by as usize);
        self.sockets[w][b].fetch_add(1, Ordering::Relaxed);
        self.tries[w][b].fetch_add(tries, Ordering::Relaxed);
    }

    /// What's been counted so far.
    pub fn snapshot(&self) -> Snapshot {
        let mut total = 0;
        let mut rtt_buckets: Vec<(f64, u64)> = RTT_BUCKETS
            .iter()
            .enumerate()
            .map(|(i, &le)| {
                total += self.rtt[i].load(Ordering::Relaxed);
                (le, total)
            })
            .collect();
        total += self.rtt[RTT_BUCKETS.len()].load(Ordering::Relaxed);
        rtt_buckets.push((f64::INFINITY, total));
        let mut moves = Vec::new();
        for why in Why::ALL {
            for by in By::ALL {
                let (w, b) = (why as usize, by as usize);
                moves.push(Move { why, by, sockets: self.sockets[w][b].load(Ordering::Relaxed), tries: self.tries[w][b].load(Ordering::Relaxed) });
            }
        }
        Snapshot { rtt_buckets, rtt_count: total, rtt_sum_seconds: self.rtt_sum_us.load(Ordering::Relaxed) as f64 / 1e6, moves }
    }
}

/// The figures at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    /// Each bucket's upper bound in seconds (the last infinite), and the round trips no longer,
    /// as Prometheus's histograms count them.
    pub rtt_buckets: Vec<(f64, u64)>,
    pub rtt_count: u64,
    pub rtt_sum_seconds: f64,
    /// Every pair of why and by, counted or not.
    pub moves: Vec<Move>,
}

/// The sockets that came back for one reason, at one kind of name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Move {
    pub why: Why,
    pub by: By,
    pub sockets: u64,
    /// Their attempts, all told: divided by `sockets`, how many each took.
    pub tries: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rehome() -> Rehome {
        Rehome {
            live: Some("live.shop.example".into()),
            hosts: vec!["127.0.0.1:8081".into()],
            names: vec!["shop.example".into(), "www.shop.example".into()],
            nodes: vec!["node1.shop.example".into()],
        }
    }

    #[test]
    fn a_socket_is_labelled_by_the_name_it_came_back_at() {
        let r = rehome();
        assert_eq!(By::of(Some(&r), false, "shop.example"), By::Own);
        assert_eq!(By::of(Some(&r), true, "t123.live.shop.example:443"), By::Fresh);
        assert_eq!(By::of(Some(&r), true, "node1.shop.example"), By::Node);
        assert_eq!(By::of(Some(&r), true, "127.0.0.1:8081"), By::Host);
        assert_eq!(By::of(Some(&r), true, "www.shop.example"), By::Name);
        assert_eq!(By::of(None, true, "node1.shop.example"), By::Own);
    }

    #[test]
    fn only_known_reasons_are_counted_and_tries_are_bounded() {
        assert_eq!(came_back(Some("lost"), Some("3")), Some((Why::Lost, 3)));
        assert_eq!(came_back(Some("cannot-serve"), None), Some((Why::CannotServe, 1)));
        assert_eq!(came_back(Some("stopping"), Some("0")), Some((Why::Stopping, 1)));
        assert_eq!(came_back(Some("stopping"), Some("99999")), Some((Why::Stopping, MAX_TRIES)));
        assert_eq!(came_back(Some("bored"), Some("1")), None);
        assert_eq!(came_back(None, Some("1")), None);
    }

    #[test]
    fn round_trips_fill_cumulative_buckets() {
        let f = Figures::default();
        f.round_trip(Duration::from_millis(3));
        f.round_trip(Duration::from_millis(5));
        f.round_trip(Duration::from_millis(40));
        f.round_trip(Duration::from_secs(30));
        let s = f.snapshot();
        assert_eq!(s.rtt_count, 4);
        assert_eq!(s.rtt_buckets[0], (0.005, 2));
        assert_eq!(s.rtt_buckets[3], (0.05, 3));
        assert_eq!(s.rtt_buckets[10], (10.0, 3));
        assert_eq!(s.rtt_buckets[11], (f64::INFINITY, 4));
        assert!((s.rtt_sum_seconds - 30.048).abs() < 1e-9);
    }

    #[test]
    fn moves_are_counted_with_their_tries() {
        let f = Figures::default();
        f.came_back(Why::Lost, By::Fresh, 2);
        f.came_back(Why::Lost, By::Fresh, 1);
        let s = f.snapshot();
        assert_eq!(s.moves.len(), 15);
        let m = s.moves.iter().find(|m| m.why == Why::Lost && m.by == By::Fresh).unwrap();
        assert_eq!((m.sockets, m.tries), (2, 3));
        assert_eq!(s.moves.iter().map(|m| m.sockets).sum::<u64>(), 2);
    }
}
