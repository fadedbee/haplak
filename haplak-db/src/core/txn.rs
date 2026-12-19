//! A read-write transaction as it runs on the submitting node: reads come from a
//! [`Snapshot`] with the transaction's own writes layered on top, every read is recorded,
//! and the result is an [`Envelope`] for the log.
//!
//! Write operations record the reads they depend on, so concurrent writes to one key are
//! always caught:
//!
//! | Operation | Records | Fails here if | Fails at apply (everywhere) if |
//! |---|---|---|---|
//! | `insert` | a read: "absent" | the row exists | the row now exists |
//! | `update` | a read of the row's version | there is no row | the row changed or went |
//! | `upsert` | a read of the row's version (it returns the old row) | never | the row changed |
//! | `put` | nothing: a blind write, the last writer wins | never | never (on this key) |
//! | `remove` | a read of the row's version | there is no row | the row changed or went |
//!
//! A key's read is recorded once, the first time it is read from the snapshot; a key this
//! transaction has already written is read from its own writes, which records nothing.
//! Scans record the model (or index) and range, with the snapshot's `applied_index`; counts
//! record the number seen.
//!
//! This layer is byte-level: keys are [`Key`]s and values [`Value`]s. The typed API
//! (step 3 of the plan) is built on it.
//!
//! Pure: no IO, clocks or threads.

use super::envelope::{EntryRange, Envelope, IndexKey, KeyRange, Stamps, TableId, Read, Value, Write};
use super::key::Key;
use super::store::Snapshot;
use std::collections::{BTreeMap, BTreeSet};

/// A row as a transaction sees it: from the snapshot, or as this transaction wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowView {
    pub value: Value,
    pub indexes: Vec<IndexKey>,
    /// The model version it was written as (0: unknown, or written by this transaction).
    pub model_version: u32,
}

/// Why an operation refused, on the submitting node (nothing is submitted).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RawTxError {
    /// `insert` found a row.
    Exists { model: TableId, key: Key },
    /// `update` or `remove` found no row (`Tx::delete` calls `remove`).
    NotFound { model: TableId, key: Key },
}

pub struct RawTx<'s, S: Snapshot> {
    snap: &'s S,
    reads: Vec<Read>,
    read_keys: BTreeSet<(TableId, Key)>,
    /// The writes so far, by key: `None` is a removal.
    writes: BTreeMap<(TableId, Key), Option<RowView>>,
    /// The model version each model's rows are written as (the typed layer sets it).
    versions: BTreeMap<TableId, u32>,
    /// The blobs each row written holds (commitments, as hex), as the typed layer
    /// declares them.
    items: BTreeMap<(TableId, Key), Vec<String>>,
    /// Where each row written has agreed times to fill in, likewise.
    stamps: BTreeMap<(TableId, Key), Stamps>,
}

impl<'s, S: Snapshot> RawTx<'s, S> {
    pub fn new(snap: &'s S) -> Self {
        RawTx { snap, reads: Vec::new(), read_keys: BTreeSet::new(), writes: BTreeMap::new(), versions: BTreeMap::new(), items: BTreeMap::new(), stamps: BTreeMap::new() }
    }

    /// Declares the blobs (commitments, as hex) the row last written under `key` holds: the
    /// write records them, so every node knows which blobs rows reference.
    pub fn declare_items(&mut self, model: TableId, key: Key, mut items: Vec<String>) {
        items.sort();
        items.dedup();
        self.items.insert((model, key), items);
    }

    /// Declares where the row last written under `key` has agreed times to fill in.
    pub fn declare_stamps(&mut self, model: TableId, key: Key, stamps: Stamps) {
        self.stamps.insert((model, key), stamps);
    }

    /// Rows of `model` written by this transaction are of model version `version`.
    pub fn model_version(&mut self, model: TableId, version: u32) {
        self.versions.insert(model, version);
    }

    /// The snapshot's `applied_index`: the position this transaction reads at.
    pub fn applied_index(&self) -> u64 {
        self.snap.applied_index()
    }

