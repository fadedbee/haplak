//! The decided log.  Decided entries are never replaced; the oldest may be
//! dropped once the application's state covers them (see [`super::base`]),
//! leaving a [`Base`] that says what they left behind.
//!
//! Each slot holds one entry, a batch of commands.  Commands are also
//! numbered globally, in log order, by their *index*; the log knows the
//! index of the first command of every entry it holds.
//!
//! Each slot also has an *effective time*: the larger of its stamp and the
//! slot before's effective time, so it never goes back, and, depending only
//! on the log, it is the same on every node and on replay.
//!
//! Slots keep their numbers across a base: methods take slot numbers, and
//! answer `None` (or nothing) for a slot below the base.

use super::base::Base;
use super::blob::Commitment;
use super::types::{Entry, NodeId, Slot};

/// The decided log: every slot from [`first`](Log::first) (the compaction
/// base) to [`len`](Log::len).  Only those from [`hot`](Log::hot) on are
/// held in memory; the *cold* slots between are on disk only (the runtime
/// reads them, never the core), so memory is bounded however long the
/// retained log grows.  `hot` moves on as the runtime closes log segments
/// ([`cool`](Log::cool)).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Log {
    /// What the dropped slots left behind; `base.slot` is the first slot.
    base: Base,
    /// The base at the first slot held in memory (`base` itself unless the
    /// log has cooled): what the slots below it left behind.
    hot: Base,
    /// The entries held, from `hot.slot`.
    entries: Vec<Entry>,
    /// For each entry, which of its commands were not applied because they
    /// repeated an earlier one (decided from the log prefix, so the same on
    /// every node, and kept so replay agrees); empty when none were.
    dups: Vec<Vec<bool>>,
    /// Index of the first command of each entry.
    starts: Vec<u64>,
    /// Index the next command will get.
    next_index: u64,
    /// The effective time of each entry, in ms since the Unix epoch.
    times: Vec<u64>,
}

impl Log {
    /// `entries` come with their duplicate flags (an empty vector means none).
    pub fn new(entries: Vec<(Entry, Vec<bool>)>) -> Self {
        let mut log = Log::default();
        for (e, d) in entries {
            log.push(e, d);
        }
        log
    }

    /// A log of entries none of whose commands repeat earlier ones.
    pub fn from_entries(entries: Vec<Entry>) -> Self {
        Log::new(entries.into_iter().map(|e| (e, Vec::new())).collect())
    }

    /// An empty log starting at `base`.
    pub fn with_base(base: Base) -> Self {
        Log::with_bases(base.clone(), base)
    }

    /// An empty log starting at `base`, whose slots below `hot.slot` are
    /// cold (on disk only); `hot` is the base at that slot.
    pub fn with_bases(base: Base, hot: Base) -> Self {
        assert!(hot.slot >= base.slot, "the hot window ({}) starts below the base ({})", hot.slot, base.slot);
        Log { next_index: hot.index, base, hot, ..Log::default() }
    }

    /// What the dropped slots left behind.
    pub fn base(&self) -> &Base {
        &self.base
    }

    /// The first slot (0 unless compacted).
    pub fn first(&self) -> Slot {
        self.base.slot
    }

    /// The first slot held in memory: slots from [`first`](Self::first) up
    /// to it are cold.
    pub fn hot(&self) -> Slot {
        self.hot.slot
    }

    /// The base at [`hot`](Self::hot): what every slot below it left behind.
    pub fn hot_base(&self) -> &Base {
        &self.hot
    }

    /// One past the last decided slot.
    pub fn len(&self) -> Slot {
        self.hot.slot + self.entries.len() as Slot
    }

    /// Whether no slot has ever been decided.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Where `slot` is in the vectors, if held.
    fn at(&self, slot: Slot) -> Option<usize> {
        let i = usize::try_from(slot.checked_sub(self.hot.slot)?).ok()?;
        (i < self.entries.len()).then_some(i)
    }

    /// The index the next decided command will get.
    pub fn next_index(&self) -> u64 {
        self.next_index
    }

    /// Index of the first command of `slot`, for `hot <= slot <= len`.
    pub fn index_of(&self, slot: Slot) -> Option<u64> {
        if slot == self.len() {
            return Some(self.next_index);
        }
        self.at(slot).map(|i| self.starts[i])
    }

    /// Every entry held in memory, from [`hot`](Self::hot).
    pub fn held(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, slot: Slot) -> Option<&Entry> {
        self.at(slot).map(|i| &self.entries[i])
    }

