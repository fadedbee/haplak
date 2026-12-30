//! What a watcher wants to hear of, and whether a change is that.
//!
//! A [`Filter`] is a part of a model, or a number kept for one. A watch names one; a watched
//! read ([`super::txn::RawTx::watching`]) gives one for each thing it read, so that whatever
//! could change its answer is a change one of them matches. (The reverse isn't promised: a
//! filter may match a change that leaves the answer as it was.)
//!
//! Pure: no IO, clocks or threads.

use super::amount::Amount;
use super::apply::Change;
use super::envelope::{End, EntryRange, IndexKey, KeyRange, TableId};
use super::key::Key;
use super::store::Row;
use std::collections::{BTreeMap, BTreeSet};

/// The most separate things one watcher watches: past this, it watches the whole of each model
/// they are parts of.
pub const MOST_WANTS: usize = 1_000;

/// Part of a model, or a number kept for one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Filter {
    /// Rows whose primary key is in the range.
    Rows(KeyRange),
    /// Rows whose entry in this secondary index is in the range, before or after the change.
    Index(String, EntryRange),
    /// Rows any of these want (a query's ranges, one for each value of an `IN`).
    Any(Vec<Filter>),
    /// How many rows there are, or how many have this key of this index.
    Count(Option<IndexKey>),
    /// A sum's total, or (with the index that groups it) the totals of the groups in a range.
    Sum { sum: String, groups: Option<(String, KeyRange)> },
}

impl Filter {
    pub fn matches(&self, change: &Change) -> bool {
        let (old, new) = (change.old.as_ref(), change.new.as_ref());
        match self {
            Filter::Rows(_) | Filter::Index(..) => old.into_iter().chain(new).any(|r| self.holds(&change.key, r)),
            Filter::Any(filters) => filters.iter().any(|f| f.matches(change)),
            Filter::Count(_) => old.is_some_and(|r| self.holds(&change.key, r)) != new.is_some_and(|r| self.holds(&change.key, r)),
            Filter::Sum { sum, groups: None } => value(old, sum) != value(new, sum),
            Filter::Sum { sum, groups: Some((by, range)) } => !groups_moved(change, sum, by, range).is_empty(),
        }
    }

    /// Whether it wants row `row`, with primary key `key`, as it is.
    pub fn holds(&self, key: &Key, row: &Row) -> bool {
        match self {
            Filter::Rows(range) => range.contains(key),
            Filter::Index(index, range) => row.indexes.iter().any(|ik| ik.index == *index && range.contains(&ik.key, key)),
            Filter::Any(filters) => filters.iter().any(|f| f.holds(key, row)),
            Filter::Count(of) => of.as_ref().is_none_or(|ik| row.indexes.contains(ik)),
            Filter::Sum { sum, .. } => row.sums.contains_key(sum),
        }
    }
}

/// A row's value for sum `sum` (0 for no row).
fn value(row: Option<&Row>, sum: &str) -> Amount {
    row.and_then(|r| r.sums.get(sum)).copied().unwrap_or_default()
}

/// The groups of sum `sum`, grouped by index `by`, with keys in `range`, whose totals `change`
/// moves: what its row adds to each differs, before and after.
pub fn groups_moved(change: &Change, sum: &str, by: &str, range: &KeyRange) -> Vec<Key> {
    let mut moved: BTreeMap<&Key, Amount> = BTreeMap::new();
    for (row, off) in [(change.old.as_ref(), true), (change.new.as_ref(), false)] {
        let v = value(row, sum);
        for ik in row.iter().flat_map(|r| &r.indexes).filter(|ik| ik.index == by && range.contains(&ik.key)) {
            *moved.entry(&ik.key).or_default() += if off { -v } else { v };
        }
    }
    moved.into_iter().filter(|(_, v)| !v.is_zero()).map(|(k, _)| k.clone()).collect()
}

/// A sum whose totals a view shows: a model's, grouped by one of its indexes.
#[derive(Clone, Copy, Debug)]
pub struct Totals {
    pub model: TableId,
    pub sum: &'static str,
    pub by: &'static str,
}

/// The keys of the rows of a view, of model `of`'s rows in `range` with `totals`, that `changes`
/// may have changed: each once, in key order.
pub fn view_keys(changes: &[Change], of: TableId, range: &KeyRange, totals: &[Totals]) -> Vec<Key> {
    let mut keys = BTreeSet::new();
    for c in changes {
        if c.model == of && range.contains(&c.key) {
            keys.insert(c.key.clone());
        }
        for t in totals.iter().filter(|t| t.model == c.model) {
            keys.extend(groups_moved(c, t.sum, t.by, range));
        }
    }
    keys.into_iter().collect()
}

/// What of a range a limited scan depends on: from the end it read to the last row it found, as
/// a row past that couldn't have come into it; or all of it, if there were fewer than `limit`.
pub fn rows_read(range: &KeyRange, end: End, limit: usize, found: usize, last: Option<&Key>) -> KeyRange {
    match last {
        Some(k) if found >= limit => match end {
            End::First => range.through_key(k),
            End::Last => range.from_key(k),
        },
        _ => range.clone(),
    }
}

