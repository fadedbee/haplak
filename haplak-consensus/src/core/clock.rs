//! Cluster time: this node's clock, corrected by the median of how far the
//! cluster's clocks are from it.
//!
//! Every frame carries its sender's clock (`Stamp::clock`, in ms), so the
//! receiver learns, with no extra messages, how far that peer's clock is
//! from its own: the peer's clock, plus half the round trip (the time the
//! frame took), minus its own clock when the frame arrived.  The median of
//! those offsets, its own (0) included, is what this node adds to its clock
//! for *cluster time*: with three nodes, one wrong clock is outvoted.
//!
//! Proposers stamp their proposals with cluster time.  A
//! node whose own clock is more than [`GUARD_MS`] from cluster time is *out
//! of step*: it proposes nothing, so one wrong clock can't move the
//! cluster's time, and it says so in its status.  Nor does it know cluster
//! time until it has heard the clocks of a quorum (itself included): before
//! that, a node two minutes fast would take its own clock for the cluster's.
//! Without a quorum it couldn't have anything decided anyway.
//!
//! This node's clock is its system clock, read again as the node runs: when
//! a time service sets it right, the node follows ([`Clocks::stepped`]).
//!
//! Pure: the caller passes every clock reading in.

use super::types::{quorum, NodeId};

/// How far (in ms) this node's clock may be from cluster time before it
/// stops proposing.
pub const GUARD_MS: i64 = 60_000;

/// Offsets heard longer ago than this (ms, on this node's clock) are
/// forgotten: the peer may have gone, or its clock moved since.
pub const MAX_AGE_MS: u64 = 60_000;

/// One peer's offset, and when it was heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sample {
    /// The peer's clock minus this node's, in ms.
    offset_ms: i64,
    /// This node's clock when it was heard, in ms.
    at_ms: u64,
}

/// How far each peer's clock is from this node's.
#[derive(Clone, Debug)]
pub struct Clocks {
    me: NodeId,
    peers: Vec<Option<Sample>>,
}

impl Clocks {
    pub fn new(me: NodeId, n: usize) -> Clocks {
        Clocks { me, peers: vec![None; n] }
    }

    /// A frame from `from` stamped with its clock `theirs_ms`, which arrived
    /// when this node's clock read `mine_ms`, having taken about `delay_ms`
    /// (half the round trip, when known).  A stamp of 0 (unknown) is ignored.
    pub fn heard(&mut self, from: NodeId, theirs_ms: u64, mine_ms: u64, delay_ms: u64) {
        let i = from as usize;
        if theirs_ms == 0 || from == self.me || i >= self.peers.len() {
            return;
        }
        let offset_ms = theirs_ms as i64 + delay_ms as i64 - mine_ms as i64;
        self.peers[i] = Some(Sample { offset_ms, at_ms: mine_ms });
    }

    /// This node's clock was set forward by `by_ms` (back, if negative): the
    /// peers' clocks are that much less far ahead of it, and what was heard
    /// was heard that much later by it.
    pub fn stepped(&mut self, by_ms: i64) {
        for s in self.peers.iter_mut().flatten() {
            s.offset_ms -= by_ms;
            s.at_ms = s.at_ms.saturating_add_signed(by_ms);
        }
    }

    /// What to add to this node's clock (`mine_ms`) for cluster time: the
    /// median of its own offset (0) and those heard in the last
    /// [`MAX_AGE_MS`] (with an even count, the mean of the middle two).
    /// `None` until it has heard enough peers to make a quorum with itself.
    pub fn offset_ms(&self, mine_ms: u64) -> Option<i64> {
        self.median(|s| mine_ms.saturating_sub(s.at_ms) <= MAX_AGE_MS)
    }

    /// The best guess at [`Clocks::offset_ms`]: that, or, once a quorum's clocks are no
    /// longer fresh, the median of the last heard, however old (a clock set meanwhile is
    /// allowed for, by [`Clocks::stepped`]). `None` until a quorum has ever been heard. For
    /// telling the time, never for proposing.
    pub fn last_offset_ms(&self, mine_ms: u64) -> Option<i64> {
        self.offset_ms(mine_ms).or_else(|| self.median(|_| true))
    }

    /// The median of this node's own offset (0) and the peers' that `counts`; `None` if
    /// they aren't a quorum.
    fn median(&self, counts: impl Fn(&Sample) -> bool) -> Option<i64> {
        let mut offsets: Vec<i64> = self.peers.iter().flatten().filter(|s| counts(s)).map(|s| s.offset_ms).collect();
        offsets.push(0);
        if offsets.len() < quorum(self.peers.len()) {
            return None;
        }
        offsets.sort_unstable();
        let mid = offsets.len() / 2;
        Some(if offsets.len() % 2 == 1 { offsets[mid] } else { (offsets[mid - 1] + offsets[mid]) / 2 })
    }
}

/// Cluster time, when this node's clock reads `mine_ms` and is `offset_ms` from it (`None`:
/// not yet known, so its own clock is the best there is).
pub fn cluster_ms(mine_ms: u64, offset_ms: Option<i64>) -> u64 {
    mine_ms.saturating_add_signed(offset_ms.unwrap_or(0))
}

