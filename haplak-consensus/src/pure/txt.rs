//! Short-lived TXT records that every node's DNS serves, shared by peer
//! messages rather than through the log.
//!
//! A node sets its own records (the whole set at once, each with a
//! lifetime) and announces them to every peer in a `Txt` message carrying a
//! generation number; a peer replaces whatever it held from that node with
//! a newer generation, and acknowledges with `TxtAck`.  The announcement is
//! resent (with backoff) to each peer that has not acknowledged it, so the
//! owner can tell when every peer serves its records (see [`Txt::acked`]).
//!
//! Nothing here is durable.  Records expire on their own; a peer that
//! restarts says hello and is sent the owner's records again, and drops
//! whatever it held from a peer that says hello (that peer has restarted,
//! and its new incarnation announces afresh).
//!
//! ACME DNS-01 challenges are the use in mind: Let's Encrypt may ask any of
//! the cluster's name servers, so each node's challenge value must be
//! served by all of them.

use super::msg::Msg;
use super::types::NodeId;
use serde::{Deserialize, Serialize};

/// Most records one node may set at once.
pub const MAX_TXT_RECORDS: usize = 32;
/// Longest record name, in bytes (as text, without a trailing dot).
pub const MAX_TXT_NAME: usize = 253;
/// Longest record value, in bytes: one DNS character-string.
pub const MAX_TXT_VALUE: usize = 255;
/// Longest lifetime of a record.
pub const MAX_TXT_TTL_MS: u64 = 3_600_000;
/// Longest wait between resends to a peer that has not acknowledged.
const MAX_RESEND_MS: u64 = 5_000;

/// A record as set by its owner, and as announced: `ttl_ms` is the time it
/// has left (so that peers' clocks need not agree).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxtRecord {
    /// A domain name, e.g. `_acme-challenge.www.cluster.example.com`.
    pub name: String,
    pub value: String,
    pub ttl_ms: u64,
}

/// A record held by this node, with when it expires (on this node's clock).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LiveTxt {
    /// Lower-cased, without a trailing dot.
    pub name: String,
    pub value: String,
    pub expires: u64,
}

/// `name` as records are kept: lower-cased, without a trailing dot.
pub fn normalise_name(name: &str) -> String {
    name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase()
}

/// Checks a set of records against the limits.
pub fn check(records: &[TxtRecord]) -> Result<(), String> {
    if records.len() > MAX_TXT_RECORDS {
        return Err(format!("at most {MAX_TXT_RECORDS} TXT records, not {}", records.len()));
    }
    for r in records {
        let name = normalise_name(&r.name);
        if name.is_empty() || name.len() > MAX_TXT_NAME || name.split('.').any(|l| l.is_empty() || l.len() > 63) {
            return Err(format!("bad TXT record name {:?}", r.name));
        }
        if r.value.len() > MAX_TXT_VALUE {
            return Err(format!("TXT value for {} longer than {MAX_TXT_VALUE} bytes", r.name));
        }
        if r.ttl_ms == 0 || r.ttl_ms > MAX_TXT_TTL_MS {
            return Err(format!("TXT lifetime for {} must be 1 to {MAX_TXT_TTL_MS} ms, not {}", r.name, r.ttl_ms));
        }
    }
    Ok(())
}

fn live(records: Vec<TxtRecord>, now: u64) -> Vec<LiveTxt> {
    let mut v: Vec<LiveTxt> = records.into_iter().map(|r| LiveTxt { name: normalise_name(&r.name), value: r.value, expires: now + r.ttl_ms }).collect();
    v.sort();
    v
}

#[derive(Clone, Debug, Default)]
struct Peer {
    /// The newest of this node's generations the peer has acknowledged.
    acked: u64,
    resend_at: u64,
    backoff: u64,
    /// The peer's newest announcement: its generation and records.
    held: Option<(u64, Vec<LiveTxt>)>,
}

#[derive(Clone, Debug)]
pub struct Txt {
    me: NodeId,
    /// This node's current generation: its incarnation in the top 32 bits,
    /// so a restarted node's generations are newer than its last life's.
    generation: u64,
    own: Vec<LiveTxt>,
    /// Until when peers may hold records this node announced, so until
    /// when an announcement (even of an empty set) is worth resending.
    worth_until: u64,
    peers: Vec<Peer>,
    /// Changes whenever the records served change (other than by expiry).
    version: u64,
}

impl Txt {
    pub fn new(me: NodeId, n: usize, inc: u32) -> Txt {
        let generation = (inc as u64) << 32;
        Txt { me, generation, own: Vec::new(), worth_until: 0, peers: vec![Peer { acked: generation, ..Peer::default() }; n], version: 0 }
    }

