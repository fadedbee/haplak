//! The learner role: the decided log, what is known to be decided, and
//! decisions that arrived ahead of the log.

use super::base::Base;
use super::dedupe::{flags, Dup, Recent};
use super::log::Log;
use super::types::{CmdId, Entry, NodeId, Slot, PIPELINE};
use std::collections::BTreeMap;

/// Maximum number of out-of-order decisions buffered.
const FUTURE_LIMIT: usize = 4096;

#[derive(Debug)]
pub struct Learner {
    log: Log,
    /// What has been decided (ids and keys).
    recent: Recent,
    future: BTreeMap<Slot, Entry>,
}

/// An entry appended to the log.
pub struct Applied {
    pub slot: Slot,
    /// Global index of the entry's first command.
    pub index: u64,
    pub entry: Entry,
    /// For each command: set when it repeats an earlier one (by key or by
    /// id), so it must not be applied by the application.
    pub superseded: Vec<Option<Dup>>,
}

pub enum Learned {
    /// The slot was already decided here; `conflict` if with a different entry.
    Known { conflict: bool },
    /// The slot is ahead of the log; the entry is kept until the gap closes.
    Buffered,
    /// The entry, and any buffered successors, were appended.
    Applied(Vec<Applied>),
}

/// Checks the duplicate flags stored with each entry against those a fresh
/// replay of the log gives.  They differ only if the files were damaged or
/// the deduplication limits ([`ABOVE_LIMIT`](super::dedupe::ABOVE_LIMIT),
/// [`KEY_LIMIT`](super::dedupe::KEY_LIMIT)) changed, in which case this node
/// would no longer agree with the others about which commands to apply.
pub fn check_dups(log: &Log) -> Result<(), String> {
    let mut recent = log.hot_base().recent.clone();
    for (slot, e) in (log.hot()..).zip(log.held()) {
        let replayed = flags(&recent.note(slot, e));
        let stored = log.flags(slot);
        if replayed != stored {
            return Err(format!(
                "slot {slot}: the log says commands {stored:?} repeat earlier ones, but replaying it gives {replayed:?} \
                 (damaged, or written with different deduplication limits)"
            ));
        }
    }
    Ok(())
}

impl Learner {
    /// Rebuilds what is known to be decided by replaying the log from its
    /// base.
    pub fn new(log: Log) -> Self {
        let mut recent = log.hot_base().recent.clone();
        for (slot, e) in (log.hot()..).zip(log.held()) {
            recent.note(slot, e);
        }
        Learner { log, recent, future: BTreeMap::new() }
    }

    /// Drops the slots below `base.slot`, which this node's application
    /// covers: `base` is the log's own [`Log::base_at`] that slot, or one a
    /// snapshot brought, beyond the log (then decisions buffered below it
    /// go, and those that now follow it are applied and returned).
    pub fn compact(&mut self, base: Base) -> Vec<Applied> {
        if base.slot <= self.log.len() {
            self.log.compact(base);
            return Vec::new();
        }
        self.recent = base.recent.clone();
        self.log.compact(base);
        self.apply_buffered()
    }

    /// The highest slot with a decision waiting to be applied, if any.
    pub fn max_buffered(&self) -> Option<Slot> {
        self.future.keys().next_back().copied()
    }

    pub fn log(&self) -> &Log {
        &self.log
    }

    /// Drops the entries held below `slot` from memory (see [`Log::cool`]).
    pub fn cool(&mut self, slot: Slot, left_out: impl Fn(&crate::core::blob::Commitment) -> bool) {
        self.log.cool(slot, left_out);
    }

    pub fn recent(&self) -> &Recent {
        &self.recent
    }

