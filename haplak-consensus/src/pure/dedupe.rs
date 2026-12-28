//! Bounded memory of what has been decided, rebuilt from the log on
//! start-up.
//!
//! * [`Recent::contains`] answers "was this command decided?" without
//!   searching the log.  Each origin
//!   (one incarnation of one node) numbers its commands from 0, so per origin
//!   it is enough to keep a floor below which everything is decided, plus the
//!   decided sequence numbers above it.  A command that was lost for good
//!   leaves a gap; once an origin has too many decided numbers above a gap,
//!   the gap is forgotten (treated as decided), which bounds the memory.  A
//!   lost command that turns up after that is dropped, never committed twice.
//! * Client idempotency keys map to the slot and id they were first decided
//!   at.  The oldest keys are forgotten once there are too many.
//!
//! Every operation is deterministic in the sequence of decided entries, so
//! every node holds the same `Recent` after the same log prefix.

use super::types::{CmdId, Command, Entry, NodeId, Slot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Decided numbers remembered above a gap, per origin, before the gap is forgotten.
///
/// This and [`KEY_LIMIT`] are protocol constants, like `PIPELINE`: which
/// commands count as repeats depends on them, so every node must use the
/// same values.  Each entry's flags are stored with it, and a node whose
/// replay of its log disagrees with them refuses to start.
pub const ABOVE_LIMIT: usize = 1024;
/// Idempotency keys remembered (see [`ABOVE_LIMIT`]).
pub const KEY_LIMIT: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub node: NodeId,
    pub inc: u32,
    /// Every sequence number below this is decided.
    pub floor: u64,
    /// Decided sequence numbers at or above `floor`.
    pub above: BTreeSet<u64>,
}

/// Where a keyed command was first decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keyed {
    pub slot: Slot,
    pub id: CmdId,
}

/// Why a decided command must not be applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dup {
    /// Its key was decided earlier, here.
    Key(Keyed),
    /// The very same command was decided in an earlier slot (several
    /// proposers can put one command into different slots).
    Id,
}

/// One flag per command: true when it repeats an earlier one and so is not
/// applied.  This is how duplicates are stored (in the log, on disk) and
/// delivered to subscribers, where why it is a repeat no longer matters.
pub fn flags(superseded: &[Option<Dup>]) -> Vec<bool> {
    superseded.iter().map(Option::is_some).collect()
}