/// Whether a node whose clock is `offset_ms` from cluster time (`None`:
/// not yet known) may stamp proposals: known, and within [`GUARD_MS`].
pub fn in_step(offset_ms: Option<i64>) -> bool {
    offset_ms.is_some_and(|o| o.abs() <= GUARD_MS)
}

/// Whether a node's clock is known to be out of step (more than [`GUARD_MS`] away).
pub fn out_of_step(offset_ms: Option<i64>) -> bool {
    offset_ms.is_some_and(|o| o.abs() > GUARD_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_764_000_000_000;

    #[test]
    fn a_single_node_is_its_own_quorum() {
        let c = Clocks::new(0, 1);
        assert_eq!(c.offset_ms(T), Some(0));
        assert!(in_step(c.offset_ms(T)));
    }

    #[test]
    fn unknown_until_a_quorum_of_clocks_is_heard() {
        let mut c = Clocks::new(0, 5);
        c.heard(1, T, T, 0);
        assert_eq!(c.offset_ms(T), None, "two clocks of five");
        assert!(!in_step(None) && !out_of_step(None));
        c.heard(2, T, T, 0);
        assert_eq!(c.offset_ms(T), Some(0), "three of five");
    }

    #[test]
    fn one_wrong_clock_is_outvoted() {
        // Node 2's clock is two minutes fast; node 1's agrees with node 0's.
        let mut c = Clocks::new(0, 3);
        c.heard(1, T + 5, T + 10, 5);
        c.heard(2, T + 120_000, T, 0);
        assert_eq!(c.offset_ms(T), Some(0), "the median of 0, 0 and 120 s");
        // As node 2 sees it, the other two are two minutes slow: it is out of step.
        let mut fast = Clocks::new(2, 3);
        fast.heard(0, T, T + 120_000, 0);
        fast.heard(1, T, T + 120_000, 0);
        assert_eq!(fast.offset_ms(T + 120_000), Some(-120_000));
        assert!(out_of_step(fast.offset_ms(T + 120_000)));
    }

    #[test]
    fn half_the_round_trip_is_added() {
        let mut c = Clocks::new(0, 3);
        // Sent at 1000 on the peer's clock, which equals ours; it took 40 ms.
        c.heard(1, T + 1_000, T + 1_040, 40);
        assert_eq!(c.offset_ms(T + 1_040), Some(0), "the mean of 0 and 0");
    }

    #[test]
    fn a_clock_set_right_is_in_step_at_once() {
        // This node started with its clock 67 s fast; the others are right.
        let mut c = Clocks::new(0, 5);
        for peer in 1..5 {
            c.heard(peer, T, T + 67_000, 0);
        }
        assert_eq!(c.offset_ms(T + 67_000), Some(-67_000));
        assert!(out_of_step(c.offset_ms(T + 67_000)));
        // Set back by 67 s: in step with no need to hear anyone again.
        c.stepped(-67_000);
        assert_eq!(c.offset_ms(T), Some(0));
        // What was heard isn't forgotten early or kept too long for it.
        assert_eq!(c.offset_ms(T + MAX_AGE_MS), Some(0));
        assert_eq!(c.offset_ms(T + MAX_AGE_MS + 1), None);
        // And a right clock set wrong is out of step at once.
        c.stepped(90_000);
        assert_eq!(c.offset_ms(T + 90_000), Some(-90_000));
    }

    #[test]
    fn cluster_time_is_this_clock_corrected() {
        assert_eq!(cluster_ms(T, None), T, "not yet known");
        assert_eq!(cluster_ms(T, Some(0)), T);
        assert_eq!(cluster_ms(T, Some(40)), T + 40);
        assert_eq!(cluster_ms(T + 120_000, Some(-120_000)), T, "two minutes fast");
        assert_eq!(cluster_ms(5, Some(-10)), 0);
    }

    #[test]
    fn the_last_correction_is_kept_without_a_quorum() {
        let mut c = Clocks::new(0, 3);
        assert_eq!(c.last_offset_ms(T), None, "nobody heard yet");
        c.heard(1, T, T + 67_000, 0);
        c.heard(2, T, T + 67_000, 0);
        let later = T + 67_000 + MAX_AGE_MS + 1;
        assert_eq!((c.offset_ms(later), c.last_offset_ms(later)), (None, Some(-67_000)));
        // This node's clock is then set right: the correction goes with it.
        c.stepped(-67_000);
        assert_eq!(c.last_offset_ms(later - 67_000), Some(0));
    }

    #[test]
    fn with_two_values_the_mean_and_old_samples_are_forgotten() {
        let mut c = Clocks::new(0, 3);
        c.heard(1, T + 10_000, T, 0);
        assert_eq!(c.offset_ms(T), Some(5_000));
        assert_eq!(c.offset_ms(T + MAX_AGE_MS + 1), None, "forgotten");
        c.heard(1, 0, T, 0);
        assert_eq!(c.offset_ms(T), Some(5_000), "an unknown clock is ignored");
    }
}