/// As [`rows_read`], of an index's entries.
pub fn entries_read(range: &EntryRange, end: End, limit: usize, found: usize, last: Option<(&Key, &Key)>) -> EntryRange {
    match last {
        Some((k, pk)) if found >= limit => match end {
            End::First => range.through_entry(k, pk),
            End::Last => range.from_entry(k, pk),
        },
        _ => range.clone(),
    }
}

/// Everything one watcher wants, by model, each once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wants(BTreeMap<TableId, BTreeSet<Filter>>);

impl Wants {
    pub fn add(&mut self, model: TableId, filter: Filter) {
        self.0.entry(model).or_default().insert(filter);
    }

    /// Adds all of `more`; and if that's more than [`MOST_WANTS`], wants the whole of each
    /// model instead.
    pub fn extend(&mut self, more: Wants) {
        for (model, filters) in more.0 {
            self.0.entry(model).or_default().extend(filters);
        }
        if self.len() > MOST_WANTS {
            for filters in self.0.values_mut() {
                *filters = [Filter::Rows(KeyRange::all())].into();
            }
        }
    }

    pub fn len(&self) -> usize {
        self.0.values().map(BTreeSet::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn matches(&self, change: &Change) -> bool {
        self.0.get(&change.model).is_some_and(|filters| filters.iter().any(|f| f.matches(change)))
    }
}

impl From<(TableId, Filter)> for Wants {
    fn from((model, filter): (TableId, Filter)) -> Wants {
        Wants(BTreeMap::from([(model, BTreeSet::from([filter]))]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::envelope::Value;
    use crate::pure::key::ToKey;

    fn row(product: u32, n: i64) -> Row {
        let sums = BTreeMap::from([("n".to_string(), Amount::from(n))]);
        Row { version: 0, model_version: 1, value: Value::Json("{}".into()), indexes: vec![IndexKey { index: "product".into(), key: product.to_key() }], sums }
    }

    fn change(old: Option<Row>, new: Option<Row>) -> Change {
        Change { model: 2, key: 9u32.to_key(), old, new }
    }

    const HELD: Totals = Totals { model: 2, sum: "n", by: "product" };

    #[test]
    fn a_view_s_keys_are_those_whose_row_or_total_moved_each_once() {
        let keys = |changes: &[Change]| view_keys(changes, 1, &KeyRange::all(), &[HELD]);
        let (a, b) = (3u32.to_key(), 7u32.to_key());
        assert_eq!(keys(&[change(None, Some(row(3, 2))), change(None, Some(row(3, 1)))]), std::slice::from_ref(&a), "two lines of one product");
        assert_eq!(keys(&[change(Some(row(7, 2)), Some(row(3, 2)))]), [a.clone(), b], "moved from one to the other");
        assert!(keys(&[change(Some(row(3, 2)), Some(row(3, 2)))]).is_empty(), "the total is as it was");
        assert!(keys(&[change(None, Some(row(3, 0)))]).is_empty(), "and so with a line of none");
        let product = Change { model: 1, ..change(None, Some(row(0, 0))) };
        assert_eq!(keys(&[product, change(None, Some(row(3, 1)))]), [a, 9u32.to_key()], "the view's own row too, in key order");
        let only = view_keys(&[change(Some(row(7, 2)), Some(row(3, 2)))], 1, &KeyRange::only(&7u32.to_key()), &[HELD]);
        assert_eq!(only, [7u32.to_key()], "none outside the range");
    }

    #[test]
    fn numbers_are_watched_as_numbers() {
        let count = Filter::Count(Some(IndexKey { index: "product".into(), key: 3u32.to_key() }));
        assert!(count.matches(&change(None, Some(row(3, 1)))));
        assert!(!count.matches(&change(Some(row(3, 1)), Some(row(3, 2)))), "as many as there were");
        assert!(!count.matches(&change(None, Some(row(7, 1)))));
        let total = Filter::Sum { sum: "n".into(), groups: None };
        assert!(total.matches(&change(Some(row(3, 1)), Some(row(3, 2)))));
        assert!(!total.matches(&change(Some(row(3, 1)), Some(row(7, 1)))));
    }

    #[test]
    fn too_many_things_become_whole_models() {
        let mut wants = Wants::default();
        for i in 0..MOST_WANTS as u32 {
            wants.extend((1, Filter::Rows(KeyRange::only(&i.to_key()))).into());
        }
        assert_eq!(wants.len(), MOST_WANTS);
        assert!(!wants.matches(&Change { model: 1, key: 5_000u32.to_key(), old: None, new: Some(row(1, 1)) }));
        wants.extend((2, Filter::Count(None)).into());
        assert_eq!(wants.len(), 2);
        assert!(wants.matches(&Change { model: 1, key: 5_000u32.to_key(), old: None, new: Some(row(1, 1)) }));
    }
}