    pub fn get(&mut self, model: TableId, key: &Key) -> Option<RowView> {
        if let Some(w) = self.writes.get(&(model, key.clone())) {
            return w.clone();
        }
        let row = self.snap.get(model, key);
        if self.read_keys.insert((model, key.clone())) {
            self.reads.push(Read::Get { model, key: key.clone(), version: row.as_ref().map(|r| r.version) });
        }
        row.map(|r| RowView { value: r.value, indexes: r.indexes, model_version: r.model_version })
    }

    /// How many rows `model` has (or, with `of`, how many have that key of that index), as
    /// this transaction would leave them. Reads no row but those the transaction has written.
    ///
    /// Recorded as the number the snapshot has, which must still be right where the
    /// transaction commits. What the transaction's own writes add to it depends on what each
    /// row was before them (a `put` may add a row, or replace one), so that is recorded too.
    pub fn count(&mut self, model: TableId, of: Option<&IndexKey>) -> u64 {
        let seen = match of {
            None => self.snap.row_count(model),
            Some(ik) => self.snap.key_count(model, &ik.index, &ik.key),
        };
        self.reads.push(Read::Count { model, of: of.cloned(), seen });
        let mut n = seen;
        let counted = |indexes: &[IndexKey]| of.is_none_or(|ik| indexes.contains(ik));
        for ((m, key), w) in self.writes.iter().filter(|((m, _), _)| *m == model) {
            let before = self.snap.get(*m, key);
            if self.read_keys.insert((*m, key.clone())) {
                self.reads.push(Read::Get { model: *m, key: key.clone(), version: before.as_ref().map(|r| r.version) });
            }
            n += u64::from(w.as_ref().is_some_and(|w| counted(&w.indexes)));
            n = n.saturating_sub(u64::from(before.is_some_and(|b| counted(&b.indexes))));
        }
        n
    }

    /// Whether a row exists, as this transaction would leave it, without recording a read:
    /// for checks that the applier makes again, which shouldn't make the transaction
    /// conflict with every change to the row.
    pub fn exists_unrecorded(&self, model: TableId, key: &Key) -> bool {
        match self.writes.get(&(model, key.clone())) {
            Some(w) => w.is_some(),
            None => self.snap.get(model, key).is_some(),
        }
    }

    /// The rows this transaction writes (as it leaves them; not the ones it removes).
    pub fn written(&self) -> impl Iterator<Item = (TableId, &Key, &RowView)> {
        self.writes.iter().filter_map(|((m, k), w)| w.as_ref().map(|v| (*m, k, v)))
    }

    /// A model's rows in `range`, in key order, this transaction's writes included.
    pub fn scan(&mut self, model: TableId, range: &KeyRange) -> Vec<(Key, RowView)> {
        self.scan_first(model, range, usize::MAX)
    }

    /// The first `limit` of [`RawTx::scan`]'s rows, reading no more of the snapshot than
    /// that needs. It is recorded as a read of the whole `range`, as `scan` is, so a write
    /// anywhere in it conflicts: the rows after the first `limit` decided which those were.
    pub fn scan_first(&mut self, model: TableId, range: &KeyRange, limit: usize) -> Vec<(Key, RowView)> {
        self.reads.push(Read::Scan { model, index: None, range: range.clone(), since: self.snap.applied_index() });
        // This transaction's writes in the range may remove rows the snapshot gives, so ask
        // it for that many more.
        let own = self.writes.keys().filter(|(m, k)| *m == model && range.contains(k)).count();
        let mut rows: BTreeMap<Key, RowView> = self
            .snap
            .scan_first(model, range, limit.saturating_add(own))
            .into_iter()
            .map(|(k, r)| (k, RowView { value: r.value, indexes: r.indexes, model_version: r.model_version }))
            .collect();
        for ((m, k), w) in &self.writes {
            if *m == model && range.contains(k) {
                match w {
                    Some(v) => rows.insert(k.clone(), v.clone()),
                    None => rows.remove(k),
                };
            }
        }
        rows.into_iter().take(limit).collect()
    }

