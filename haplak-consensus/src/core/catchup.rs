//! Catch-up: noticing that peers have longer logs, pacing fetches, and
//! noticing when every peer has compacted past this node's log (so only a
//! snapshot can bring it up to date).

use super::msg::Msg;
use super::types::{NodeId, Slot};
use std::collections::BTreeMap;

#[derive(Debug)]
pub struct CatchUp {
    /// Longest log length any peer has reported (or implied by proposing).
    peer_len: Slot,
    /// No fetch is sent before this time.
    retry_at: u64,
    /// The base each peer last said its log starts at (see `Msg::Compacted`).
    bases: BTreeMap<NodeId, Slot>,
    /// The longest log each peer has reported.
    lens: BTreeMap<NodeId, Slot>,
    /// The log length this node last said it needs a snapshot at.
    wanted: Option<Slot>,
}

impl CatchUp {
    pub fn new(now: u64) -> Self {
        CatchUp { peer_len: 0, retry_at: now, bases: BTreeMap::new(), lens: BTreeMap::new(), wanted: None }
    }

    /// Peer `from` says its log starts at `base`.
    pub fn compacted(&mut self, from: NodeId, base: Slot) {
        let b = self.bases.entry(from).or_insert(base);
        *b = (*b).max(base);
    }

    /// Whether peer `from` is known to have compacted past a log of `len`
    /// (so fetching from it is pointless).
    pub fn past(&self, from: NodeId, len: Slot) -> bool {
        self.bases.get(&from).is_some_and(|b| *b > len)
    }

    /// Whether to say (again) that a log of `len` needs a snapshot: once per length.
    pub fn want_snapshot(&mut self, len: Slot) -> bool {
        let new = self.wanted != Some(len);
        self.wanted = Some(len);
        new
    }

    pub fn peer_len(&self) -> Slot {
        self.peer_len
    }

    /// A peer has a log at least this long.
    pub fn saw_len(&mut self, len: Slot) {
        self.peer_len = self.peer_len.max(len);
    }

    /// Peer `from` says its log is `len` long.
    pub fn peer_reported(&mut self, from: NodeId, len: Slot) {
        self.saw_len(len);
        let l = self.lens.entry(from).or_insert(len);
        *l = (*l).max(len);
    }

    /// The longest log peer `from` has reported (0: none).
    pub fn len_of(&self, from: NodeId) -> Slot {
        self.lens.get(&from).copied().unwrap_or(0)
    }

    pub fn may_request(&self, now: u64) -> bool {
        now >= self.retry_at
    }

    /// Builds a fetch for everything after `my_len`, and backs off.
    pub fn request(&mut self, now: u64, retry_ms: u64, my_len: Slot, batch: u64) -> Msg {
        self.retry_at = now + 2 * retry_ms;
        Msg::Fetch { start: my_len, max: batch }
    }

    /// A reply arrived, so the next fetch may go at once.
    pub fn reply_received(&mut self, now: u64) {
        self.retry_at = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paces_fetches() {
        let mut c = CatchUp::new(10);
        c.saw_len(5);
        c.saw_len(3);
        assert_eq!(c.peer_len(), 5);
        assert!(c.may_request(10));
        assert_eq!(c.request(10, 50, 2, 64), Msg::Fetch { start: 2, max: 64 });
        assert!(!c.may_request(109));
        assert!(c.may_request(110));
        c.reply_received(20);
        assert!(c.may_request(20));
        // Bases only go up; a peer is past a log shorter than its base.
        c.compacted(1, 40);
        c.compacted(1, 30);
        assert!(c.past(1, 39) && !c.past(1, 40) && !c.past(2, 0));
        assert!(c.want_snapshot(10) && !c.want_snapshot(10) && c.want_snapshot(12));
    }
}
