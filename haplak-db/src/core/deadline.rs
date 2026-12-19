//! Deadlines (`#[deadline]` fields): which node runs one, and when it tries again.
//!
//! Every node sees a deadline fall due, in its own copy of the row, so no node owns one. Each
//! row's key puts the nodes in an order, the same everywhere; nodes that aren't functioning
//! are passed over, the first tries at once, and each after it [`TURN_MS`] later, if the row
//! is still due. Two trying at once is harmless: both read the row, so one of their
//! transactions conflicts, runs again, and finds nothing to do.
//!
//! Pure: no IO, clocks or threads (`now` is milliseconds since anything).

use super::envelope::TableId;
use super::key::Key;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// How long each node in a row's order waits for the one before it.
pub const TURN_MS: u64 = 5_000;
/// The gap before the second attempt at a deadline whose handler failed: it doubles with each
/// failure, up to [`RETRY_MOST_MS`].
pub const RETRY_MS: u64 = 1_000;
pub const RETRY_MOST_MS: u64 = 3_600_000;

/// How many functioning nodes come before node `me` in the order for row `key` of `model`.
pub fn turn(model: TableId, key: &Key, functioning: &[u16], me: u16) -> u64 {
    let place = |node: u16| {
        let mut h = Sha256::new();
        h.update(model.to_be_bytes());
        h.update(&key.0);
        h.update(node.to_be_bytes());
        h.finalize()
    };
    let mine = (place(me), me);
    functioning.iter().filter(|&&n| n != me && (place(n), n) < mine).count() as u64
}

/// A due row that this node hasn't run: it is another's turn, or its handler has failed here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The deadline's key: if the row's has changed, this is out of date.
    deadline: Key,
    since: u64,
    /// How often its handler has failed here, and what the last failure said.
    pub attempts: u32,
    pub error: String,
    /// Not before then.
    retry_at: u64,
}

/// The due rows of one `#[deadline]`, as one node knows them.
#[derive(Clone, Debug, Default)]
pub struct Due {
    rows: BTreeMap<Key, Waiting>,
}

impl Due {
    /// How many are known.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Takes in what the index has due at `now`: its first entries, as `(deadline, row)`, and
    /// whether they are `all` of them. Rows that are no longer due are forgotten.
    pub fn seen(&mut self, entries: &[(Key, Key)], all: bool, now: u64) {
        let due: BTreeMap<&Key, &Key> = entries.iter().map(|(deadline, row)| (row, deadline)).collect();
        let last = entries.last().map(|(deadline, _)| deadline);
        self.rows.retain(|row, w| match due.get(row) {
            Some(deadline) => **deadline == w.deadline,
            // Past the last entry read, it may still be due.
            None => !all && last.is_some_and(|last| w.deadline >= *last),
        });
        for (deadline, row) in entries {
            self.rows.entry(row.clone()).or_insert_with(|| Waiting { deadline: deadline.clone(), since: now, attempts: 0, error: String::new(), retry_at: 0 });
        }
    }

    /// When this node may run `row`, with `turn` nodes before it.
    fn ready_at(w: &Waiting, turn: u64) -> u64 {
        w.since.saturating_add(turn * TURN_MS).max(w.retry_at)
    }

    /// The rows to run at `now`, those due first first; `turn` gives how many nodes come
    /// before this one in a row's order.
    pub fn ready(&self, now: u64, turn: impl Fn(&Key) -> u64) -> Vec<Key> {
        let mut ready: Vec<(&Key, &Key)> = self.rows.iter().filter(|(row, w)| Self::ready_at(w, turn(row)) <= now).map(|(row, w)| (&w.deadline, row)).collect();
        ready.sort();
        ready.into_iter().map(|(_, row)| row.clone()).collect()
    }

    /// When the next row is ready, if any is waiting.
    pub fn next(&self, turn: impl Fn(&Key) -> u64) -> Option<u64> {
        self.rows.iter().map(|(row, w)| Self::ready_at(w, turn(row))).min()
    }

    /// The row was run, here or elsewhere.
    pub fn done(&mut self, row: &Key) {
        self.rows.remove(row);
    }

    /// Its handler failed: how often it now has.
    pub fn failed(&mut self, row: &Key, error: String, now: u64) -> u32 {
        let Some(w) = self.rows.get_mut(row) else { return 0 };
        w.attempts += 1;
        w.error = error;
        let gap = RETRY_MS.checked_shl(w.attempts - 1).unwrap_or(RETRY_MOST_MS).min(RETRY_MOST_MS);
        w.retry_at = now.saturating_add(gap);
        w.attempts
    }

