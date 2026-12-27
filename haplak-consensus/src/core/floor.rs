//! Floor promises and agreed time.
//!
//! A recorder promises `(F, L)`: for slots from `L`, it records only values
//! stamped `F` or later.  It makes a promise only for slots where it holds
//! no register (`L` lies beyond every register and below no decided slot's
//! successor), only once the promise is durable, and its floors and bounds
//! only increase.  `L` also lies at or beyond every peer's latest bound
//! heard, as a peer may hold a register anywhere below it (see
//! [`Floors::peers_bound`]): the rules allow any later bound, and this
//! keeps the cluster live when a value held by one node would otherwise be
//! refused by another, with the rest down.  Its *floor* at slot `s` is that of its latest promise
//! whose bound is at or below `s`.  A node holding promises from a quorum,
//! each with a floor of at least `F` and a bound of at most `L`, holds the
//! *quorum promise* `(F, L)`, which is what agreed time uses while idle.
//!
//! A value at slot `s` is *stale* when it is stamped below the **quorum
//! floor at `s`**: the highest floor that a quorum of recorders have each
//! promised, by now, for `s` (their floor at `s`, from every promise this
//! node has heard of).  Such a value was never decided and never can be
//! (the argument for agreement, rules R1 to R4).  Judging staleness
//! slot by slot, as recorders judge their floors, matters: a quorum promise
//! from peers' *latest* promises may not cover a slot that their earlier
//! promises do, and a value its recorders refuse would then be stuck (the
//! model check found this).
//!
//! Every frame carries its sender's promises in force (see
//! [`super::frame`]), so promises cost no messages, and a lost one is
//! repaired by the next frame.  A new promise with the same bound as the
//! last replaces it, so a stuck slot can't make the list grow.
//!
//! **Agreed time** follows: a node holding a quorum floor of `F` at the slot
//! after its log knows that every later slot is stamped `F` or later, so it
//! may let time reach `F` before that slot (the bound P1).  It moves on
//! in whole [`AGREED_TIME_UNIT_MS`] units.
//!
//! Pure: the caller passes every time and slot in.

use super::types::{quorum, NodeId, Slot};

/// A promise: `(floor, from)`, the floor in ms since the Unix epoch.
pub type Promise = (u64, Slot);

/// The unit agreed time is rounded down to, in ms: a protocol constant,
/// the same on every node.
pub const AGREED_TIME_UNIT_MS: u64 = 1_000;

/// Promises as `add` keeps them: by bound, one per bound, with the
/// highest floor promised for it.
pub fn merged(promises: Vec<Promise>) -> Vec<Promise> {
    let mut out = Vec::new();
    for p in promises {
        add(&mut out, p);
    }
    out
}

/// Adds `p` to promises in the order made, replacing one with the same bound
/// (its floor is lower: the later promise says more about the same slots).
fn add(promises: &mut Vec<Promise>, p: Promise) {
    if let Some(same) = promises.iter_mut().find(|q| q.1 == p.1) {
        same.0 = same.0.max(p.0);
    } else {
        promises.push(p);
        promises.sort_unstable_by_key(|q| q.1);
    }
}

/// This node's promises, and the latest heard from every node.
#[derive(Clone, Debug)]
pub struct Floors {
    me: NodeId,
    /// This node's promises still in force, in the order made.
    own: Vec<Promise>,
    /// Every promise heard from each node still in force, in the order
    /// made; this node's own only once durable (see [`Floors::durable`]).
    heard: Vec<Vec<Promise>>,
}

/// A node's floor at `slot`, from its promises in the order made.
fn floor_in(promises: &[Promise], slot: Slot) -> u64 {
    promises.iter().rev().find(|(_, from)| *from <= slot).map_or(0, |(f, _)| *f)
}

/// Keeps, of promises in the order made, those whose bound is at or above
/// `len`, and the latest below it.
fn prune_below(promises: &mut Vec<Promise>, len: Slot) {
    let below = promises.iter().filter(|(_, from)| *from < len).count();
    if below > 1 {
        promises.drain(..below - 1);
    }
}

impl Floors {
    /// `own` is what this node promised before (from its WAL, which holds
    /// a line for every promise, several with the same bound: merged here).
    pub fn new(me: NodeId, n: usize, own: Vec<Promise>) -> Floors {
        let own = merged(own);
        let mut heard = vec![Vec::new(); n];
        heard[me as usize] = own.clone();
        Floors { me, own, heard }
    }

