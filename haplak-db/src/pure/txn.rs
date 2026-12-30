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
//! record the number seen. A limited scan of at most [`EDGE_LIMIT`] entries, in a transaction
//! that hasn't written that model, records instead the entries it saw (an
//! [`Read::Edge`]), and a read of each row it returns: so it conflicts only if those change,
//! not with every write to the model. (With the transaction's own writes, the rows before them
//! would decide the answer too, so it records a scan, as before.) The entries of one index key
//! (the rows that refer to a row, say: a basket's lines) are recorded so too, if there are
//! fewer than [`EDGE_LIMIT`], whatever the transaction has written: so reading one basket's
//! lines doesn't conflict with a change to another's. So are the rows of a range of primary
//! keys that share their first fields ([`RawTx::scan_few`]), which finds the same lines when
//! the basket comes first in a line's key.
//!
//! This layer is byte-level: keys are [`Key`]s and values [`Value`]s. The typed API
//! is built on it.
//!
//! Pure: no IO, clocks or threads.

use crate::pure::amount::Amount;
use super::envelope::{End, EntryRange, Envelope, IndexKey, KeyRange, Stamps, TableId, Read, Value, Write, EDGE_LIMIT};
use super::key::Key;
use super::store::Snapshot;
use super::watched::{entries_read, rows_read, Filter, Wants};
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
    /// Each row written's value for each of its model's sums, likewise.
    sums: BTreeMap<(TableId, Key), BTreeMap<String, Amount>>,
    /// What it has read, for watching (see [`RawTx::watching`]).
    watched: Option<Wants>,
}

impl<'s, S: Snapshot> RawTx<'s, S> {
    pub fn new(snap: &'s S) -> Self {
        RawTx { snap, reads: Vec::new(), read_keys: BTreeSet::new(), writes: BTreeMap::new(), versions: BTreeMap::new(), items: BTreeMap::new(), stamps: BTreeMap::new(), sums: BTreeMap::new(), watched: None }
    }

    /// From now on, notes what it reads, so that it can be watched ([`RawTx::take_watched`]):
    /// whatever would change an answer it gives is a change those match. It's nearer than what
    /// [`RawTx::reads`] records, as it never goes in the log: a limited scan is watched only as
    /// far as the last row it found, however many that is. For a transaction that writes nothing.
    pub fn watching(&mut self) {
        self.watched = Some(Wants::default());
    }

    /// What it has read since [`RawTx::watching`].
    pub fn take_watched(&mut self) -> Wants {
        self.watched.take().unwrap_or_default()
    }

    /// Stops noting what it reads, until [`RawTx::set_watching`]: for reading more than may be
    /// needed. What of it was is then noted with [`RawTx::note_rows`] or
    /// [`RawTx::note_entries`].
    pub(crate) fn take_watching(&mut self) -> Option<Wants> {
        self.watched.take()
    }

    pub(crate) fn set_watching(&mut self, watched: Option<Wants>) {
        self.watched = watched;
    }

    fn note(&mut self, model: TableId, filter: impl FnOnce() -> Filter) {
        if let Some(w) = &mut self.watched {
            w.add(model, filter());
        }
    }

    /// Notes a scan of at most `limit` of a model's rows, which found `found`, the last of them
    /// `last`.
    pub(crate) fn note_rows(&mut self, model: TableId, range: &KeyRange, end: End, limit: usize, found: usize, last: Option<&Key>) {
        self.note(model, || Filter::Rows(rows_read(range, end, limit, found, last)));
    }

