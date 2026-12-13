//! When this node's proposer should start on a slot (paper, section 5.2).
//!
//! The leader of a slot proposes as soon as it has something for it.  The
//! proposer at rank `r` after the leader waits until the slot has been quiet
//! for `r * hedge_delay` before proposing its own pending commands (in the
//! first undecided slot) or, for any slot in the pipeline window whose
//! recorder shows it in progress, the value recorded there (so an abandoned
//! slot still gets finished).  "Quiet" counts from the latest of the last
//! decision here, the last step this node's recorder saw for the slot, and
//! when this node first saw the slot as a gap (below a decided one, or one
//! being worked on).  Without the last, a slot that becomes a gap after an
//! idle spell longer than `r * hedge_delay` would find every hedger already
//! due, and they would race its leader for it.
//!
//! The leader uses the reserved priority `H`, which enables the fast path.
//! Two `H` proposals with different values for one slot could let two
//! values be decided, so a node writes a *lead mark* to disk before it sends
//! one, and a later incarnation never uses `H` for a slot still marked.

use super::types::Slot;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct Hedging {
    /// Last time a slot was decided here, or this node first had something to propose.
    base: u64,
    /// Last step this node's recorder saw, per undecided slot.
    progress: BTreeMap<Slot, u64>,
    /// When this node first saw each undecided slot as a gap.
    gaps: BTreeMap<Slot, u64>,
    /// Slots an earlier incarnation proposed at leader priority.
    no_lead: BTreeSet<Slot>,
}

/// Where the proposed value comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// This node's own pending commands.
    Own,
    /// The first value this node's recorder holds for the slot.
    Recorded,
    /// Nothing: an empty entry, to fill a slot below a decided one.
    Empty,
}

/// What a node could propose for a slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Available {
    /// It has pending commands it may put there.
    pub own: bool,
    /// Its recorder holds a value for the slot.
    pub recorded: bool,
    /// The slot lies below a decided one.
    pub gap: bool,
}

/// What to propose, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub source: Source,
    /// Use leader priority `H`.
    pub leader: bool,
    /// This node is not the leader of the slot.
    pub hedged: bool,
}

impl Hedging {
    /// `led` holds the lead marks recovered from disk.
    pub fn new(now: u64, led: BTreeSet<Slot>) -> Self {
        Hedging { base: now, progress: BTreeMap::new(), gaps: BTreeMap::new(), no_lead: led }
    }

    /// A slot was decided here.
    pub fn decided(&mut self, now: u64) {
        self.base = now;
    }

    /// This node's recorder saw a new step for `slot`.
    pub fn progress(&mut self, slot: Slot, now: u64) {
        self.progress.insert(slot, now);
    }

    /// `slot` is a gap: it lies below a slot that is decided or being worked
    /// on.  Only the first call for a slot counts.
    pub fn gap(&mut self, slot: Slot, now: u64) {
        self.gaps.entry(slot).or_insert(now);
    }

    /// This incarnation proposes `slot` at leader priority, so it must never
    /// do so again with another value.
    pub fn led(&mut self, slot: Slot) {
        self.no_lead.insert(slot);
    }

    /// Forgets everything about slots below `len`.
    pub fn prune(&mut self, len: Slot) {
        self.progress = self.progress.split_off(&len);
        self.gaps = self.gaps.split_off(&len);
        self.no_lead = self.no_lead.split_off(&len);
    }

    /// This node had nothing to propose until now, so the quiet period
    /// cannot have started earlier.
    pub fn had_nothing_until(&mut self, now: u64) {
        self.base = self.base.max(now);
    }