impl Dup {
    /// What a client waiting for command `id`, found at `slot`, is told.
    /// A repeated key answers with the command first decided under it.  A
    /// repeated id normally has no one waiting, since its waiter was
    /// answered when the first copy was decided; anyone still waiting is
    /// waiting for a command that was never applied (one in a gap that was
    /// forgotten), so they are told so rather than that it committed.
    pub fn outcome(dup: Option<Dup>, slot: Slot, id: CmdId) -> Result<(Slot, CmdId), String> {
        match dup {
            None => Ok((slot, id)),
            Some(Dup::Key(first)) => Ok((first.slot, first.id)),
            Some(Dup::Id) => Err(format!("command {id} was dropped as a repeat and not applied")),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recent {
    /// Sorted by (node, inc).
    origins: Vec<Origin>,
    keys: BTreeMap<String, Keyed>,
}

impl Recent {
    pub fn contains(&self, id: CmdId) -> bool {
        match self.origins.binary_search_by_key(&(id.node, id.inc), |o| (o.node, o.inc)) {
            Ok(i) => {
                let o = &self.origins[i];
                id.seq < o.floor || o.above.contains(&id.seq)
            }
            Err(_) => false,
        }
    }

    /// Records a decided command.
    pub fn insert(&mut self, id: CmdId) {
        let i = match self.origins.binary_search_by_key(&(id.node, id.inc), |o| (o.node, o.inc)) {
            Ok(i) => i,
            Err(i) => {
                self.origins.insert(i, Origin { node: id.node, inc: id.inc, floor: 0, above: BTreeSet::new() });
                i
            }
        };
        let o = &mut self.origins[i];
        if id.seq < o.floor {
            return;
        }
        o.above.insert(id.seq);
        while o.above.remove(&o.floor) {
            o.floor += 1;
        }
        if o.above.len() > ABOVE_LIMIT {
            // Forget the gaps below the median remembered number.
            let keep_from = *o.above.iter().nth(o.above.len() / 2).expect("non-empty");
            o.above = o.above.split_off(&keep_from);
            o.floor = keep_from;
            while o.above.remove(&o.floor) {
                o.floor += 1;
            }
        }
    }

    /// Where `key` was first decided, if it has been.
    pub fn key(&self, key: &str) -> Option<Keyed> {
        self.keys.get(key).copied()
    }

    /// Records one decided command: its id, and its key if the key is new.
    /// Says why the command must not be applied, if it repeats an earlier
    /// one; a repeated command is not recorded at all.
    pub fn note_cmd(&mut self, slot: Slot, cmd: &Command) -> Option<Dup> {
        if self.contains(cmd.id) {
            return Some(Dup::Id);
        }
        // A key decided before, in an earlier slot or earlier in this one
        // (two retries of one call, submitted at two nodes, can share a
        // batch): the command repeats it.
        if let Some(k) = cmd.key.as_ref().and_then(|k| self.keys.get(k)) {
            return Some(Dup::Key(*k));
        }
        self.insert(cmd.id);
        let key = cmd.key.as_ref()?;
        self.keys.insert(key.clone(), Keyed { slot, id: cmd.id });
        if self.keys.len() > KEY_LIMIT {
            // Forget the older half, by slot.
            let mut slots: Vec<Slot> = self.keys.values().map(|k| k.slot).collect();
            slots.sort_unstable();
            let cut = slots[slots.len() / 2];
            self.keys.retain(|_, k| k.slot >= cut);
        }
        None
    }

    /// Records a decided entry.  For each of its commands, why it must not
    /// be applied, if it repeats an earlier one.
    pub fn note(&mut self, slot: Slot, entry: &Entry) -> Vec<Option<Dup>> {
        entry.cmds.iter().map(|c| self.note_cmd(slot, c)).collect()
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(seq: u64) -> CmdId {
        CmdId { node: 2, inc: 3, seq }
    }

    #[test]
    fn floor_advances_over_contiguous_numbers() {
        let mut r = Recent::default();
        for s in [1, 0, 2, 5] {
            r.insert(id(s));
        }
        assert!(r.contains(id(0)) && r.contains(id(2)) && r.contains(id(5)));
        assert!(!r.contains(id(3)) && !r.contains(id(6)));
        assert!(!r.contains(CmdId { node: 2, inc: 4, seq: 0 }), "other incarnations are separate");
        let o = &r.origins[0];
        assert_eq!((o.floor, o.above.len()), (3, 1));
    }

    #[test]
    fn gaps_are_forgotten_when_too_many_numbers_pile_up() {
        let mut r = Recent::default();
        // seq 0 is never decided.
        for s in 1..=(ABOVE_LIMIT as u64 + 1) {
            r.insert(id(s));
        }
        assert!(r.contains(id(0)), "the gap has been forgotten, so the lost command counts as decided");
        assert!(r.origins[0].above.len() <= ABOVE_LIMIT);
        assert!(r.contains(id(ABOVE_LIMIT as u64 + 1)));
    }

    #[test]
    fn only_applied_commands_are_reported_as_committed() {
        let k = Keyed { slot: 3, id: id(1) };
        assert_eq!(Dup::outcome(None, 9, id(2)), Ok((9, id(2))));
        assert_eq!(Dup::outcome(Some(Dup::Key(k)), 9, id(2)), Ok((3, id(1))), "the original answers for a repeated key");
        assert!(Dup::outcome(Some(Dup::Id), 9, id(2)).is_err(), "a dropped repeat is not a commit");
    }

    #[test]
    fn keys_map_to_their_first_slot() {
        let mut r = Recent::default();
        let e = |seq, key: &str| Entry { at: 0, by: 2, cmds: vec![Command { id: id(seq), key: Some(key.into()), text: "x".into(), items: Vec::new() }] };
        assert_eq!(r.note(10, &e(0, "k")), vec![None]);
        assert_eq!(r.note(11, &e(1, "k")), vec![Some(Dup::Key(Keyed { slot: 10, id: id(0) }))]);
        assert_eq!(r.note(12, &e(0, "k")), vec![Some(Dup::Id)], "the same command again, in a later slot");
        assert_eq!(r.key("k"), Some(Keyed { slot: 10, id: id(0) }));
        assert_eq!(r.key("other"), None);
        let plain = Entry { at: 0, by: 2, cmds: vec![Command { id: id(5), key: None, text: "x".into(), items: Vec::new() }] };
        assert_eq!(r.note(13, &plain), vec![None]);
        assert_eq!(r.note(14, &plain), vec![Some(Dup::Id)]);
        // A keyed command repeated within one entry is applied once, like any other.
        let mut twice = e(6, "j");
        twice.cmds.push(twice.cmds[0].clone());
        assert_eq!(r.note(15, &twice), vec![None, Some(Dup::Id)]);
        // So is another command with the same key in the same entry (two
        // retries of one call, submitted at two nodes, batched together).
        let mut retries = e(7, "m");
        retries.cmds.push(Command { id: id(8), ..retries.cmds[0].clone() });
        assert_eq!(r.note(16, &retries), vec![None, Some(Dup::Key(Keyed { slot: 16, id: id(7) }))]);
    }
}