    /// For each command of `slot`, whether it was not applied because it
    /// repeated an earlier one.  Empty for a slot not held (cold ones too).
    pub fn flags(&self, slot: Slot) -> Vec<bool> {
        let Some(i) = self.at(slot) else { return Vec::new() };
        let stored = &self.dups[i];
        (0..self.entries[i].cmds.len()).map(|k| stored.get(k).copied().unwrap_or(false)).collect()
    }

    /// The effective time of a slot held, in ms since the Unix epoch: the
    /// largest stamp of it and every slot before it.  Known for the slot
    /// just below [`hot`](Self::hot) too.
    pub fn time_of(&self, slot: Slot) -> Option<u64> {
        match self.at(slot) {
            Some(i) => Some(self.times[i]),
            None => (slot + 1 == self.hot.slot).then_some(self.hot.time),
        }
    }

    /// The `by` of a decided slot: held, or one of the last
    /// [`PIPELINE`](super::types::PIPELINE) below [`hot`](Self::hot).
    pub fn by(&self, slot: Slot) -> Option<NodeId> {
        if let Some(e) = self.get(slot) {
            return Some(e.by);
        }
        let back = usize::try_from(self.hot.slot.checked_sub(slot)?).ok()?;
        let bys = &self.hot.prev_bys;
        bys.len().checked_sub(back).map(|i| bys[i])
    }

    /// Entries `start..end`, clamped to those held.
    pub fn range(&self, start: Slot, end: Slot) -> &[Entry] {
        let (first, len) = (self.hot(), self.len());
        let (s, e) = ((start.clamp(first, len) - first) as usize, (end.clamp(first, len) - first) as usize);
        &self.entries[s..e.max(s)]
    }

    /// Appends an entry with its duplicate flags (one per command, or empty
    /// for none); they are kept only when some flag is set.
    pub fn push(&mut self, e: Entry, dups: Vec<bool>) {
        self.starts.push(self.next_index);
        self.next_index += e.cmds.len() as u64;
        self.dups.push(if dups.iter().any(|d| *d) { dups } else { Vec::new() });
        self.times.push(e.at.max(self.times.last().copied().unwrap_or(self.hot.time)));
        self.entries.push(e);
    }

    /// The base this log would have if every slot below `slot` were dropped
    /// (`hot <= slot <= len`: the runtime works out a base among the cold
    /// slots from disk), leaving out the items `left_out` names.
    pub fn base_at(&self, slot: Slot, left_out: impl Fn(&Commitment) -> bool) -> Base {
        assert!(slot >= self.hot() && slot <= self.len(), "slot {slot} is outside {}..={}", self.hot(), self.len());
        self.hot.advance(self.range(self.hot(), slot), left_out)
    }

    /// Drops the entries held below `slot` from memory (`slot <= len`):
    /// they become cold, still part of the log, but on disk only.  Nothing
    /// below the hot window is held, so cooling there does nothing: a
    /// compaction can move the window into a segment that is still open, and
    /// the runtime cools from that segment's first slot when it closes.
    pub fn cool(&mut self, slot: Slot, left_out: impl Fn(&Commitment) -> bool) {
        if slot <= self.hot() {
            return;
        }
        let hot = self.base_at(slot, left_out);
        self.drop_held(hot);
    }

    /// Drops the entries held below `hot.slot`, which is the base there.
    fn drop_held(&mut self, hot: Base) {
        let k = (hot.slot - self.hot()) as usize;
        debug_assert_eq!(self.starts.get(k).copied().unwrap_or(self.next_index), hot.index, "the base's index matches the log's");
        self.entries.drain(..k);
        self.dups.drain(..k);
        self.starts.drain(..k);
        self.times.drain(..k);
        self.hot = hot;
    }