    /// The last `limit` of [`RawTx::scan`]'s rows, the last first, reading no more of the
    /// snapshot than that needs. Recorded as a read of the whole `range`, as `scan` is.
    pub fn scan_last(&mut self, model: TableId, range: &KeyRange, limit: usize) -> Vec<(Key, RowView)> {
        self.reads.push(Read::Scan { model, index: None, range: range.clone(), since: self.snap.applied_index() });
        let own = self.writes.keys().filter(|(m, k)| *m == model && range.contains(k)).count();
        let mut rows: BTreeMap<Key, RowView> = self
            .snap
            .scan_last(model, range, limit.saturating_add(own))
            .into_iter()
            .map(|(k, r)| (k, RowView { value: r.value, indexes: r.indexes, model_version: r.model_version }))
            .collect();
        for ((m, k), w) in &self.writes {
            if *m == model && range.contains(k) {
                match w {
                    Some(v) => rows.insert(k.clone(), v.clone()),
                    None => rows.remove(k),
                };
            }
        }
        rows.into_iter().rev().take(limit).collect()
    }

    /// How many of the snapshot's entries in `range` are of rows this transaction has written.
    /// A limited scan leaves them out (the rows' own entries are taken from the writes), so it
    /// asks the snapshot for that many more. A row may have several: one for each line of an
    /// order, say.
    fn entries_replaced(&self, model: TableId, index: &str, range: &EntryRange) -> usize {
        let written = self.writes.keys().filter(|(m, _)| *m == model);
        let before = written.filter_map(|(m, pk)| Some((pk, self.snap.get(*m, pk)?)));
        before.map(|(pk, row)| row.indexes.iter().filter(|ik| ik.index == index && range.contains(&ik.key, pk)).count()).sum()
    }

    /// The last `limit` of an index's entries in `range`, the last first. Recorded as a read of
    /// every key in `range`, as `index_scan` is.
    pub fn index_scan_last(&mut self, model: TableId, index: &str, range: &EntryRange, limit: usize) -> Vec<(Key, Key, RowView)> {
        self.reads.push(Read::Scan { model, index: Some(index.to_string()), range: range.keys().clone(), since: self.snap.applied_index() });
        let own = self.entries_replaced(model, index, range);
        let mut found: BTreeMap<(Key, Key), RowView> = BTreeMap::new();
        for (sk, pk) in self.snap.index_scan_last(model, index, range, limit.saturating_add(own)) {
            if !self.writes.contains_key(&(model, pk.clone()))
                && let Some(r) = self.snap.get(model, &pk)
            {
                found.insert((sk, pk), RowView { value: r.value, indexes: r.indexes, model_version: r.model_version });
            }
        }
        for ((m, pk), w) in &self.writes {
            if let (true, Some(v)) = (*m == model, w) {
                for ik in v.indexes.iter().filter(|ik| ik.index == index && range.contains(&ik.key, pk)) {
                    found.insert((ik.key.clone(), pk.clone()), v.clone());
                }
            }
        }
        found.into_iter().rev().take(limit).map(|((sk, pk), v)| (sk, pk, v)).collect()
    }

    /// The rows whose key in `index` lies in `range`, as `(secondary key, primary key,
    /// row)`, in that order, this transaction's writes included.
    pub fn index_scan(&mut self, model: TableId, index: &str, range: &KeyRange) -> Vec<(Key, Key, RowView)> {
        self.index_scan_first(model, index, &range.clone().into(), usize::MAX)
    }

    /// The first `limit` of an index's entries in `range`, in [`RawTx::index_scan`]'s order,
    /// reading only those rows from the snapshot. Recorded as a read of every key in `range`,
    /// as `index_scan` is.
    pub fn index_scan_first(&mut self, model: TableId, index: &str, range: &EntryRange, limit: usize) -> Vec<(Key, Key, RowView)> {
        self.reads.push(Read::Scan { model, index: Some(index.to_string()), range: range.keys().clone(), since: self.snap.applied_index() });
        let mine = |m: &TableId, k: &Key| *m == model && self.writes.contains_key(&(model, k.clone()));
        let own = self.entries_replaced(model, index, range);
        let mut found: BTreeMap<(Key, Key), RowView> = BTreeMap::new();
        for (sk, pk) in self.snap.index_scan_first(model, index, range, limit.saturating_add(own)) {
            // Rows this transaction wrote are taken from its writes, below.
            if !mine(&model, &pk)
                && let Some(r) = self.snap.get(model, &pk)
            {
                found.insert((sk, pk), RowView { value: r.value, indexes: r.indexes, model_version: r.model_version });
            }
        }
        for ((m, pk), w) in &self.writes {
            if let (true, Some(v)) = (*m == model, w) {
                for ik in v.indexes.iter().filter(|ik| ik.index == index && range.contains(&ik.key, pk)) {
                    found.insert((ik.key.clone(), pk.clone()), v.clone());
                }
            }
        }
        found.into_iter().take(limit).map(|((sk, pk), v)| (sk, pk, v)).collect()
    }

