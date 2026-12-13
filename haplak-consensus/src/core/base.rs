//! The base of a compacted log: what the slots below it left behind.
//!
//! A node may drop decided slots from the front of its log, once its
//! application says its state covers them (see `NodeHandle::compact_log`).
//! What consensus still needs from them is small, and is kept here, in
//! `base.json`:
//!
//! * `slot`: the first slot still in the log (`B`);
//! * `index`: the global index of `B`'s first command, so indexes carry on;
//! * `prev_bys`: the winners of the last [`PIPELINE`] slots before `B`, which
//!   name the leaders of the next ones;
//! * `time`: the effective time of slot `B - 1`, so effective times carry on;
//! * `recent`: the deduplication table after slot `B - 1`;
//! * `items`: the blobs named below `B`, which the start-up sweep must not
//!   delete (none, once the application tracks its live blobs itself).
//!
//! Every field but `items` is a function of the log before `B` alone, so two
//! nodes with the same `B` agree on it.  `items` only ever guides this node's
//! own sweep.

use super::dedupe::Recent;
use super::blob::{Commitment, Item};
use super::types::{Entry, NodeId, Slot, PIPELINE};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The format of `base.json` written now.  A node refuses any other.
pub const BASE_FORMAT: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Base {
    pub format: u32,
    pub slot: Slot,
    pub index: u64,
    pub prev_bys: Vec<NodeId>,
    pub time: u64,
    pub recent: Recent,
    pub items: Vec<Item>,
}

impl Default for Base {
    /// The base of a log that has never been compacted.
    fn default() -> Base {
        Base { format: BASE_FORMAT, slot: 0, index: 0, prev_bys: Vec::new(), time: 0, recent: Recent::default(), items: Vec::new() }
    }
}

impl Base {
    /// The base after `entries` too are dropped: they are the slots from
    /// `self.slot` on, in order.  Items for which `left_out` holds are left
    /// out (from this base's items as well as the new ones).
    pub fn advance<'a>(&self, entries: impl IntoIterator<Item = &'a Entry>, left_out: impl Fn(&Commitment) -> bool) -> Base {
        let mut next = self.clone();
        let mut items: BTreeSet<Item> = std::mem::take(&mut next.items).into_iter().collect();
        for e in entries {
            next.recent.note(next.slot, e);
            next.index += e.cmds.len() as u64;
            next.time = next.time.max(e.at);
            next.prev_bys.push(e.by);
            items.extend(e.items().copied());
            next.slot += 1;
        }
        let excess = next.prev_bys.len().saturating_sub(PIPELINE as usize);
        next.prev_bys.drain(..excess);
        next.items = items.into_iter().filter(|i| !left_out(&i.c)).collect();
        next
    }

    /// Whether this node can use a base read from disk.
    pub fn check(&self) -> Result<(), String> {
        if self.format != BASE_FORMAT {
            return Err(format!("base format {} is not {BASE_FORMAT}, the only one this version reads", self.format));
        }
        if self.prev_bys.len() as u64 != self.slot.min(PIPELINE) {
            return Err(format!("{} winners before slot {}, not {}", self.prev_bys.len(), self.slot, self.slot.min(PIPELINE)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::blob::Commitment;
    use crate::core::types::{CmdId, Command};

    fn e(seq: u64, by: NodeId, at: u64, items: Vec<Item>) -> Entry {
        let cmds = vec![Command { id: CmdId { node: 1, inc: 1, seq }, key: Some(format!("k{seq}")), text: format!("e{seq}"), items }];
        Entry { at, by, cmds }
    }

    #[test]
    fn advancing_in_steps_equals_advancing_at_once() {
        let item = |n: u8| Item::new(Commitment([n; 32]));
        let entries: Vec<Entry> = (0..20).map(|s| e(s, (s % 3) as NodeId, [5, 3, 9][s as usize % 3] * s, if s % 4 == 0 { vec![item(s as u8)] } else { vec![] })).collect();
        let left_out = item(8).c;
        let once = Base::default().advance(&entries, |c| *c == left_out);
        let steps = Base::default().advance(&entries[..7], |_| false).advance(&entries[7..], |c| *c == left_out);
        assert_eq!(once, steps);
        assert_eq!((once.slot, once.index), (20, 20));
        assert_eq!(once.time, entries.iter().map(|e| e.at).max().unwrap());
        assert_eq!(once.prev_bys, entries[12..].iter().map(|e| e.by).collect::<Vec<_>>());
        assert_eq!(once.items.len(), 4, "five named, one left out");
        assert!(once.recent.key("k3").is_some() && once.recent.contains(CmdId { node: 1, inc: 1, seq: 19 }));
        assert_eq!(once.check(), Ok(()));
        // As JSON and back.
        let json = serde_json::to_string(&once).unwrap();
        assert_eq!(serde_json::from_str::<Base>(&json).unwrap(), once);
        // A short log keeps fewer winners; a damaged count is refused.
        let short = Base::default().advance(&entries[..3], |_| false);
        assert_eq!((short.prev_bys.len(), short.check()), (3, Ok(())));
        let bad = Base { prev_bys: vec![0], ..short };
        assert!(bad.check().is_err());
        assert!(Base { format: 0, ..Base::default() }.check().is_err(), "an earlier design's base.json has no format");
    }
}