    /// Notes a scan of at most `limit` of an index's entries, which found `found`, the last of
    /// them `last`.
    #[expect(clippy::too_many_arguments, reason = "all that a scan is, and what it found")]
    pub(crate) fn note_entries(&mut self, model: TableId, index: &str, range: &EntryRange, end: End, limit: usize, found: usize, last: Option<(&Key, &Key)>) {
        self.note(model, || Filter::Index(index.to_string(), entries_read(range, end, limit, found, last)));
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

    /// Declares the row last written under `key`'s value for each of its model's sums: the
    /// write carries them, and every node adds them to the totals.
    pub fn declare_sums(&mut self, model: TableId, key: Key, sums: BTreeMap<String, Amount>) {
        self.sums.insert((model, key), sums);
    }

    /// Rows of `model` written by this transaction are of model version `version`.
    pub fn model_version(&mut self, model: TableId, version: u32) {
        self.versions.insert(model, version);
    }

    /// What it has read so far, as its envelope will record it.
    pub fn reads(&self) -> &[Read] {
        &self.reads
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
        self.note(model, || Filter::Rows(KeyRange::only(key)));
        row.map(|r| RowView { value: r.value, indexes: r.indexes, model_version: r.model_version })
    }

    /// A row's value for sum `sum`, as this transaction leaves it (`None`: no row, or a row
    /// that gives none). **Not recorded as a read:** for checks every node makes again as it
    /// applies the transaction (a bound), which mustn't make it conflict.
    pub fn peek_sum_value(&self, model: TableId, key: &Key, sum: &str) -> Option<Amount> {
        match self.writes.get(&(model, key.clone())) {
            Some(None) => None,
            Some(Some(_)) => self.sums.get(&(model, key.clone())).and_then(|s| s.get(sum)).copied(),
            None => self.snap.get(model, key).and_then(|r| r.sums.get(sum).copied()),
        }
    }

    /// The rows this transaction writes (`None`: removes), each with its secondary keys.
    pub fn writes(&self) -> impl Iterator<Item = (TableId, &Key, Option<&RowView>)> {
        self.writes.iter().map(|((m, k), w)| (*m, k, w.as_ref()))
    }

    /// A row's secondary keys before this transaction (none, if there was no such row). **Not
    /// recorded as a read**, as [`RawTx::peek_sum_value`] isn't.
    pub fn peek_indexes_before(&self, model: TableId, key: &Key) -> Vec<IndexKey> {
        self.snap.get(model, key).map(|r| r.indexes).unwrap_or_default()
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
        self.note(model, || Filter::Count(of.cloned()));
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

    /// The total of sum `sum` of `model` (or, with `of`, of the group with that key of the
    /// sum's `by` index, `of.index`), as this transaction would leave it. Reads no row but those
    /// the transaction has written.
    ///
    /// Recorded as the total the snapshot has, which must still be right where the
    /// transaction commits; as for `count`, what the transaction's own writes add to it depends
    /// on what each row was before them, so those rows are read too.
    pub fn sum(&mut self, model: TableId, sum: &str, of: Option<&IndexKey>) -> Amount {
        self.sum_total(model, sum, of, true)
    }

    /// [`RawTx::sum`], **not recorded as a read** (nor are the rows it looks at): for checks
    /// every node makes again as it applies the transaction (a bound). Recorded, a total
    /// every transaction of its group changes would make them all conflict, taking turns.
    pub fn peek_sum(&mut self, model: TableId, sum: &str, of: Option<&IndexKey>) -> Amount {
        self.sum_total(model, sum, of, false)
    }

    fn sum_total(&mut self, model: TableId, sum: &str, of: Option<&IndexKey>, record: bool) -> Amount {
        let seen = self.snap.sum_total(model, sum, of.map_or(&Key::default(), |ik| &ik.key));
        if record {
            self.reads.push(Read::Sum { model, sum: sum.to_string(), of: of.map(|ik| ik.key.clone()), seen: seen.to_string() });
            self.note(model, || Filter::Sum { sum: sum.to_string(), groups: of.map(|ik| (ik.index.clone(), KeyRange::only(&ik.key))) });
        }
        // What a row adds: its value, once for the whole table, or once for each entry it has
        // with the group's key.
        let adds = |indexes: &[IndexKey], value: Option<Amount>| -> Amount {
            let times = match of {
                None => 1,
                Some(ik) => indexes.iter().filter(|e| *e == ik).count(),
            };
            value.unwrap_or_default().times(times)
        };
        let written: Vec<(Key, Amount)> = self
            .writes
            .iter()
            .filter(|((m, _), _)| *m == model)
            .map(|((m, key), w)| {
                let value = self.sums.get(&(*m, key.clone())).and_then(|s| s.get(sum)).copied();
                (key.clone(), w.as_ref().map_or(Amount::ZERO, |w| adds(&w.indexes, value)))
            })
            .collect();
        let mut total = seen;
        for (key, added) in written {
            let before = self.snap.get(model, &key);
            if record && self.read_keys.insert((model, key.clone())) {
                self.reads.push(Read::Get { model, key: key.clone(), version: before.as_ref().map(|r| r.version) });
            }
            total += added - before.map_or(Amount::ZERO, |b| adds(&b.indexes, b.sums.get(sum).copied()));
        }
        total
    }

    /// The first `limit` keys of `index` in `range`, in key order, each with how many rows
    /// have it, as this transaction would leave them. Reads no row but those the transaction
    /// has written. Recorded as a scan of the index over `range`.
    pub fn groups(&mut self, model: TableId, index: &str, range: &KeyRange, limit: usize) -> Vec<(Key, u64)> {
        let found = self.groups_read(model, index, range, limit);
        self.note(model, || Filter::Index(index.to_string(), rows_read(range, End::First, limit, found.len(), found.last().map(|(k, _)| k)).into()));
        found
    }

    fn groups_read(&mut self, model: TableId, index: &str, range: &KeyRange, limit: usize) -> Vec<(Key, u64)> {
        self.reads.push(Read::Scan { model, index: Some(index.to_string()), range: range.clone(), since: self.snap.applied_index() });
        if !self.writes.keys().any(|(m, _)| *m == model) {
            return self.snap.index_groups(model, index, range, limit);
        }
        // Its own writes may add groups, or empty them: every group in the range, then those.
        let mut counts: BTreeMap<Key, i64> = self.snap.index_groups(model, index, range, usize::MAX).into_iter().map(|(k, n)| (k, n as i64)).collect();
        let entries = |indexes: &[IndexKey]| indexes.iter().filter(|ik| ik.index == index && range.contains(&ik.key)).map(|ik| ik.key.clone()).collect::<Vec<_>>();
        for ((m, key), w) in self.writes.iter().filter(|((m, _), _)| *m == model) {
            for k in self.snap.get(*m, key).map(|b| entries(&b.indexes)).unwrap_or_default() {
                *counts.entry(k).or_default() -= 1;
            }
            for k in w.as_ref().map(|w| entries(&w.indexes)).unwrap_or_default() {
                *counts.entry(k).or_default() += 1;
            }
        }
        counts.into_iter().filter(|(_, n)| *n > 0).take(limit).map(|(k, n)| (k, n as u64)).collect()
    }

    /// The first `limit` groups of sum `sum` of `model` (grouped by index `by`) with keys in
    /// `range` and a total, in key order, with their totals, as this transaction would leave
    /// them. Recorded as a scan of the index over `range`, so any write to the model conflicts
    /// with it.
    pub fn sum_groups(&mut self, model: TableId, sum: &str, by: &str, range: &KeyRange, limit: usize) -> Vec<(Key, Amount)> {
        let found = self.sum_groups_read(model, sum, by, range, limit);
        self.note(model, || Filter::Sum { sum: sum.to_string(), groups: Some((by.to_string(), rows_read(range, End::First, limit, found.len(), found.last().map(|(k, _)| k)))) });
        found
    }

    fn sum_groups_read(&mut self, model: TableId, sum: &str, by: &str, range: &KeyRange, limit: usize) -> Vec<(Key, Amount)> {
        self.reads.push(Read::Scan { model, index: Some(by.to_string()), range: range.clone(), since: self.snap.applied_index() });
        if !self.writes.keys().any(|(m, _)| *m == model) {
            return self.snap.sum_groups(model, sum, range, limit);
        }
        let mut totals: BTreeMap<Key, Amount> = self.snap.sum_groups(model, sum, range, usize::MAX).into_iter().collect();
        let groups = |indexes: &[IndexKey]| indexes.iter().filter(|ik| ik.index == by && range.contains(&ik.key)).map(|ik| ik.key.clone()).collect::<Vec<_>>();
        for ((m, key), w) in self.writes.iter().filter(|((m, _), _)| *m == model) {
            if let Some(before) = self.snap.get(*m, key) {
                let v = before.sums.get(sum).copied().unwrap_or_default();
                for g in groups(&before.indexes) {
                    *totals.entry(g).or_default() -= v;
                }
            }
            if let Some(w) = w {
                let v = self.sums.get(&(*m, key.clone())).and_then(|s| s.get(sum)).copied().unwrap_or_default();
                for g in groups(&w.indexes) {
                    *totals.entry(g).or_default() += v;
                }
            }
        }
        totals.into_iter().filter(|(_, t)| !t.is_zero()).take(limit).collect()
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
        let found = self.scan_first_read(model, range, limit);
        self.note_rows(model, range, End::First, limit, found.len(), found.last().map(|(k, _)| k));
        found
    }

    fn scan_first_read(&mut self, model: TableId, range: &KeyRange, limit: usize) -> Vec<(Key, RowView)> {
        if self.edges(model, limit) {
            return self.rows_edge(model, range, End::First, limit);
        }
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
        let found = self.scan_last_read(model, range, limit);
        self.note_rows(model, range, End::Last, limit, found.len(), found.last().map(|(k, _)| k));
        found
    }

    fn scan_last_read(&mut self, model: TableId, range: &KeyRange, limit: usize) -> Vec<(Key, RowView)> {
        if self.edges(model, limit) {
            return self.rows_edge(model, range, End::Last, limit);
        }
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
        let found = self.index_scan_last_read(model, index, range, limit);
        self.note_entries(model, index, range, End::Last, limit, found.len(), found.last().map(|(k, pk, _)| (k, pk)));
        found
    }

    fn index_scan_last_read(&mut self, model: TableId, index: &str, range: &EntryRange, limit: usize) -> Vec<(Key, Key, RowView)> {
        if self.edges(model, limit) {
            let entries = self.index_edge(model, index, range, End::Last, limit);
            return self.rows_of(model, entries);
        }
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
    /// as `index_scan` is; but every entry of one key is recorded as those entries, if they
    /// are few.
    pub fn index_scan_first(&mut self, model: TableId, index: &str, range: &EntryRange, limit: usize) -> Vec<(Key, Key, RowView)> {
        let found = self.index_scan_first_read(model, index, range, limit);
        self.note_entries(model, index, range, End::First, limit, found.len(), found.last().map(|(k, pk, _)| (k, pk)));
        found
    }

    fn index_scan_first_read(&mut self, model: TableId, index: &str, range: &EntryRange, limit: usize) -> Vec<(Key, Key, RowView)> {
        if self.edges(model, limit) {
            let entries = self.index_edge(model, index, range, End::First, limit);
            return self.rows_of(model, entries);
        }
        if limit == usize::MAX
            && range.whole_key().is_some()
            && let Some(rows) = self.key_edge(model, index, range)
        {
            return rows;
        }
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

    /// The first (or last) `limit` entries of an index in `range`, as `(secondary key, primary
    /// key)`, without their rows: the smallest (or largest) keys. Recorded as an edge where it
    /// can be, else as a scan, as [`RawTx::index_scan_first`] is.
    pub fn index_ends(&mut self, model: TableId, index: &str, range: &EntryRange, end: End, limit: usize) -> Vec<(Key, Key)> {
        if self.edges(model, limit) {
            let found = self.index_edge(model, index, range, end, limit);
            self.note_entries(model, index, range, end, limit, found.len(), found.last().map(|(k, pk)| (k, pk)));
            return found;
        }
        let found = match end {
            End::First => self.index_scan_first(model, index, range, limit),
            End::Last => self.index_scan_last(model, index, range, limit),
        };
        found.into_iter().map(|(sk, pk, _)| (sk, pk)).collect()
    }

    /// Whether a scan of `limit` entries of `model` can be recorded as an edge: not too many,
    /// and no row of the model written by this transaction.
    fn edges(&self, model: TableId, limit: usize) -> bool {
        limit <= EDGE_LIMIT && !self.writes.keys().any(|(m, _)| *m == model)
    }

    /// Records a read of a row the snapshot has, at `version`, unless one is recorded already.
    fn note_get(&mut self, model: TableId, key: &Key, version: u64) {
        if self.read_keys.insert((model, key.clone())) {
            self.reads.push(Read::Get { model, key: key.clone(), version: Some(version) });
        }
    }

    /// A limited scan of a model's rows, recorded as an edge and a read of each row.
    fn rows_edge(&mut self, model: TableId, range: &KeyRange, end: End, limit: usize) -> Vec<(Key, RowView)> {
        let rows = match end {
            End::First => self.snap.scan_first(model, range, limit),
            End::Last => self.snap.scan_last(model, range, limit),
        };
        let seen = rows.iter().map(|(k, _)| k.clone()).collect();
        self.reads.push(Read::Edge { model, index: None, range: range.clone(), from: None, to: None, end, limit: limit as u32, seen, keys: Vec::new() });
        for (k, r) in &rows {
            self.note_get(model, k, r.version);
        }
        rows.into_iter().map(|(k, r)| (k, RowView { value: r.value, indexes: r.indexes, model_version: r.model_version })).collect()
    }

    /// A limited scan of an index's entries, recorded as an edge.
    fn index_edge(&mut self, model: TableId, index: &str, range: &EntryRange, end: End, limit: usize) -> Vec<(Key, Key)> {
        let entries = match end {
            End::First => self.snap.index_scan_first(model, index, range, limit),
            End::Last => self.snap.index_scan_last(model, index, range, limit),
        };
        let (from, to) = range.bounds();
        self.reads.push(Read::Edge {
            model,
            index: Some(index.to_string()),
            range: range.keys().clone(),
            from: from.cloned(),
            to: to.cloned(),
            end,
            limit: limit as u32,
            seen: entries.iter().map(|(_, pk)| pk.clone()).collect(),
            keys: entries.iter().map(|(sk, _)| sk.clone()).collect(),
        });
        entries
    }

    /// Every row with one key of an index (`range` is that key's), recorded as an edge with
    /// room for one more, so a row that comes to have the key conflicts as one that stops
    /// does. `None`, with nothing recorded, if there are too many to name.
    ///
    /// The edge says what the snapshot has, and the transaction's own writes are laid over
    /// that, so unlike a limited scan it needn't mind them: no row past a limit could take
    /// the place of one they remove.
    fn key_edge(&mut self, model: TableId, index: &str, range: &EntryRange) -> Option<Vec<(Key, Key, RowView)>> {
        let found = self.snap.index_scan_first(model, index, range, EDGE_LIMIT).len();
        if found >= EDGE_LIMIT {
            return None;
        }
        let mut entries = self.index_edge(model, index, range, End::First, found + 1);
        entries.retain(|(_, pk)| !self.writes.contains_key(&(model, pk.clone())));
        let mut rows = self.rows_of(model, entries);
        for ((m, pk), w) in &self.writes {
            if let (true, Some(v)) = (*m == model, w) {
                for ik in v.indexes.iter().filter(|ik| ik.index == index && range.contains(&ik.key, pk)) {
                    rows.push((ik.key.clone(), pk.clone(), v.clone()));
                }
            }
        }
        // As a scan gives them: in key order, each row once however often it has the key.
        rows.sort_by(|(a, b, _), (c, d, _)| (a, b).cmp(&(c, d)));
        rows.dedup_by(|(a, b, _), (c, d, _)| (a, b) == (c, d));
        Some(rows)
    }

    /// Every row in a range of primary keys, recorded as an edge with room for one more, as
    /// the rows of one index key are. `None`, with nothing recorded, if there are too many to
    /// name: then it is a scan. The edge says what the snapshot has, and this transaction's
    /// own writes are laid over that.
    pub fn scan_few(&mut self, model: TableId, range: &KeyRange) -> Option<Vec<(Key, RowView)>> {
        let found = self.snap.scan_first(model, range, EDGE_LIMIT).len();
        if found >= EDGE_LIMIT {
            return None;
        }
        self.note(model, || Filter::Rows(range.clone()));
        let mut rows: BTreeMap<Key, RowView> = self.rows_edge(model, range, End::First, found + 1).into_iter().collect();
        for ((m, k), w) in &self.writes {
            if *m == model && range.contains(k) {
                match w {
                    Some(v) => rows.insert(k.clone(), v.clone()),
                    None => rows.remove(k),
                };
            }
        }
        Some(rows.into_iter().collect())
    }

    /// The rows of an edge's entries, each read recorded.
    fn rows_of(&mut self, model: TableId, entries: Vec<(Key, Key)>) -> Vec<(Key, Key, RowView)> {
        let mut out = Vec::new();
        for (sk, pk) in entries {
            if let Some(r) = self.snap.get(model, &pk) {
                self.note_get(model, &pk, r.version);
                out.push((sk, pk, RowView { value: r.value, indexes: r.indexes, model_version: r.model_version }));
            }
        }
        out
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
        let (mut items, mut stamps, mut sums) = (self.items, self.stamps, self.sums);
        let writes = self
            .writes
            .into_iter()
            .map(|((model, key), w)| match w {
                Some(RowView { value, indexes, .. }) => {
                    let id = (model, key.clone());
                    let (items, stamps, sums) = (items.remove(&id).unwrap_or_default(), stamps.remove(&id).unwrap_or_default(), sums.remove(&id).unwrap_or_default());
                    Write::Put { model, key, value, indexes, model_version: self.versions.get(&model).copied().unwrap_or(0), items, stamps, sums }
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
    use crate::pure::apply::{apply, Outcome};
    use crate::pure::key::ToKey;
    use crate::pure::memstore::MemStore;
    use crate::pure::schema::Schema;

    const ITEM: TableId = 1;
    /// Another model, for a write beside reads of `ITEM`.
    const ITEM2: TableId = 2;

    fn schema() -> Schema {
        Schema::new().model(ITEM, "Item", 1, &[("tag", false)]).model(ITEM2, "Note", 1, &[])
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
    fn a_short_scan_records_what_it_saw_and_conflicts_only_if_that_changes() {
        let mut s = store_with(&[(1, "a", "x"), (2, "b", "x"), (3, "c", "y"), (4, "d", "x"), (5, "e", "x")]);
        let read_then_write = |s: &MemStore, f: &dyn Fn(&mut RawTx<MemStore>)| {
            let mut t = RawTx::new(s);
            f(&mut t);
            t.put(ITEM2, 1u32.to_key(), v("seen"), vec![]);
            t.finish().unwrap()
        };
        // The two newest rows, the first "x" in the index, and its smallest key alone.
        let newest = read_then_write(&s, &|t| assert_eq!(t.scan_last(ITEM, &KeyRange::all(), 2).len(), 2));
        let first_x = read_then_write(&s, &|t| assert_eq!(t.index_scan_first(ITEM, "tag", &KeyRange::only(&"x".to_key()).into(), 1).len(), 1));
        let smallest = read_then_write(&s, &|t| assert_eq!(t.index_ends(ITEM, "tag", &KeyRange::all().into(), End::First, 1), vec![("x".to_key(), 1u32.to_key())]));
        assert!(newest.reads.iter().any(|r| matches!(r, Read::Edge { end: End::Last, seen, .. } if *seen == vec![5u32.to_key(), 4u32.to_key()])));
        assert_eq!(newest.reads.iter().filter(|r| matches!(r, Read::Get { .. })).count(), 2, "each row returned is read");
        assert!(smallest.reads.iter().all(|r| matches!(r, Read::Edge { .. })), "the key alone reads no row");
        // A row changed in the middle conflicts with none of them; the first "x" changing does.
        let put = |k: u32, val: &str, tg: &str| {
            let empty = MemStore::default();
            let mut t = RawTx::new(&empty);
            t.put(ITEM, k.to_key(), v(val), tag(tg));
            t.finish().unwrap()
        };
        assert_eq!(apply(&mut s, 1, 0, &put(3, "c2", "y")), Outcome::Committed);
        for e in [&newest, &first_x, &smallest] {
            assert_eq!(apply(&mut s.clone(), 2, 0, e), Outcome::Committed);
        }
        assert_eq!(apply(&mut s, 2, 0, &put(1, "a2", "z")), Outcome::Committed);
        assert!(matches!(apply(&mut s.clone(), 3, 0, &first_x), Outcome::Conflict { .. }));
        assert!(matches!(apply(&mut s.clone(), 3, 0, &smallest), Outcome::Conflict { .. }));
        assert_eq!(apply(&mut s.clone(), 3, 0, &newest), Outcome::Committed);
        // A longer scan, or one beside the transaction's own writes to the model, is a scan.
        let mut t = RawTx::new(&s);
        t.scan_first(ITEM, &KeyRange::all(), EDGE_LIMIT + 1);
        t.put(ITEM, 7u32.to_key(), v("g"), vec![]);
        t.scan_first(ITEM, &KeyRange::all(), 2);
        let e = t.finish().unwrap();
        assert_eq!(e.reads.iter().filter(|r| matches!(r, Read::Scan { .. })).count(), 2);
        assert!(!e.reads.iter().any(|r| matches!(r, Read::Edge { .. })));
    }

    #[test]
    fn the_rows_of_one_key_conflict_only_if_they_change() {
        let mut s = store_with(&[(1, "a", "x"), (2, "b", "x"), (3, "c", "y")]);
        let write = |f: &dyn Fn(&mut RawTx<MemStore>)| {
            let empty = MemStore::default();
            let mut t = RawTx::new(&empty);
            f(&mut t);
            t.finish().unwrap()
        };
        // Every row tagged "x", in a transaction that has written rows of the model: its own
        // are laid over the snapshot's (row 2 is no longer one, and row 7 is).
        let mut t = RawTx::new(&s);
        t.put(ITEM, 2u32.to_key(), v("b2"), tag("y"));
        t.put(ITEM, 7u32.to_key(), v("g"), tag("x"));
        let rows: Vec<Key> = t.index_scan(ITEM, "tag", &KeyRange::only(&"x".to_key())).into_iter().map(|(_, pk, _)| pk).collect();
        assert_eq!(rows, vec![1u32.to_key(), 7u32.to_key()]);
        let x = t.finish().unwrap();
        assert!(!x.reads.iter().any(|r| matches!(r, Read::Scan { .. })), "{:?}", x.reads);
        // No row at all has "z": recorded too, so one that comes to conflicts.
        let mut t = RawTx::new(&s);
        assert!(t.index_scan(ITEM, "tag", &KeyRange::only(&"z".to_key())).is_empty());
        t.put(ITEM2, 1u32.to_key(), v("none"), vec![]);
        let none = t.finish().unwrap();

        // Writes to rows with other keys, new and old, conflict with neither.
        assert_eq!(apply(&mut s, 1, 0, &write(&|t| t.put(ITEM, 3u32.to_key(), v("c2"), tag("y")))), Outcome::Committed);
        assert_eq!(apply(&mut s, 2, 0, &write(&|t| t.put(ITEM, 8u32.to_key(), v("h"), tag("w")))), Outcome::Committed);
        for e in [&x, &none] {
            assert_eq!(apply(&mut s.clone(), 3, 0, e), Outcome::Committed);
        }
        // A row that changes, one that comes to have the key, and one that no longer does.
        let changes: [(u32, &str); 3] = [(1, "x"), (9, "x"), (1, "y")];
        for (k, tg) in changes {
            let mut s = s.clone();
            assert_eq!(apply(&mut s, 3, 0, &write(&|t| t.put(ITEM, k.to_key(), v("new"), tag(tg)))), Outcome::Committed);
            assert!(matches!(apply(&mut s, 4, 0, &x), Outcome::Conflict { .. }), "row {k} tagged {tg}");
        }
        assert_eq!(apply(&mut s, 3, 0, &write(&|t| t.put(ITEM, 9u32.to_key(), v("i"), tag("z")))), Outcome::Committed);
        assert!(matches!(apply(&mut s, 4, 0, &none), Outcome::Conflict { .. }));
    }

    #[test]
    fn a_few_rows_of_a_range_conflict_only_if_they_change() {
        let mut s = store_with(&[(1, "a", "x"), (2, "b", "x"), (9, "c", "y")]);
        let few = KeyRange { from: Some(1u32.to_key()), to: Some(5u32.to_key()) };
        // Its own writes are laid over the snapshot's rows: row 2 is gone, and row 3 is there.
        let mut t = RawTx::new(&s);
        t.remove(ITEM, 2u32.to_key()).unwrap();
        t.put(ITEM, 3u32.to_key(), v("d"), tag("x"));
        let rows: Vec<Key> = t.scan_few(ITEM, &few).unwrap().into_iter().map(|(k, _)| k).collect();
        assert_eq!(rows, vec![1u32.to_key(), 3u32.to_key()]);
        let mine = t.finish().unwrap();
        assert!(!mine.reads.iter().any(|r| matches!(r, Read::Scan { .. })), "{:?}", mine.reads);
        let write = |k: u32| {
            let empty = MemStore::default();
            let mut t = RawTx::new(&empty);
            t.put(ITEM, k.to_key(), v("e"), tag("y"));
            t.finish().unwrap()
        };
        // Another row of the model may change; one of these, or one more in the range, may not.
        for (k, conflicts) in [(9, false), (7, false), (1, true), (2, true), (4, true)] {
            let mut other = s.clone();
            assert_eq!(apply(&mut other, 3, 0, &write(k)), Outcome::Committed);
            assert_eq!(matches!(apply(&mut other, 4, 0, &mine), Outcome::Conflict { .. }), conflicts, "row {k}");
        }
        assert_eq!(apply(&mut s, 3, 0, &mine), Outcome::Committed);
    }

    #[test]
    fn a_range_of_too_many_rows_to_name_is_a_scan() {
        let items: Vec<(u32, &str, &str)> = (0..EDGE_LIMIT as u32).map(|k| (k, "a", "x")).collect();
        let s = store_with(&items);
        let mut t = RawTx::new(&s);
        assert!(t.scan_few(ITEM, &KeyRange::all()).is_none());
        assert!(t.reads().is_empty(), "nothing is recorded: the caller scans");
    }

    #[test]
    fn the_rows_of_one_key_are_a_scan_when_there_are_too_many_to_name() {
        for (rows, scans) in [(EDGE_LIMIT as u32 - 1, 0), (EDGE_LIMIT as u32, 1)] {
            let items: Vec<(u32, &str, &str)> = (0..rows).map(|k| (k, "a", "x")).collect();
            let mut s = store_with(&items);
            let mut t = RawTx::new(&s);
            assert_eq!(t.index_scan(ITEM, "tag", &KeyRange::only(&"x".to_key())).len(), rows as usize);
            t.put(ITEM2, 1u32.to_key(), v("n"), vec![]);
            let e = t.finish().unwrap();
            assert_eq!(e.reads.iter().filter(|r| matches!(r, Read::Scan { .. })).count(), scans, "{rows} rows");
            assert_eq!(apply(&mut s, 1, 0, &e), Outcome::Committed, "every node accepts it");
        }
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