    pub fn insert(&mut self, model: TableId, key: Key, value: Value, indexes: Vec<IndexKey>) -> Result<(), RawTxError> {
        if self.get(model, &key).is_some() {
            return Err(RawTxError::Exists { model, key });
        }
        self.writes.insert((model, key), Some(RowView { value, indexes, model_version: 0 }));
        Ok(())
    }

    /// Replaces an existing row; returns the old one.
    pub fn update(&mut self, model: TableId, key: Key, value: Value, indexes: Vec<IndexKey>) -> Result<RowView, RawTxError> {
        let Some(old) = self.get(model, &key) else { return Err(RawTxError::NotFound { model, key }) };
        self.writes.insert((model, key), Some(RowView { value, indexes, model_version: 0 }));
        Ok(old)
    }

    /// Inserts or replaces a row; returns the old one, if any.
    pub fn upsert(&mut self, model: TableId, key: Key, value: Value, indexes: Vec<IndexKey>) -> Option<RowView> {
        let old = self.get(model, &key);
        self.writes.insert((model, key), Some(RowView { value, indexes, model_version: 0 }));
        old
    }

    /// Writes a row without reading it: the last writer wins.
    pub fn put(&mut self, model: TableId, key: Key, value: Value, indexes: Vec<IndexKey>) {
        self.writes.insert((model, key), Some(RowView { value, indexes, model_version: 0 }));
    }

    /// Removes an existing row; returns it.
    pub fn remove(&mut self, model: TableId, key: Key) -> Result<RowView, RawTxError> {
        let Some(old) = self.get(model, &key) else { return Err(RawTxError::NotFound { model, key }) };
        self.writes.insert((model, key), None);
        Ok(old)
    }

