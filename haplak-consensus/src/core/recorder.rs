//! The recorder role: one interval summary register per undecided slot.

use super::isr::Isr;
use super::msg::Reply;
use super::types::{Proposal, Slot, Step};
use std::collections::BTreeMap;

/// A recorder ignores requests for slots further than this beyond its log,
/// so a stray message cannot make it persist state for slot 10^12.
pub const RECORDER_WINDOW: u64 = 4096;

#[derive(Debug, Default)]
pub struct Recorder {
    regs: BTreeMap<Slot, Isr>,
}

/// The result of recording a value: the `(s', f', a')` summary, with the
/// values given relative to the request (see [`Reply`]).
pub struct Recorded {
    pub step: Step,
    pub first: Option<Reply>,
    pub agg: Option<Reply>,
    /// The register changed, so it must be persisted before the reply is sent.
    pub changed: bool,
    /// The register's step advanced (progress on the slot, for hedging).
    pub advanced: bool,
    /// The register after recording.
    pub isr: Isr,
}

impl Recorder {
    /// Restores persisted registers, dropping those for decided slots.
    pub fn new(mut regs: BTreeMap<Slot, Isr>, len: Slot) -> Self {
        regs.retain(|s, _| *s >= len);
        Recorder { regs }
    }

    /// True if a request for `slot` is close enough to a log of length `len` to be recorded.
    pub fn in_window(len: Slot, slot: Slot) -> bool {
        slot <= len + RECORDER_WINDOW
    }

    pub fn record(&mut self, slot: Slot, step: Step, p: Proposal) -> Recorded {
        let isr = self.regs.entry(slot).or_default();
        let before = isr.clone();
        let request = p.cmds.clone();
        let s = isr.record(step, p);
        Recorded {
            step: s.step,
            first: s.first.as_ref().map(|f| Reply::of(f, &request)),
            agg: s.agg.as_ref().map(|a| Reply::of(a, &request)),
            changed: *isr != before,
            advanced: s.step > before.step,
            isr: isr.clone(),
        }
    }

    /// Forgets the registers of every slot below `len`.
    pub fn prune(&mut self, len: Slot) {
        self.regs = self.regs.split_off(&len);
    }

    /// The first value recorded for `slot` in its current step, if any.
    pub fn first(&self, slot: Slot) -> Option<&Proposal> {
        self.regs.get(&slot).and_then(|isr| isr.first.as_ref())
    }

    pub fn len(&self) -> usize {
        self.regs.len()
    }

    /// The highest slot with a register, if any.
    pub fn max_slot(&self) -> Option<Slot> {
        self.regs.keys().next_back().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.regs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{CmdId, Command};

    fn p(priority: u64) -> Proposal {
        Proposal { stamp: 0, priority, proposer: 1, cmds: vec![Command { id: CmdId { node: 1, inc: 1, seq: 0 }, key: None, text: "x".into(), items: Vec::new() }] }
    }

    #[test]
    fn records_prunes_and_reports_changes() {
        let mut r = Recorder::new(BTreeMap::from([(1, Isr::default()), (5, Isr::default())]), 3);
        assert_eq!(r.len(), 1, "registers for decided slots are dropped");
        let a = r.record(5, 4, p(7));
        assert!(a.changed && a.advanced);
        assert_eq!(a.first, Some(Reply { stamp: 0, priority: 7, proposer: 1, cmds: None }), "same commands as the request: elided");
        assert_eq!(r.first(5), Some(&p(7)));
        let b = r.record(5, 4, p(3));
        assert!(!b.changed && !b.advanced, "a smaller value in the same step changes nothing");
        let c = r.record(5, 5, p(1));
        assert!(c.changed && c.advanced);
        assert_eq!(c.agg.clone().unwrap().resolve(&p(1).cmds), p(7));
        r.prune(6);
        assert!(r.is_empty());
        assert!(Recorder::in_window(10, 10 + RECORDER_WINDOW));
        assert!(!Recorder::in_window(10, 11 + RECORDER_WINDOW));
    }
}