    /// Drops every slot below `base.slot`, which must be the log's base at
    /// that slot (or a base handed over with a snapshot, when the log holds
    /// nothing from there on).
    pub fn compact(&mut self, base: Base) {
        if base.slot >= self.len() {
            *self = Log::with_base(base);
            return;
        }
        assert!(base.slot >= self.first(), "a base at {} is below the log's, {}", base.slot, self.first());
        if base.slot >= self.hot() {
            self.drop_held(base.clone());
        }
        self.base = base;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{CmdId, Command};

    fn e(seq: u64, by: NodeId, n: usize) -> Entry {
        let cmds = (0..n as u64)
            .map(|k| Command { id: CmdId { node: 0, inc: 1, seq: seq * 10 + k }, key: None, text: format!("e{seq}.{k}"), items: Vec::new() })
            .collect();
        Entry { at: 0, by, cmds }
    }

    #[test]
    fn effective_time_never_goes_back() {
        let at = |seq, at| Entry { at, ..e(seq, 0, 1) };
        let log = Log::from_entries(vec![at(0, 1_000), at(1, 3_000), at(2, 2_000), at(3, 0), at(4, 5_000)]);
        let times: Vec<Option<u64>> = (0..6).map(|s| log.time_of(s)).collect();
        assert_eq!(times, [Some(1_000), Some(3_000), Some(3_000), Some(3_000), Some(5_000), None]);
    }

    #[test]
    fn appends_and_tracks_indexes() {
        let mut log = Log::from_entries((0..10).map(|i| e(i, (i % 3) as NodeId, 2)).collect());
        assert_eq!(log.len(), 10);
        assert_eq!(log.index_of(3), Some(6));
        assert_eq!(log.index_of(10), Some(20));
        assert_eq!(log.index_of(11), None);
        assert_eq!(log.get(0).unwrap().cmds[0].text, "e0.0");
        assert_eq!(log.by(4), Some(1));
        assert_eq!(log.by(10), None);
        assert_eq!(log.range(8, 20).len(), 2);
        assert_eq!(log.range(12, 20).len(), 0);
        log.push(e(10, 0, 3), vec![false, true, false]);
        assert_eq!((log.index_of(10), log.next_index()), (Some(20), 23));
        assert_eq!(log.flags(10), [false, true, false]);
        assert_eq!(log.flags(9), [false, false], "none: one false per command");
        assert_eq!(log.flags(11), [] as [bool; 0]);
    }

    #[test]
    fn answers_across_a_base_as_before_it() {
        let full = Log::new((0..30).map(|i| (Entry { at: 100 * (i % 7), ..e(i, (i % 3) as NodeId, 2) }, if i == 4 { vec![true, false] } else { vec![] })).collect());
        let mut log = full.clone();
        let base = log.base_at(20, |_| false);
        log.compact(base.clone());
        assert_eq!((log.first(), log.len(), log.next_index(), log.held().len()), (20, 30, 60, 10));
        for s in 0..=31 {
            assert_eq!(log.get(s), if s >= 20 { full.get(s) } else { None }, "slot {s}");
            assert_eq!(log.index_of(s), if s >= 20 { full.index_of(s) } else { None }, "slot {s}");
            assert_eq!(log.time_of(s), if s >= 19 { full.time_of(s) } else { None }, "slot {s}");
            assert_eq!(log.by(s), if s >= 12 { full.by(s) } else { None }, "slot {s}");
            assert_eq!(log.flags(s), if s >= 20 { full.flags(s) } else { vec![] }, "slot {s}");
        }
        assert_eq!(log.range(0, 25).len(), 5);
        assert_eq!(log.range(25, 99), full.range(25, 99));
        // Appending carries on: indexes, and effective times from the base's.
        let mut a = full.clone();
        let late = Entry { at: 1, ..e(30, 1, 1) };
        a.push(late.clone(), vec![]);
        log.push(late, vec![]);
        assert_eq!((log.index_of(30), log.time_of(30)), (a.index_of(30), a.time_of(30)));
        // Compacting again, and to the end; a log started from a base answers the same.
        log.compact(log.base_at(31, |_| false));
        assert_eq!((log.first(), log.len(), log.time_of(30), log.by(30)), (31, 31, a.time_of(30), Some(1)));
        assert_eq!(Log::with_base(log.base().clone()), log);
        assert_eq!(log.base(), &a.base_at(31, |_| false));
    }

    #[test]
    fn cooling_below_the_hot_window_does_nothing() {
        // A compaction moved the hot window to 20, inside the open segment (from 0); when that
        // segment closes, the runtime cools from its first slot, 0. (The million-row
        // benchmark stopped here: "slot 0 is outside 20..=30".)
        let mut log = Log::from_entries((0..30).map(|i| e(i, 0, 1)).collect());
        log.compact(log.base_at(20, |_| false));
        let before = log.clone();
        log.cool(0, |_| false);
        log.cool(20, |_| false);
        assert_eq!(log, before);
        // Above the window it still cools.
        log.cool(25, |_| false);
        assert_eq!((log.first(), log.hot(), log.held().len(), log.get(27)), (20, 25, 5, before.get(27)));
    }
}