    /// Its transaction couldn't be decided (no majority, say), or kept conflicting: nothing
    /// is wrong with the handler, so it isn't a failure.
    pub fn undecided(&mut self, row: &Key, now: u64) {
        if let Some(w) = self.rows.get_mut(row) {
            w.retry_at = now.saturating_add(RETRY_MS);
        }
    }

    /// The rows whose handler has failed here.
    pub fn failing(&self) -> impl Iterator<Item = (&Key, &Waiting)> {
        self.rows.iter().filter(|(_, w)| w.attempts > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::key::ToKey;

    fn entries(rows: &[(u64, u32)]) -> Vec<(Key, Key)> {
        rows.iter().map(|(at, row)| (at.to_key(), row.to_key())).collect()
    }
    fn k(row: u32) -> Key {
        row.to_key()
    }
    const FIRST: fn(&Key) -> u64 = |_| 0;

    #[test]
    fn every_node_has_its_own_turn_and_dead_ones_are_passed_over() {
        let mut firsts = [0u32; 3];
        for row in 0..300u32 {
            let turns: Vec<u64> = (0..3).map(|n| turn(1, &k(row), &[0, 1, 2], n)).collect();
            let mut sorted = turns.clone();
            sorted.sort();
            assert_eq!(sorted, [0, 1, 2]);
            firsts[turns.iter().position(|t| *t == 0).unwrap()] += 1;
            // With the first gone, the second's turn is at once.
            let first = turns.iter().position(|t| *t == 0).unwrap() as u16;
            let left: Vec<u16> = (0..3).filter(|n| *n != first).collect();
            let second = turns.iter().position(|t| *t == 1).unwrap() as u16;
            assert_eq!(turn(1, &k(row), &left, second), 0);
        }
        assert!(firsts.iter().all(|n| *n > 60), "shared out: {firsts:?}");
        assert_eq!(turn(1, &k(1), &[], 2), 0, "a node alone");
    }

    #[test]
    fn a_row_waits_for_its_turn_then_for_its_retries() {
        let mut d = Due::default();
        d.seen(&entries(&[(5, 1), (6, 2)]), true, 100);
        assert_eq!(d.ready(100, FIRST), [k(1), k(2)]);
        assert!(d.ready(100, |_| 1).is_empty());
        assert_eq!(d.next(|_| 1), Some(100 + TURN_MS));
        assert_eq!(d.ready(100 + TURN_MS, |_| 1), [k(1), k(2)]);

        assert_eq!(d.failed(&k(1), "no".into(), 100), 1);
        assert_eq!(d.ready(100, FIRST), [k(2)], "one that fails doesn't hold up the next");
        assert_eq!(d.ready(100 + RETRY_MS, FIRST), [k(1), k(2)]);
        assert_eq!(d.failed(&k(1), "no".into(), 2_000), 2);
        assert_eq!(d.ready(2_000 + 2 * RETRY_MS - 1, FIRST), [k(2)]);
        for _ in 0..70 {
            d.failed(&k(1), "still no".into(), 0);
        }
        assert_eq!(d.ready(RETRY_MOST_MS, FIRST).len(), 2, "an hour apart at most");
        let failing: Vec<_> = d.failing().map(|(row, w)| (row.clone(), w.attempts, w.error.as_str())).collect();
        assert_eq!(failing, [(k(1), 72, "still no")]);

        d.undecided(&k(2), 5_000);
        assert_eq!(d.failing().count(), 1, "undecided isn't failed");
        assert!(!d.ready(5_000, FIRST).contains(&k(2)));
    }

    #[test]
    fn rows_no_longer_due_are_forgotten() {
        let mut d = Due::default();
        d.seen(&entries(&[(5, 1), (6, 2), (7, 3)]), true, 100);
        d.failed(&k(1), "no".into(), 100);
        d.failed(&k(2), "no".into(), 100);
        // Row 1 was given another deadline, also past: it starts again.
        d.seen(&entries(&[(6, 1), (6, 2)]), false, 200);
        assert_eq!(d.failing().count(), 1);
        assert_eq!(d.len(), 3, "row 3 is past what was read");
        d.seen(&entries(&[(6, 2)]), true, 200);
        assert_eq!(d.len(), 1);
        d.done(&k(2));
        assert!(d.is_empty());
        d.seen(&[], true, 300);
        assert!(d.next(FIRST).is_none());
    }
}