    /// This node's current generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Replaces this node's records, returning the new generation.  Each
    /// peer is sent it at the next [`due`](Self::due).
    pub fn set(&mut self, now: u64, records: Vec<TxtRecord>) -> Result<u64, String> {
        check(&records)?;
        self.generation += 1;
        self.own = live(records, now);
        self.worth_until = self.own.iter().map(|r| r.expires).fold(self.worth_until, u64::max);
        for p in &mut self.peers {
            (p.resend_at, p.backoff) = (now, 0);
        }
        self.version += 1;
        Ok(self.generation)
    }

    /// For every node, by id, whether it has acknowledged generation `generation`
    /// of this node's records (this node always has).
    pub fn acked(&self, generation: u64) -> Vec<bool> {
        self.acked_by().into_iter().map(|g| g >= generation).collect()
    }

    /// For every node, by id, the newest generation of this node's records
    /// it has acknowledged (for this node, the current one).
    pub fn acked_by(&self) -> Vec<u64> {
        self.peers.iter().enumerate().map(|(j, p)| if j == self.me as usize { self.generation } else { p.acked }).collect()
    }

    /// Announcements to (re)send now: to each peer that has not
    /// acknowledged the current generation, at most every `retry_ms`
    /// doubling up to `MAX_RESEND_MS`, while it is worth it.
    pub fn due(&mut self, now: u64, retry_ms: u64) -> Vec<(NodeId, Msg)> {
        if now >= self.worth_until {
            return Vec::new();
        }
        let records: Vec<TxtRecord> =
            self.own.iter().filter(|r| r.expires > now).map(|r| TxtRecord { name: r.name.clone(), value: r.value.clone(), ttl_ms: r.expires - now }).collect();
        let mut out = Vec::new();
        for (j, p) in self.peers.iter_mut().enumerate() {
            if j == self.me as usize || p.acked >= self.generation || now < p.resend_at {
                continue;
            }
            p.backoff = if p.backoff == 0 { retry_ms.max(1) } else { (p.backoff * 2).min(MAX_RESEND_MS) };
            p.resend_at = now + p.backoff;
            out.push((j as NodeId, Msg::Txt { generation: self.generation, records: records.clone() }));
        }
        out
    }

    /// A peer's announcement: held if it is newer than what this node has
    /// from that peer.  The answer is the acknowledgement to send (also for
    /// a repeat, whose first acknowledgement may have been lost), or `None`
    /// if the announcement breaks the limits.
    pub fn on_txt(&mut self, now: u64, from: NodeId, generation: u64, records: Vec<TxtRecord>) -> Option<Msg> {
        if from == self.me || check(&records).is_err() {
            return None;
        }
        let p = self.peers.get_mut(from as usize)?;
        if p.held.as_ref().is_none_or(|(g, _)| generation > *g) {
            p.held = Some((generation, live(records, now)));
            self.version += 1;
        }
        Some(Msg::TxtAck { generation })
    }

    pub fn on_ack(&mut self, from: NodeId, generation: u64) {
        if let Some(p) = self.peers.get_mut(from as usize) {
            p.acked = p.acked.max(generation.min(self.generation));
        }
    }

    /// A peer has (re)started: it holds none of this node's records, so
    /// they are sent again; and its last life's records are dropped.
    pub fn on_hello(&mut self, now: u64, from: NodeId) {
        if from == self.me {
            return;
        }
        let generation = self.generation;
        if let Some(p) = self.peers.get_mut(from as usize) {
            (p.acked, p.resend_at, p.backoff) = (if self.own.is_empty() { generation } else { 0 }, now, 0);
            if p.held.take().is_some() {
                self.version += 1;
            }
        }
    }

    /// Every record this node serves (its own and its peers'), unexpired
    /// at `now`, sorted, without repeats.
    pub fn live(&self, now: u64) -> Vec<LiveTxt> {
        let held = self.peers.iter().filter_map(|p| p.held.as_ref()).flat_map(|(_, r)| r);
        let mut all: Vec<LiveTxt> = self.own.iter().chain(held).filter(|r| r.expires > now).cloned().collect();
        all.sort();
        all.dedup_by(|a, b| a.name == b.name && a.value == b.value);
        all
    }