    /// Decides whether to propose for `slot` now, given this node's rank
    /// after the slot's leader and what it has available.  The leader acts
    /// at once on its own commands or a gap; finishing another proposer's
    /// recorded value always waits at least one hedge delay.
    pub fn choose(&self, now: u64, slot: Slot, rank: u64, hedge_ms: u64, a: Available) -> Option<Choice> {
        let since = [self.progress.get(&slot), self.gaps.get(&slot)].into_iter().flatten().copied().fold(self.base, u64::max);
        let quiet = now.saturating_sub(since);
        let own_turn = rank == 0 || quiet >= rank * hedge_ms;
        let source = if a.own {
            own_turn.then_some(Source::Own)
        } else if a.recorded {
            (quiet >= rank.max(1) * hedge_ms).then_some(Source::Recorded)
        } else if a.gap {
            own_turn.then_some(Source::Empty)
        } else {
            None
        }?;
        let hedged = rank != 0;
        Some(Choice { source, leader: !hedged && !self.no_lead.contains(&slot), hedged })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: Available = Available { own: true, recorded: false, gap: false };
    const BOTH: Available = Available { own: true, recorded: true, gap: false };
    const REC: Available = Available { own: false, recorded: true, gap: false };
    const GAP: Available = Available { own: false, recorded: false, gap: true };

    #[test]
    fn leader_at_once_hedgers_after_rank_times_delay() {
        let mut h = Hedging::new(0, BTreeSet::new());
        let c = h.choose(0, 0, 0, 100, OWN).unwrap();
        assert!(c.leader && !c.hedged && c.source == Source::Own);
        assert!(h.choose(150, 0, 2, 100, BOTH).is_none(), "rank 2 waits 200 ms");
        let c = h.choose(200, 0, 2, 100, BOTH).unwrap();
        assert!(!c.leader && c.hedged && c.source == Source::Own, "own commands first");
        assert!(h.choose(50, 0, 0, 100, REC).is_none(), "even the leader waits to finish someone else's slot");
        assert_eq!(h.choose(100, 0, 0, 100, REC).unwrap().source, Source::Recorded);
        assert_eq!(h.choose(0, 0, 0, 100, GAP).unwrap().source, Source::Empty, "the leader fills its gap at once");
        assert!(h.choose(99, 0, 1, 100, GAP).is_none());
        assert_eq!(h.choose(100, 0, 1, 100, GAP).unwrap().source, Source::Empty);
        h.decided(500);
        assert!(h.choose(599, 0, 1, 100, OWN).is_none());
        h.had_nothing_until(400);
        assert!(h.choose(600, 0, 1, 100, OWN).is_some(), "an earlier idle time does not move the base back");
        // Progress on one slot does not quieten another.
        h.progress(3, 650);
        assert!(h.choose(700, 3, 1, 100, OWN).is_none());
        assert!(h.choose(700, 4, 1, 100, OWN).is_some());
        h.prune(4);
        assert!(h.choose(700, 3, 1, 100, OWN).is_some(), "pruned progress no longer counts");
    }

    #[test]
    fn a_gap_after_an_idle_spell_gives_its_leader_a_head_start() {
        let mut h = Hedging::new(0, BTreeSet::new());
        // Idle since the last decision at 0: rank 1 would be due at once.
        assert!(h.choose(1_000, 5, 1, 100, GAP).is_some());
        h.gap(5, 1_000);
        assert_eq!(h.choose(1_000, 5, 0, 100, GAP).unwrap().source, Source::Empty, "the leader fills it at once");
        assert!(h.choose(1_099, 5, 1, 100, GAP).is_none(), "a hedger waits from when the gap appeared");
        assert!(h.choose(1_099, 5, 1, 100, OWN).is_none(), "even with commands of its own");
        assert!(h.choose(1_100, 5, 1, 100, GAP).is_some());
        h.gap(5, 1_050);
        assert!(h.choose(1_100, 5, 1, 100, GAP).is_some(), "seeing the gap again does not restart the wait");
        assert!(h.choose(1_000, 6, 1, 100, GAP).is_some(), "another slot is not affected");
        h.prune(6);
        assert!(h.choose(1_050, 5, 1, 100, GAP).is_some(), "a pruned gap time no longer counts");
    }

    #[test]
    fn marked_slots_never_get_leader_priority() {
        let mut h = Hedging::new(0, BTreeSet::from([7]));
        assert!(!h.choose(0, 7, 0, 100, OWN).unwrap().leader);
        assert!(h.choose(0, 8, 0, 100, OWN).unwrap().leader);
        h.prune(8);
        assert!(h.choose(0, 7, 0, 100, OWN).unwrap().leader, "a decided slot's mark is dropped");
    }
}