    /// The ids of every command in a decision that is waiting for the gap
    /// below it to close: already decided, so not to be proposed again.
    pub fn buffered_ids(&self) -> impl Iterator<Item = CmdId> + '_ {
        self.future.values().flat_map(|e| e.cmds.iter().map(|c| c.id))
    }

    /// The leader of slot `k` is the proposer that won slot `k - PIPELINE`
    /// (node 0 for the first slots).  It is known for every slot up to
    /// `PIPELINE` beyond the log.
    pub fn leader_of(&self, slot: Slot, n: usize) -> NodeId {
        match slot.checked_sub(PIPELINE) {
            None => 0,
            Some(s) => self.log.by(s).map_or(0, |by| by % n as NodeId),
        }
    }

    /// True if a decision for `slot` is already waiting for the gap below it to close.
    pub fn has_buffered(&self, slot: Slot) -> bool {
        self.future.contains_key(&slot)
    }

    pub fn learn(&mut self, slot: Slot, entry: Entry) -> Learned {
        let len = self.log.len();
        if slot < len {
            // Items compare by commitment, so content carried or not doesn't count.
            return Learned::Known { conflict: self.log.get(slot).is_some_and(|e| *e != entry) };
        }
        if slot > len {
            if self.future.len() < FUTURE_LIMIT {
                self.future.insert(slot, entry);
            }
            return Learned::Buffered;
        }
        let mut applied = vec![self.apply(entry)];
        applied.extend(self.apply_buffered());
        Learned::Applied(applied)
    }

    /// Appends every buffered decision that now follows the log directly,
    /// and forgets any left behind.
    fn apply_buffered(&mut self) -> Vec<Applied> {
        let mut applied = Vec::new();
        while let Some(e) = self.future.remove(&self.log.len()) {
            applied.push(self.apply(e));
        }
        self.future = self.future.split_off(&self.log.len());
        applied
    }

    fn apply(&mut self, entry: Entry) -> Applied {
        let slot = self.log.len();
        let index = self.log.next_index();
        let superseded = self.recent.note(slot, &entry);
        // The log keeps items' commitments, never their content: that is
        // kept beside it.
        self.log.push(entry.clone(), flags(&superseded));
        Applied { slot, index, entry, superseded }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{CmdId, Command};

    fn e(seq: u64, by: NodeId) -> Entry {
        Entry { at: 0, by, cmds: vec![Command { id: CmdId { node: 0, inc: 1, seq }, key: None, text: format!("e{seq}"), items: Vec::new() }] }
    }

    #[test]
    fn learns_in_order_and_buffers_the_rest() {
        let mut l = Learner::new(Log::default());
        assert!(matches!(l.learn(2, e(2, 2)), Learned::Buffered));
        assert!(matches!(l.learn(1, e(1, 1)), Learned::Buffered));
        let Learned::Applied(applied) = l.learn(0, e(0, 0)) else { panic!() };
        assert_eq!(applied.iter().map(|a| (a.slot, a.index)).collect::<Vec<_>>(), vec![(0, 0), (1, 1), (2, 2)]);
        assert_eq!(l.leader_of(3, 5), 0, "the first PIPELINE slots are led by node 0");
        assert_eq!(l.leader_of(PIPELINE + 2, 5), 2);
        assert!(matches!(l.learn(1, e(1, 1)), Learned::Known { conflict: false }));
        assert!(matches!(l.learn(1, e(9, 1)), Learned::Known { conflict: true }));
        assert!(l.recent().contains(e(2, 2).cmds[0].id));
        // Decisions far ahead wait for the gap below them to close.
        assert!(matches!(l.learn(5, e(5, 4)), Learned::Buffered));
        assert_eq!(l.max_buffered(), Some(5));
        let Learned::Applied(applied) = l.learn(3, e(3, 3)) else { panic!() };
        assert_eq!(applied.len(), 1);
        let Learned::Applied(applied) = l.learn(4, e(4, 4)) else { panic!() };
        assert_eq!(applied.iter().map(|a| a.slot).collect::<Vec<_>>(), vec![4, 5]);
        // A restart rebuilds what is known to be decided from the log.
        let again = Learner::new(l.log().clone());
        assert_eq!(again.recent(), l.recent());
        assert_eq!(check_dups(l.log()), Ok(()));
        // The same command twice: the second copy must be flagged.
        let twice = Log::new(vec![(e(0, 0), vec![]), (e(0, 1), vec![true])]);
        assert_eq!(check_dups(&twice), Ok(()));
        let wrong = Log::new(vec![(e(0, 0), vec![]), (e(0, 1), vec![])]);
        assert!(check_dups(&wrong).unwrap_err().starts_with("slot 1"));
    }
}