    /// Changes whenever the records served change, other than by expiry.
    pub fn version(&self) -> u64 {
        self.version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(name: &str, value: &str, ttl_ms: u64) -> TxtRecord {
        TxtRecord { name: name.into(), value: value.into(), ttl_ms }
    }

    /// Delivers every message in `msgs` (from `from`) to `to`, returning the replies.
    fn deliver(to: &mut Txt, now: u64, from: NodeId, msgs: Vec<(NodeId, Msg)>) -> Vec<Msg> {
        let me = to.me;
        msgs.into_iter()
            .filter(|(j, _)| *j == me)
            .filter_map(|(_, m)| match m {
                Msg::Txt { generation, records } => to.on_txt(now, from, generation, records),
                Msg::TxtAck { generation } => {
                    to.on_ack(from, generation);
                    None
                }
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn records_reach_every_peer_and_are_acknowledged() {
        let (mut a, mut b, mut c) = (Txt::new(0, 3, 1), Txt::new(1, 3, 1), Txt::new(2, 3, 1));
        assert!(a.due(0, 10).is_empty(), "nothing to say before anything is set");
        let generation = a.set(0, vec![rec("_acme-challenge.WWW.example.com.", "v0", 60_000)]).unwrap();
        assert_eq!(a.acked(generation), vec![true, false, false]);
        let sent = a.due(0, 10);
        assert_eq!(sent.len(), 2);
        let ack_b = deliver(&mut b, 5, 0, sent.clone());
        deliver(&mut c, 5, 0, sent);
        assert_eq!(b.live(5), vec![LiveTxt { name: "_acme-challenge.www.example.com".into(), value: "v0".into(), expires: 60_005 }]);
        for m in ack_b {
            let Msg::TxtAck { generation } = m else { panic!() };
            a.on_ack(1, generation);
        }
        assert_eq!(a.acked(generation), vec![true, true, false], "c's acknowledgement was lost");
        assert!(a.due(5, 10).is_empty(), "not yet time to resend");
        let again = a.due(10, 10);
        assert_eq!(again.iter().map(|(j, _)| *j).collect::<Vec<_>>(), vec![2], "only to c");
        let Msg::Txt { records, .. } = &again[0].1 else { panic!() };
        assert_eq!(records[0].ttl_ms, 59_990, "the time left");
        for m in deliver(&mut c, 12, 0, again) {
            let Msg::TxtAck { generation } = m else { panic!() };
            a.on_ack(2, generation);
        }
        assert_eq!(a.acked(generation), vec![true; 3]);
        assert!(a.due(1000, 10).is_empty());
        assert_eq!(b.live(60_005), vec![], "expired");
    }

    #[test]
    fn newer_generations_replace_older_and_old_ones_are_ignored() {
        let (mut a, mut b) = (Txt::new(0, 2, 1), Txt::new(1, 2, 1));
        a.set(0, vec![rec("x.example", "one", 1000), rec("x.example", "two", 1000)]).unwrap();
        let first = a.due(0, 10);
        a.set(0, vec![]).unwrap();
        let cleared = a.due(0, 10);
        deliver(&mut b, 1, 0, cleared);
        assert_eq!(b.live(1), vec![]);
        let acks = deliver(&mut b, 2, 0, first);
        assert_eq!(b.live(2), vec![], "an older generation arriving late changes nothing");
        assert_eq!(acks.len(), 1, "but is still acknowledged");
        let v = b.version();
        b.on_hello(3, 0);
        assert_eq!(b.version(), v + 1, "a restarted peer's records are dropped");
    }

    #[test]
    fn a_restarted_peer_is_sent_the_records_again_and_backoff_is_bounded() {
        let mut a = Txt::new(0, 2, 1);
        let generation = a.set(0, vec![rec("x.example", "v", MAX_TXT_TTL_MS)]).unwrap();
        a.on_ack(1, generation);
        assert!(a.due(100, 10).is_empty());
        a.on_hello(200, 1);
        assert_eq!(a.acked(generation), vec![true, false]);
        let times: Vec<u64> = (200..30_000).filter(|&t| !a.due(t, 10).is_empty()).collect();
        assert_eq!(&times[..5], &[200, 210, 230, 270, 350], "doubling");
        assert!(times.windows(2).all(|w| w[1] - w[0] <= MAX_RESEND_MS));
        let mut idle = Txt::new(0, 2, 1);
        idle.on_hello(0, 1);
        assert!(idle.due(0, 10).is_empty(), "nothing set, nothing to resend");
    }

    #[test]
    fn limits_are_enforced_on_both_sides() {
        let mut a = Txt::new(0, 2, 1);
        assert!(a.set(0, vec![rec("x", &"v".repeat(256), 10)]).is_err());
        assert!(a.set(0, vec![rec("x", "v", 0)]).is_err());
        assert!(a.set(0, vec![rec("a..b", "v", 10)]).is_err());
        assert!(a.set(0, vec![rec("x", "v", 10); MAX_TXT_RECORDS + 1]).is_err());
        assert_eq!(a.on_txt(0, 1, 5, vec![rec("x", "v", MAX_TXT_TTL_MS + 1)]), None);
        assert_eq!(a.live(0), vec![]);
        let restarted = Txt::new(0, 2, 2);
        assert!(restarted.generation() > a.generation() + 1000, "a new incarnation's generations are newer");
    }
}