    /// This node's floor at `slot`: that of its latest promise whose bound
    /// is at or below `slot`; 0 if none.
    pub fn floor(&self, slot: Slot) -> u64 {
        floor_in(&self.own, slot)
    }

    /// Makes the promise `(floor, from)` if it raises this node's floor by
    /// at least `step` ms.  `from` must lie beyond every register this node
    /// holds; a later bound already promised is kept (it is beyond them too).
    /// The promise must be durable before anyone hears of it.
    pub fn promise(&mut self, floor: u64, from: Slot, step: u64) -> Option<Promise> {
        let (last_floor, last_from) = self.own.last().copied().unwrap_or((0, 0));
        if floor < last_floor.saturating_add(step.max(1)) {
            return None;
        }
        let p = (floor, from.max(last_from));
        // This node's floor obeys it at once (the safe direction), but it
        // counts towards quorum floors only once durable: a promise lost in
        // a crash binds nobody.
        add(&mut self.own, p);
        Some(p)
    }

    /// This node's promises so far are durable: they now count towards
    /// quorum floors, as a peer's do once a frame brings them.
    pub fn durable(&mut self) {
        for p in self.own.clone() {
            add(&mut self.heard[self.me as usize], p);
        }
    }

    /// A promise heard from `from`.  Promises arrive out of order, or
    /// twice; one no higher than the latest heard adds nothing new about
    /// later slots, but is kept if it covers slots the later ones don't.
    pub fn heard(&mut self, from: NodeId, p: Promise) {
        if let Some(promises) = self.heard.get_mut(from as usize) {
            add(promises, p);
        }
    }

    /// The agreed time after a log of `len` slots whose last slot's
    /// effective time is `last`: the later of that and the quorum floor at
    /// slot `len`, in whole units.
    pub fn agreed(&self, len: Slot, last: u64) -> u64 {
        let t = last.max(self.quorum_floor_at(len));
        t - t % AGREED_TIME_UNIT_MS
    }

    /// The quorum floor at `slot`: the highest floor that a quorum of nodes
    /// have each promised for it, from every promise heard (0: none).
    pub fn quorum_floor_at(&self, slot: Slot) -> u64 {
        let mut floors: Vec<u64> = self.heard.iter().map(|ps| floor_in(ps, slot)).collect();
        floors.sort_unstable_by(|a, b| b.cmp(a));
        floors.get(quorum(self.heard.len()) - 1).copied().unwrap_or(0)
    }

    /// Whether a value stamped `stamp` at `slot` is stale (R3).
    pub fn stale(&self, slot: Slot, stamp: u64) -> bool {
        stamp < self.quorum_floor_at(slot)
    }

    /// The best quorum promise held: of the quorum of nodes with the highest
    /// floors, the lowest of their floors and the highest of their bounds.
    pub fn quorum(&self) -> Option<Promise> {
        let mut known: Vec<Promise> = self.heard.iter().filter_map(|ps| ps.last().copied()).collect();
        let q = quorum(self.heard.len());
        if known.len() < q {
            return None;
        }
        known.sort_unstable_by_key(|p| std::cmp::Reverse(p.0));
        let best = &known[..q];
        Some((best[q - 1].0, best.iter().map(|p| p.1).max().unwrap_or(0)))
    }

    /// Forgets this node's promises no longer needed below a log of `len`
    /// slots: those whose bound is below `len`, except the latest of them.
    pub fn prune(&mut self, len: Slot) {
        prune_below(&mut self.own, len);
        for promises in &mut self.heard {
            prune_below(promises, len);
        }
    }

    /// The highest bound of any peer's latest promise heard (0: none).  A
    /// node promises only beyond its registers, so a peer may hold one at
    /// any slot below its bound: this node promises from there too.
    /// Otherwise it could refuse, by a floor above its stamp, a value a peer
    /// holds; with the remaining nodes down, that value could then neither
    /// reach a quorum nor become stale, and the slot would wait for them.
    pub fn peers_bound(&self) -> Slot {
        let peers = self.heard.iter().enumerate().filter(|(j, _)| *j != self.me as usize);
        peers.filter_map(|(_, ps)| ps.last().map(|p| p.1)).max().unwrap_or(0)
    }