    /// The envelope to submit, or `None` if the transaction wrote nothing (it is then just a
    /// read at its snapshot, and is not submitted).
    pub fn finish(self) -> Option<Envelope> {
        if self.writes.is_empty() {
            return None;
        }
        let (mut items, mut stamps) = (self.items, self.stamps);
        let writes = self
            .writes
            .into_iter()
            .map(|((model, key), w)| match w {
                Some(RowView { value, indexes, .. }) => {
                    let id = (model, key.clone());
                    let (items, stamps) = (items.remove(&id).unwrap_or_default(), stamps.remove(&id).unwrap_or_default());
                    Write::Put { model, key, value, indexes, model_version: self.versions.get(&model).copied().unwrap_or(0), items, stamps }
                }
                None => Write::Remove { model, key },
            })
            .collect();
        Some(Envelope::new(self.reads, writes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::apply::{apply, Outcome};
    use crate::core::key::ToKey;
    use crate::core::memstore::MemStore;
    use crate::core::schema::Schema;

    const ITEM: TableId = 1;

    fn schema() -> Schema {
        Schema::new().model(ITEM, "Item", 1, &[("tag", false)])
    }

    fn v(s: &str) -> Value {
        Value::Json(s.into())
    }

    fn tag(t: &str) -> Vec<IndexKey> {
        vec![IndexKey { index: "tag".into(), key: t.to_key() }]
    }

    fn store_with(items: &[(u32, &str, &str)]) -> MemStore {
        let mut s = MemStore::with_schema(&schema());
        let empty = MemStore::default();
        let mut t = RawTx::new(&empty);
        for (k, val, tg) in items {
            t.put(ITEM, k.to_key(), v(val), tag(tg));
        }
        assert_eq!(apply(&mut s, 0, 0, &t.finish().unwrap()), Outcome::Committed);
        s
    }

    #[test]
    fn a_limited_scan_reads_the_first_rows_with_its_own_writes() {
        let s = store_with(&[(1, "a", "x"), (2, "b", "x"), (3, "c", "y"), (4, "d", "x"), (5, "e", "x")]);
        let mut t = RawTx::new(&s);
        t.remove(ITEM, 1u32.to_key()).unwrap();
        t.put(ITEM, 0u32.to_key(), v("z"), tag("x"));
        let keys = |rows: Vec<(Key, RowView)>| rows.into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        assert_eq!(keys(t.scan_first(ITEM, &KeyRange::all(), 3)), vec![0u32.to_key(), 2u32.to_key(), 3u32.to_key()]);
        let tagged: Vec<Key> = t.index_scan_first(ITEM, "tag", &KeyRange::only(&"x".to_key()).into(), 3).into_iter().map(|(_, pk, _)| pk).collect();
        assert_eq!(tagged, vec![0u32.to_key(), 2u32.to_key(), 4u32.to_key()]);
        // Each read covers its whole range, as a full scan's does.
        let env = t.finish().unwrap();
        assert!(env.reads.iter().any(|r| matches!(r, Read::Scan { index: None, range, .. } if *range == KeyRange::all())));
    }

    #[test]
    fn a_reverse_scan_reads_the_last_rows_with_its_own_writes() {
        let s = store_with(&[(1, "a", "x"), (2, "b", "x"), (3, "c", "y"), (4, "d", "x"), (5, "e", "x")]);
        let mut t = RawTx::new(&s);
        t.remove(ITEM, 5u32.to_key()).unwrap();
        t.put(ITEM, 9u32.to_key(), v("z"), tag("y"));
        let keys = |rows: Vec<(Key, RowView)>| rows.into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        assert_eq!(keys(t.scan_last(ITEM, &KeyRange::all(), 2)), vec![9u32.to_key(), 4u32.to_key()]);
        let below = KeyRange { from: None, to: Some(4u32.to_key()) };
        assert_eq!(keys(t.scan_last(ITEM, &below, 1)), vec![3u32.to_key()]);
        let tagged: Vec<(Key, Key)> = t.index_scan_last(ITEM, "tag", &KeyRange::all().into(), 3).into_iter().map(|(sk, pk, _)| (sk, pk)).collect();
        assert_eq!(tagged, vec![("y".to_key(), 9u32.to_key()), ("y".to_key(), 3u32.to_key()), ("x".to_key(), 4u32.to_key())]);
        let env = t.finish().unwrap();
        assert!(env.reads.iter().any(|r| matches!(r, Read::Scan { index: None, range, .. } if *range == KeyRange::all())), "the whole range is read");
    }

    #[test]
    fn a_count_includes_its_own_writes_and_conflicts_only_if_the_number_changes() {
        let mut s = store_with(&[(1, "a", "x"), (2, "b", "x"), (3, "c", "y")]);
        let x = IndexKey { index: "tag".into(), key: "x".to_key() };
        let mut t = RawTx::new(&s);
        assert_eq!((t.count(ITEM, None), t.count(ITEM, Some(&x))), (3, 2));
        t.put(ITEM, 9u32.to_key(), v("new"), tag("x"));
        t.put(ITEM, 3u32.to_key(), v("c2"), tag("x"));
        t.remove(ITEM, 1u32.to_key()).unwrap();
        assert_eq!((t.count(ITEM, None), t.count(ITEM, Some(&x))), (3, 3));
        let mine = t.finish().unwrap();

        // Updating a row changes no count, so a transaction that only counted still commits.
        let mut t = RawTx::new(&s);
        let n = t.count(ITEM, Some(&x));
        t.put(ITEM, 50u32.to_key(), v(&n.to_string()), vec![]);
        let counted = t.finish().unwrap();
        let put = |k: u32, val: &str, tg: &str| {
            let empty = MemStore::default();
            let mut t = RawTx::new(&empty);
            t.put(ITEM, k.to_key(), v(val), tag(tg));
            t.finish().unwrap()
        };
        assert_eq!(apply(&mut s, 1, 0, &put(2, "b2", "x")), Outcome::Committed);
        assert_eq!(apply(&mut s.clone(), 2, 0, &counted), Outcome::Committed);
        // Another row with that key is another number.
        let mut more = s.clone();
        assert_eq!(apply(&mut more, 2, 0, &put(8, "h", "x")), Outcome::Committed);
        assert!(matches!(apply(&mut more, 3, 0, &counted), Outcome::Conflict { read: Read::Count { seen: 2, .. } }));

        // The number is the same, but what was counted on top of it isn't: row 9 is there now
        // (and row 2 isn't), so the `put` adds no row.
        let mut t = RawTx::new(&s);
        t.remove(ITEM, 2u32.to_key()).unwrap();
        let gone = t.finish().unwrap();
        assert_eq!(apply(&mut s, 2, 0, &gone), Outcome::Committed);
        assert_eq!(apply(&mut s, 3, 0, &put(9, "i", "x")), Outcome::Committed);
        assert_eq!(Snapshot::row_count(&s, ITEM), 3);
        assert!(matches!(apply(&mut s, 4, 0, &mine), Outcome::Conflict { read: Read::Get { .. } }));
    }

    #[test]
    fn each_operation_records_the_read_it_depends_on() {
        let s = store_with(&[(1, "1", "a")]);
        let mut t = RawTx::new(&s);
        assert_eq!(t.insert(ITEM, 2u32.to_key(), v("2"), vec![]), Ok(()));
        assert!(matches!(t.insert(ITEM, 1u32.to_key(), v("x"), vec![]), Err(RawTxError::Exists { .. })));
        t.put(ITEM, 3u32.to_key(), v("3"), vec![]);
        let e = t.finish().unwrap();
        assert_eq!(
            e.reads,
            vec![
                Read::Get { model: ITEM, key: 2u32.to_key(), version: None },
                Read::Get { model: ITEM, key: 1u32.to_key(), version: Some(0) },
            ],
            "insert reads 'absent'; the failed insert's read stays (it was made); put reads nothing"
        );
        assert_eq!(e.writes.len(), 2);
    }

    #[test]
    fn own_writes_are_read_back_and_record_nothing() {
        let s = store_with(&[(1, "1", "a"), (2, "2", "b")]);
        let mut t = RawTx::new(&s);
        t.put(ITEM, 5u32.to_key(), v("5"), tag("a"));
        assert_eq!(t.get(ITEM, &5u32.to_key()).unwrap().value, v("5"));
        t.remove(ITEM, 1u32.to_key()).unwrap();
        assert_eq!(t.get(ITEM, &1u32.to_key()), None);
        let keys: Vec<Key> = t.scan(ITEM, &KeyRange::all()).into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec![2u32.to_key(), 5u32.to_key()]);
        let by_tag: Vec<(Key, Key)> = t.index_scan(ITEM, "tag", &KeyRange::all()).into_iter().map(|(sk, pk, _)| (sk, pk)).collect();
        assert_eq!(by_tag, vec![("a".to_key(), 5u32.to_key()), ("b".to_key(), 2u32.to_key())]);
        let e = t.finish().unwrap();
        // The remove read row 1; the two scans are recorded with the snapshot's position.
        assert_eq!(e.reads.iter().filter(|r| matches!(r, Read::Get { .. })).count(), 1);
        assert!(e.reads.iter().all(|r| !matches!(r, Read::Scan { since, .. } if *since != 1)));
    }

    #[test]
    fn a_transaction_that_writes_nothing_is_not_submitted() {
        let s = store_with(&[(1, "1", "a")]);
        let mut t = RawTx::new(&s);
        t.get(ITEM, &1u32.to_key());
        assert_eq!(t.finish(), None);
    }

    #[test]
    fn update_and_remove_need_a_row() {
        let s = MemStore::default();
        let mut t = RawTx::new(&s);
        assert!(matches!(t.update(ITEM, 1u32.to_key(), v("1"), vec![]), Err(RawTxError::NotFound { .. })));
        assert!(matches!(t.remove(ITEM, 1u32.to_key()), Err(RawTxError::NotFound { .. })));
        assert_eq!(t.upsert(ITEM, 1u32.to_key(), v("1"), vec![]), None);
    }
}