    /// This node's promises still in force, oldest first.
    pub fn own(&self) -> &[Promise] {
        &self.own
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promises_start_at_or_beyond_every_peers_latest_bound() {
        let mut f = Floors::new(1, 3, vec![(1_000, 4)]);
        assert_eq!(f.peers_bound(), 0, "its own bound doesn't count, and no peer is heard yet");
        f.heard(0, (2_000, 5));
        f.heard(0, (2_500, 7));
        f.heard(2, (1_500, 6));
        assert_eq!(f.peers_bound(), 7, "node 0 may hold a register at slot 6");
    }

    #[test]
    fn a_floor_comes_from_the_latest_promise_covering_the_slot() {
        let mut f = Floors::new(0, 3, Vec::new());
        assert_eq!(f.floor(5), 0);
        assert_eq!(f.promise(1_000, 10, 100), Some((1_000, 10)));
        assert_eq!(f.promise(1_050, 12, 100), None, "not raised enough");
        assert_eq!(f.promise(2_000, 8, 100), Some((2_000, 10)), "a bound never goes back");
        assert_eq!(f.own(), &[(2_000, 10)], "the same bound: replaced, so the list stays short");
        assert_eq!(f.promise(3_000, 20, 100), Some((3_000, 20)));
        assert_eq!((f.floor(9), f.floor(10), f.floor(19), f.floor(20)), (0, 2_000, 2_000, 3_000));
        f.prune(15);
        assert_eq!(f.own(), &[(2_000, 10), (3_000, 20)], "the latest below the log stays");
    }

    #[test]
    fn promises_recovered_from_the_wal_are_merged() {
        // The WAL holds every promise made, several with the same bound.
        let f = Floors::new(0, 3, vec![(4_844, 73), (4_889, 77), (4_913, 77), (4_957, 77), (5_100, 80)]);
        assert_eq!(f.own(), &[(4_844, 73), (4_957, 77), (5_100, 80)]);
        let mut f = Floors::new(0, 3, vec![(4_889, 77), (4_957, 77)]);
        assert_eq!(f.promise(8_963, 70, 20), Some((8_963, 77)));
        assert_eq!((f.own(), f.floor(85)), (&[(8_963, 77)][..], 8_963), "a restarted node keeps the floor it promised");
    }

    #[test]
    fn agreed_time_is_the_quorum_floor_after_the_log_in_whole_units() {
        let mut f = Floors::new(0, 3, vec![(5_400, 7)]);
        assert_eq!(f.agreed(7, 3_200), 3_000, "alone: the last slot's time, in whole units");
        f.heard(1, (6_900, 7));
        assert_eq!(f.agreed(7, 3_200), 5_000, "a quorum (5400 and 6900) promised 5400 for slot 7");
        assert_eq!(f.agreed(6, 3_200), 3_000, "but nothing for slot 6, which isn't applied yet");
        assert_eq!(f.agreed(7, 8_100), 8_000, "never before the last slot's time");
    }

    #[test]
    fn a_quorum_promise_takes_the_best_quorum() {
        let mut f = Floors::new(0, 5, vec![(5_000, 3)]);
        assert_eq!(f.quorum(), None);
        f.heard(1, (7_000, 4));
        assert_eq!(f.quorum(), None, "two of five");
        f.heard(2, (6_000, 9));
        assert_eq!(f.quorum(), Some((5_000, 9)), "all three: the lowest floor, the highest bound");
        f.heard(3, (8_000, 2));
        assert_eq!(f.quorum(), Some((6_000, 9)), "the three highest floors");
        f.heard(3, (1_000, 1));
        assert_eq!(f.quorum(), Some((6_000, 9)), "an older promise adds nothing later");
    }

    #[test]
    fn staleness_is_judged_slot_by_slot() {
        // Three of five recorders promised floors for slot 3 early on, then
        // later promises cover only slots from 11 (they held registers below).
        let mut f = Floors::new(0, 5, vec![(700, 2), (5_000, 11)]);
        f.heard(1, (4_000, 3));
        f.heard(1, (6_000, 11));
        f.heard(2, (1_300, 1));
        f.heard(2, (6_500, 11));
        assert_eq!(f.quorum(), Some((5_000, 11)), "the latest promises don't cover slot 3");
        assert_eq!(f.quorum_floor_at(3), 700, "but earlier ones do: a quorum of three has 4000, 1300 and 700");
        assert!(f.stale(3, 699) && !f.stale(3, 700));
        f.heard(3, (900, 0));
        assert_eq!(f.quorum_floor_at(3), 900, "now 4000, 1300 and 900");
        assert_eq!(f.quorum_floor_at(11), 5_000);
        assert!(!f.stale(0, 0), "nothing promised there");
        f.heard(2, (1_300, 1));
        assert_eq!(f.quorum_floor_at(3), 900, "a repeat changes nothing");
    }
}
