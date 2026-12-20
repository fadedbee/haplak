//! The typed transaction an app's closure gets, in `db.write(|tx| ..)` and `db.read(..)`.
//!
//! | Method | Reads | Writes |
//! |---|---|---|
//! | `get::<M>(&key)` | one row by primary key | |
//! | `follow(&r)` | the row a `Ref<M>` names (an `M`), or an `Id<M>` (an `Option<M>`) | |
//! | `belonging_to::<B>(&row)` | every `B` with a `Ref` to the row (through its one such field) | |
//! | `get_by(MIndex::field, &key)` | the first row with that index key | |
//! | `all_by(MIndex::field, &key)` | every row with that index key | |
//! | `range::<M>(range)`, `all::<M>()` | rows by primary key range | |
//! | `range_by(MIndex::field, range)` | rows by index key range | |
//! | `first_n::<M>(range, n)`, `first_n_by(MIndex::field, range, n)` | the first rows of a range | |
//! | `last_n::<M>(range, n)`, `last_n_by(MIndex::field, range, n)` | the last rows of a range, the last first | |
//! | `first::<M>()`, `first_by(MIndex::field, range)`, `last::<M>()`, `last_by(MIndex::field, range)` | the row with the smallest, or the largest, key | |
//! | `count::<M>()`, `count_by(MIndex::field, &key)`, `is_empty::<M>()` | how many rows there are, without reading them | |
//! | `insert(m)` | that the key is free (fails if not) | the row |
//! | `update(m)` | the row it replaces (fails if none) | the row |
//! | `upsert(m)` | the row it replaces, if any (returned) | the row |
//! | `put(m)` | nothing: the last writer wins | the row |
//! | `insert_serial(\|id\| m)`, `next_id::<M>()` | the model's counter | the row; the counter |
//! | `delete::<M>(&key)` | the row it deletes (fails if none), and the rows referring to it | its deletion, the rows that cascade from it, and the references it sets to null |
//!
//! Every read is recorded, so the transaction commits only if what it read still holds at
//! its position in the log (see the crate's plan, "Transactions").
//!
//! Serial keys (`#[primary_key(serial)]`): `insert_serial` numbers a new row 1, 2, 3 from the
//! model's counter, in the transaction, so the id is known at once. A row written with an id
//! of its own (`insert`, `put`, `upsert`) moves the counter past it.
//!
//! Checked references (every [`crate::Ref`]): a transaction that leaves a row whose
//! reference names a row that doesn't exist fails with [`Error::ForeignKeyViolation`], once its closure
//! has returned; deleting a row still referred to
//! fails with [`Error::Referenced`], or, for a top-level `Option<Ref<M>>`, sets it to `None`,
//! or, for a `"cascade"` reference, deletes its row too, in the same transaction. Every node checks again as it applies the
//! transaction, so a reference this code doesn't know about can't be left dangling.
//!
//! Blob fields (see [`crate::Blob`]): writing a row names its new uploads in the transaction,
//! so every node keeps them; a blob no row names any more is deleted by the background sweep.

use crate::core::amount::Amount;
use crate::core::envelope::{End, EntryRange, KeyRange, TableId};
use crate::core::key::{Key, ToKey};
use crate::core::schema::Schema;
use crate::core::txn::{RowView, RawTx, RawTxError};
use crate::reference::{counting, Follow};
use crate::core::envelope::IndexKey;
use crate::core::key::Key as RowKey;
use crate::core::schema::OnDelete;
use crate::core::time::ClusterTime;
use crate::model::{decode, encode, encode_row, Encoded, Index, IndexOn, Model, Models, Sum};
use serde::de::DeserializeOwned;
use crate::store_redb::RedbSnapshot;
use crate::Error;
use std::borrow::Borrow;
use std::collections::BTreeSet;
use std::ops::{Bound, RangeBounds};

pub struct Tx<'s> {
    txn: RawTx<'s, RedbSnapshot>,
    models: &'s Models,
    schema: &'s Schema,
    /// The schema the log has recorded, as of the snapshot (for indexes still building).
    recorded: Schema,
    writable: bool,
    /// The blobs the rows written name for the first time (new uploads).
    items: Vec<haplak_consensus::Item>,
    /// See [`Tx::began`].
    began: ClusterTime,
}

/// A key range as haplak-db's: an inclusive end becomes an exclusive one just past it
/// (keys are prefix-free, so `k` followed by `00` is the next possible key).
/// A total as the sum's type has it: every node refuses a write that would take a total past
/// its type, so this fails only for a sum whose type changed under the same name, which a new
/// version can't do.
fn total<M: Model, G: ?Sized, T: TryFrom<Amount>>(sum: &Sum<M, G, T>, total: Amount) -> Result<T, Error> {
    T::try_from(total).map_err(|_| Error::Invalid(format!("{}'s sum {} has a total of {total}, which its type can't hold", M::NAME, sum.name())))
}

/// A key of `M`'s index `index`, decoded as a `K`.
fn key_of<M: Model, K: DeserializeOwned>(index: &str, key: &Key) -> Result<K, Error> {
    let info = M::index_infos().into_iter().find(|i| i.name == index);
    let info = info.ok_or_else(|| Error::Invalid(format!("{} doesn't describe its index {index}", M::NAME)))?;
    let json = crate::core::key::decode_key(key, &info.key).map_err(Error::Invalid)?;
    serde_json::from_value(json).map_err(|e| Error::Invalid(format!("{}'s index {index}: {e}", M::NAME)))
}

pub(crate) fn key_range<K: ToKey>(range: &impl RangeBounds<K>) -> KeyRange {
    let after = |k: &K| {
        let mut b = k.to_key().0;
        b.push(0);
        Key(b)
    };
    KeyRange {
        from: match range.start_bound() {
            Bound::Included(k) => Some(k.to_key()),
            Bound::Excluded(k) => Some(after(k)),
            Bound::Unbounded => None,
        },
        to: match range.end_bound() {
            Bound::Included(k) => Some(after(k)),
            Bound::Excluded(k) => Some(k.to_key()),
            Bound::Unbounded => None,
        },
    }
}

/// The entries of `index` with key `key`.
fn with_key<I: IndexOn, Q: ToKey + ?Sized>(index: &I, key: &Q) -> EntryRange {
    index.entries(KeyRange::only(&key.to_key()))
}

fn txn_error(schema: &Schema, e: RawTxError) -> Error {
    let name = |m: TableId| schema.models.get(&m).map_or_else(|| m.to_string(), |d| d.name.clone());
    match e {
        RawTxError::Exists { model, .. } => Error::AlreadyExists { model: name(model) },
        RawTxError::NotFound { model, .. } => Error::NotFound { model: name(model) },
    }
}

impl<'s> Tx<'s> {
    pub(crate) fn new(snap: &'s RedbSnapshot, models: &'s Models, writable: bool, began: ClusterTime) -> Tx<'s> {
        use crate::core::store::Snapshot;
        Tx { txn: RawTx::new(snap), models, schema: models.schema(), recorded: snap.schema(), writable, items: Vec::new(), began }
    }

    /// The cluster's time when the call to `write` (or `read`) began: the same when a
    /// conflict makes the closure run again. For haplak's own crates, whose functions are
    /// given only a transaction: an app reads [`crate::Database::now`] before it, and passes
    /// the time in, so that its tests can choose one.
    #[doc(hidden)]
    pub fn began(&self) -> ClusterTime {
        self.began
    }

    fn name(&self, model: TableId) -> String {
        self.schema.models.get(&model).map_or_else(|| model.to_string(), |d| d.name.clone())
    }

    /// Whether this code checks a reference: the log has recorded the check. (While its index
    /// is still building, every node's applier doesn't yet, but this code does what it can:
    /// its own writes are checked, and deletions set to null or restrict what the index has so far;
    /// the migration clears the rest.)
    fn in_force(&self, model: TableId, index: &str) -> bool {
        self.recorded.index(model, index).is_some_and(|i| i.references.is_some())
    }

    /// Whether a row exists, as this transaction leaves it, without recording a read.
    pub(crate) fn exists_unrecorded(&self, model: TableId, key: &Key) -> bool {
        self.txn.exists_unrecorded(model, key)
    }

    /// Refuses the transaction if a row it writes has a checked reference naming a row that
    /// doesn't exist, as the transaction leaves them (so rows may refer to each other, in any
    /// order). Not recorded as reads: the applier checks again. `write` calls it once the
    /// closure has returned.
    pub(crate) fn check_references(&self) -> Result<(), Error> {
        for (model, _, row) in self.txn.written() {
            let Some(def) = self.schema.models.get(&model) else { continue };
            for ik in &row.indexes {
                let Some(r) = def.indexes.get(&ik.index).and_then(|i| i.references) else { continue };
                if self.in_force(model, &ik.index) && !self.txn.exists_unrecorded(r.model, &ik.key) {
                    return Err(Error::ForeignKeyViolation { model: def.name.clone(), index: ik.index.clone(), references: self.name(r.model) });
                }
            }
        }
        Ok(())
    }

    /// The rows of `M` whose index `index` has key `key` (a primary key of the model it
    /// refers to), read as `all_by` reads them.
    pub(crate) fn referring_at<M: Model>(&mut self, index: &str, key: &Key) -> Result<Vec<M>, Error> {
        let found = self.txn.index_scan(M::TABLE_ID, index, &KeyRange::only(key));
        Self::rows(found.into_iter().map(|(_, _, r)| r))
    }

    /// The checked references to rows of `model` with this `on_delete`: `(model, index)`.
    fn referring(&self, model: TableId, on_delete: OnDelete) -> Vec<(TableId, String)> {
        let refs = self.schema.references_to(model, true).into_iter();
        refs.filter(|(m, i, d)| *d == on_delete && self.in_force(*m, i)).map(|(m, i, _)| (m, i.to_string())).collect()
    }

    /// Deletes row `key` of `model` (which exists), and the rows that cascade from it: refused
    /// if a `"restrict"` reference from a row that stays names any of them. Every `"set_null"`
    /// reference to any of them is set to none.
    ///
    /// Each probe is recorded as a read, so a reference added meanwhile on another node makes
    /// this transaction conflict, and run again.
    fn delete_with_references(&mut self, model: TableId, key: &Key) -> Result<RowView, Error> {
        // Every row to delete, each once (rows may refer to each other, or to themselves).
        let mut doomed = vec![(model, key.clone())];
        let mut seen: BTreeSet<(TableId, Key)> = doomed.iter().cloned().collect();
        let mut next = 0;
        while let Some((m, k)) = doomed.get(next).cloned() {
            next += 1;
            for (by, index) in self.referring(m, OnDelete::Cascade) {
                for (_, pk, _) in self.txn.index_scan(by, &index, &KeyRange::only(&k)) {
                    if seen.insert((by, pk.clone())) {
                        doomed.push((by, pk));
                    }
                }
            }
        }
        for (m, k) in &doomed {
            for (by, index) in self.referring(*m, OnDelete::Restrict) {
                let found = self.txn.index_scan(by, &index, &KeyRange::only(k));
                let count = found.iter().filter(|(_, pk, _)| !seen.contains(&(by, pk.clone()))).count();
                if count > 0 {
                    return Err(Error::Referenced { model: self.name(*m), by: self.name(by), count });
                }
            }
        }
        let mut first = None;
        for (m, k) in &doomed {
            let row = self.txn.remove(*m, k.clone()).map_err(|e| txn_error(self.schema, e))?;
            first.get_or_insert(row);
        }
        for (m, k) in &doomed {
            for (by, index) in self.referring(*m, OnDelete::SetNull) {
                let Some(codec) = self.models.codec(by) else {
                    return Err(Error::Invalid(format!("{}'s {index} must be cleared, but this code doesn't define {}", self.name(*m), self.name(by))));
                };
                codec.clear(self, &index, k)?;
            }
        }
        first.ok_or_else(|| Error::NotFound { model: self.name(model) })
    }

    /// The transaction, and the blobs it names for the first time.
    pub(crate) fn into_parts(self) -> (RawTx<'s, RedbSnapshot>, Vec<haplak_consensus::Item>) {
        (self.txn, self.items)
    }

    /// Names `m`'s new uploads (each once, however often it is written), and declares the
    /// blobs its row holds, so every node knows which blobs rows reference.
    fn carry<M: Model>(&mut self, m: &M) {
        let held = m.blob_commitments().iter().map(haplak_consensus::Commitment::hex).collect();
        self.txn.declare_items(M::TABLE_ID, m.primary_key().to_key(), held);
        let sums = m.sum_values();
        if !sums.is_empty() {
            self.txn.declare_sums(M::TABLE_ID, m.primary_key().to_key(), sums);
        }
        for item in m.blob_items() {
            if !self.items.iter().any(|i| i.c == item.c) {
                self.items.push(item);
            }
        }
    }

    /// Names an uploaded blob in the transaction, as writing a new `Blob` does: for tools
    /// that write rows they hold as JSON (haplak-export's import), whose blob
    /// fields lost their content on the way.
    #[doc(hidden)]
    pub fn attach_blob(&mut self, item: haplak_consensus::Item) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        if !self.items.iter().any(|i| i.c == item.c) {
            self.items.push(item);
        }
        Ok(())
    }

    fn known<M: Model>(&self) -> Result<(), Error> {
        if self.schema.models.contains_key(&M::TABLE_ID) {
            Ok(())
        } else {
            Err(Error::UnknownModel { model: M::NAME.to_string() })
        }
    }

    fn writing<M: Model>(&mut self) -> Result<(), Error> {
        self.known::<M>()?;
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        self.txn.model_version(M::TABLE_ID, M::VERSION);
        Ok(())
    }

    /// Queries on an index wait until it covers the whole table.
    fn index_ready<M: Model>(&self, index: &str) -> Result<(), Error> {
        if self.recorded.index(M::TABLE_ID, index).is_some_and(|i| i.building) {
            return Err(Error::IndexBuilding { model: M::NAME.to_string(), index: index.to_string() });
        }
        Ok(())
    }

    /// The row under `key` as stored, with the model version it was written as.
    pub(crate) fn raw(&mut self, model: TableId, key: &Key) -> Option<RowView> {
        self.txn.get(model, key)
    }

    fn rows<M: Model>(rows: impl IntoIterator<Item = RowView>) -> Result<Vec<M>, Error> {
        rows.into_iter().map(|r| decode::<M>(&r.value)).collect()
    }

    /// The row with primary key `key`.
    pub fn get<M: Model, Q: ToKey + ?Sized>(&mut self, key: &Q) -> Result<Option<M>, Error>
    where
        M::Key: Borrow<Q>,
    {
        self.known::<M>()?;
        self.txn.get(M::TABLE_ID, &key.to_key()).map(|r| decode(&r.value)).transpose()
    }

    /// The row a reference names: the table comes from its type. A [`crate::Ref`] gives the
    /// row (the database promises it exists); an [`crate::Id`] gives it if it still exists.
    pub fn follow<R: Follow>(&mut self, r: &R) -> Result<R::Output, Error> {
        self.known::<R::Model>()?;
        let key = r.target().to_key();
        let row = self.txn.get(R::Model::TABLE_ID, &key).map(|r| decode(&r.value)).transpose()?;
        R::found(row, &key)
    }

    /// Every row of `B` with a [`crate::Ref`] to `row`, found through the one field of `B`
    /// that refers to `row`'s model (at any depth: a basket's `lines.product`). Fails with
    /// [`Error::AmbiguousReference`] if `B` refers to it through no field, or through several (then
    /// `all_by` names the one you mean).
    pub fn belonging_to<B: Model>(&mut self, row: &impl Model) -> Result<Vec<B>, Error> {
        fn target<M: Model>(_: &M) -> (TableId, &'static str) {
            (M::TABLE_ID, M::NAME)
        }
        let (to, to_name) = target(row);
        self.known::<B>()?;
        let fields: Vec<String> = B::references().into_iter().filter(|r| r.model == to).map(|r| r.index).collect();
        let [index] = fields.as_slice() else {
            return Err(Error::AmbiguousReference { model: B::NAME.to_string(), to: to_name.to_string(), fields });
        };
        self.index_ready::<B>(index)?;
        self.referring_at::<B>(index, &row.primary_key().to_key())
    }

    /// The first row (by primary key) whose index `index` has key `key`: the row, for a
    /// unique index.
    pub fn get_by<I: IndexOn, Q: ToKey + ?Sized>(&mut self, index: I, key: &Q) -> Result<Option<I::Model>, Error>
    where
        I::Key: Borrow<Q>,
    {
        self.ready(&index)?;
        let found = self.txn.index_scan_first(I::Model::TABLE_ID, index.name(), &with_key(&index, key), 1);
        found.into_iter().next().map(|(_, _, r)| decode(&r.value)).transpose()
    }

    /// Every row whose index `index` has key `key`, by primary key. (Rails's `find_by` returns
    /// one record: this returns them all.)
    pub fn all_by<I: IndexOn, Q: ToKey + ?Sized>(&mut self, index: I, key: &Q) -> Result<Vec<I::Model>, Error>
    where
        I::Key: Borrow<Q>,
    {
        self.ready(&index)?;
        let found = self.txn.index_scan_first(I::Model::TABLE_ID, index.name(), &with_key(&index, key), usize::MAX);
        Self::rows(found.into_iter().map(|(_, _, r)| r))
    }

    /// The rows whose primary key lies in `range`, in key order.
    pub fn range<M: Model>(&mut self, range: impl RangeBounds<M::Key>) -> Result<Vec<M>, Error> {
        self.first_n(range, usize::MAX)
    }

    /// The rows whose key in index `index` lies in `range`, in that key's order.
    pub fn range_by<I: IndexOn>(&mut self, index: I, range: impl RangeBounds<I::Key>) -> Result<Vec<I::Model>, Error> {
        self.first_n_by(index, range, usize::MAX)
    }

    /// The first `limit` rows whose primary key lies in `range`, in key order: a page.
    /// Only those rows are read. In a `write`, a page of at most
    /// [`crate::core::envelope::EDGE_LIMIT`] rows conflicts only if what it returned would
    /// change (a row before or among them added, removed or changed); a longer one, or one
    /// beside the transaction's own writes to the model, conflicts with any write to the model.
    pub fn first_n<M: Model>(&mut self, range: impl RangeBounds<M::Key>, limit: usize) -> Result<Vec<M>, Error> {
        self.known::<M>()?;
        let found = self.txn.scan_first(M::TABLE_ID, &key_range(&range), limit);
        Self::rows(found.into_iter().map(|(_, r)| r))
    }

    /// The first `limit` rows whose key in index `index` lies in `range`, in that key's
    /// order (and by primary key among equal ones): a page. The next one starts after the last
    /// row of this one, `tx.first_n_by(ProductIndex::price.after(&price, &id), .., 20)`, so rows
    /// that share a key are neither repeated nor missed ([`crate::Index::after`]). It conflicts
    /// as [`Tx::first_n`] does.
    pub fn first_n_by<I: IndexOn>(&mut self, index: I, range: impl RangeBounds<I::Key>, limit: usize) -> Result<Vec<I::Model>, Error> {
        self.ready(&index)?;
        let found = self.txn.index_scan_first(I::Model::TABLE_ID, index.name(), &index.entries(key_range(&range)), limit);
        Self::rows(found.into_iter().map(|(_, _, r)| r))
    }

    /// The last `limit` rows whose primary key lies in `range`, the last first (so the newest
    /// first, for a serial key): `tx.last_n::<Order>(.., 20)` is the twenty newest orders, and
    /// `tx.last_n::<Order>(..oldest_shown, 20)` the page after it. Only those rows are read, and
    /// it conflicts as [`Tx::first_n`] does.
    pub fn last_n<M: Model>(&mut self, range: impl RangeBounds<M::Key>, limit: usize) -> Result<Vec<M>, Error> {
        self.known::<M>()?;
        let found = self.txn.scan_last(M::TABLE_ID, &key_range(&range), limit);
        Self::rows(found.into_iter().map(|(_, r)| r))
    }

    /// The last `limit` rows whose key in index `index` lies in `range`, the last first (and
    /// among equal keys, the largest primary key first). A customer's twenty newest orders are
    /// `tx.last_n_by(OrderIndex::customer.only(&ann), .., 20)`, and the next twenty
    /// `tx.last_n_by(OrderIndex::customer.only(&ann), ..oldest_shown, 20)`. (Where the rows have
    /// many keys, not one, [`crate::Index::before`] is where the next page starts.) It conflicts
    /// as [`Tx::first_n`] does.
    pub fn last_n_by<I: IndexOn>(&mut self, index: I, range: impl RangeBounds<I::Key>, limit: usize) -> Result<Vec<I::Model>, Error> {
        self.ready(&index)?;
        let found = self.txn.index_scan_last(I::Model::TABLE_ID, index.name(), &index.entries(key_range(&range)), limit);
        Self::rows(found.into_iter().map(|(_, _, r)| r))
    }

    /// The row with the smallest primary key. In a `write`, it conflicts only if another row
    /// becomes the first, or this one changes.
    pub fn first<M: Model>(&mut self) -> Result<Option<M>, Error> {
        Ok(self.first_n(.., 1)?.pop())
    }

    /// The row whose key in index `index` is the smallest in `range` (SQL's `MIN`): the
    /// cheapest product, say. In a `write`, it conflicts only if another row becomes the first,
    /// or this one changes. [`Tx::min_by`] gives the key alone.
    pub fn first_by<I: IndexOn>(&mut self, index: I, range: impl RangeBounds<I::Key>) -> Result<Option<I::Model>, Error> {
        Ok(self.first_n_by(index, range, 1)?.pop())
    }

    /// The row with the largest primary key (the newest, for a serial key), by reading
    /// backwards. In a `write`, it conflicts only if another row becomes the last, or this one
    /// changes.
    pub fn last<M: Model>(&mut self) -> Result<Option<M>, Error> {
        Ok(self.last_n(.., 1)?.pop())
    }

    /// The row whose key in index `index` is the largest in `range` (SQL's `MAX`; among equal
    /// ones, the one with the largest primary key): the latest order of a customer, say. It
    /// conflicts as [`Tx::last`] does. [`Tx::max_by`] gives the key alone.
    pub fn last_by<I: IndexOn>(&mut self, index: I, range: impl RangeBounds<I::Key>) -> Result<Option<I::Model>, Error> {
        Ok(self.last_n_by(index, range, 1)?.pop())
    }

    /// The smallest key of index `index` in `range` (SQL's `MIN`), without reading a row: the
    /// lowest price, say, `tx.min_by(ProductIndex::price, ..)`. In a `write`, it conflicts only
    /// if the smallest key changes. For an index the model describes (as `#[haplak_db::model]`
    /// does), not one narrowed to some of its rows.
    pub fn min_by<M: Model, K: ToKey + DeserializeOwned>(&mut self, index: Index<M, K>, range: impl RangeBounds<K>) -> Result<Option<K>, Error> {
        self.end_key(index, range, End::First)
    }

    /// The largest key of index `index` in `range` (SQL's `MAX`), as [`Tx::min_by`].
    pub fn max_by<M: Model, K: ToKey + DeserializeOwned>(&mut self, index: Index<M, K>, range: impl RangeBounds<K>) -> Result<Option<K>, Error> {
        self.end_key(index, range, End::Last)
    }

    fn end_key<M: Model, K: ToKey + DeserializeOwned>(&mut self, index: Index<M, K>, range: impl RangeBounds<K>, end: End) -> Result<Option<K>, Error> {
        self.ready(&index)?;
        let found = self.txn.index_ends(M::TABLE_ID, index.name(), &index.entries(key_range(&range)), end, 1);
        let Some((key, _)) = found.into_iter().next() else { return Ok(None) };
        key_of::<M, K>(index.name(), &key).map(Some)
    }

    /// Each key of an index in a range, in key order, with how many rows have it (SQL's
    /// `COUNT(*) .. GROUP BY`): the sales of each product, for a dashboard. At most `limit` of
    /// them, a page, as [`Tx::first_n_by`] is a page of rows; the next page starts after the
    /// last key shown. The numbers are kept, so no row is read. In a `write`, it conflicts as a
    /// scan of the range does: it's meant for `read`.
    pub fn groups_by<M: Model, K: ToKey + DeserializeOwned>(&mut self, index: Index<M, K>, range: impl RangeBounds<K>, limit: usize) -> Result<Vec<(K, usize)>, Error> {
        self.ready(&index)?;
        let groups = self.txn.groups(M::TABLE_ID, index.name(), &key_range(&range), limit);
        groups.into_iter().map(|(k, n)| Ok((key_of::<M, K>(index.name(), &k)?, n as usize))).collect()
    }

    /// Each group of a grouped sum in a range, in key order, with its total (SQL's `SUM ..
    /// GROUP BY`): each day's takings, `tx.sums_by(OrderSum::total_pence_by_placed_day, .., 31)`.
    /// A group no row adds to isn't listed. As [`Tx::groups_by`], a page of at most `limit`,
    /// read without reading rows, and conflicting in a `write` as a scan does.
    pub fn sums_by<M: Model, G: ToKey + DeserializeOwned, T: TryFrom<Amount>>(&mut self, sum: Sum<M, G, T>, range: impl RangeBounds<G>, limit: usize) -> Result<Vec<(G, T)>, Error> {
        self.sum_ready(&sum)?;
        let by = sum.by().ok_or_else(|| Error::Invalid(format!("{}'s sum {} isn't grouped: use tx.sum", M::NAME, sum.name())))?;
        let groups = self.txn.sum_groups(M::TABLE_ID, sum.name(), by, &key_range(&range), limit);
        groups.into_iter().map(|(k, t)| Ok((key_of::<M, G>(by, &k)?, total(&sum, t)?))).collect()
    }

    /// Every row, in key order.
    pub fn all<M: Model>(&mut self) -> Result<Vec<M>, Error> {
        self.first_n(.., usize::MAX)
    }

    /// How many rows there are (SQL's `COUNT(*)`), from a number the database keeps: no row
    /// is read, however many there are. In a `write`, it conflicts only if the number has
    /// changed, so not when a row is updated.
    pub fn count<M: Model>(&mut self) -> Result<usize, Error> {
        self.known::<M>()?;
        Ok(self.txn.count(M::TABLE_ID, None) as usize)
    }

    /// How many rows have key `key` in index `index`: a customer's orders, say. As
    /// [`Tx::count`], it is a number the database keeps (unless the index is narrowed to only
    /// some of the rows with that key, which are then read).
    pub fn count_by<I: IndexOn, Q: ToKey + ?Sized>(&mut self, index: I, key: &Q) -> Result<usize, Error>
    where
        I::Key: Borrow<Q>,
    {
        self.ready(&index)?;
        let entries = with_key(&index, key);
        let Some(whole) = entries.whole_key() else {
            return Ok(self.txn.index_scan_first(I::Model::TABLE_ID, index.name(), &entries, usize::MAX).len());
        };
        let of = IndexKey { index: index.name().to_string(), key: whole.clone() };
        Ok(self.txn.count(I::Model::TABLE_ID, Some(&of)) as usize)
    }

    /// The total of a sum over the whole table (SQL's `SUM`): `tx.sum(OrderSum::total_pence)`.
    /// The database keeps it, so no row is read, however many there are. In a `write`, it
    /// conflicts only if the total has changed. An average is this over [`Tx::count`], rounded
    /// as the app chooses.
    pub fn sum<M: Model, T: TryFrom<Amount>>(&mut self, sum: Sum<M, (), T>) -> Result<T, Error> {
        self.sum_ready(&sum)?;
        total(&sum, self.txn.sum(M::TABLE_ID, sum.name(), None))
    }

    /// The total of a grouped sum for one group (SQL's `SUM .. GROUP BY`, for one key): a
    /// day's takings are `tx.sum_by(OrderSum::total_pence_by_placed_day, &day)`. As
    /// [`Tx::sum`], the database keeps it; a group no row is in has a total of 0. An average
    /// is this over [`Tx::count_by`] on the same index and key.
    pub fn sum_by<M: Model, G, Q: ToKey + ?Sized, T: TryFrom<Amount>>(&mut self, sum: Sum<M, G, T>, group: &Q) -> Result<T, Error>
    where
        G: ToKey + Borrow<Q> + ?Sized,
    {
        self.sum_ready(&sum)?;
        let by = sum.by().ok_or_else(|| Error::Invalid(format!("{}'s sum {} isn't grouped: use tx.sum", M::NAME, sum.name())))?;
        let of = IndexKey { index: by.to_string(), key: group.to_key() };
        total(&sum, self.txn.sum(M::TABLE_ID, sum.name(), Some(&of)))
    }

    /// Whether a sum can be read: its model is one of these, and it covers the table.
    fn sum_ready<M: Model, G: ?Sized, T>(&self, sum: &Sum<M, G, T>) -> Result<(), Error> {
        self.known::<M>()?;
        if self.recorded.models.get(&M::TABLE_ID).and_then(|d| d.sums.get(sum.name())).is_some_and(|s| s.building) {
            return Err(Error::SumBuilding { model: M::NAME.to_string(), sum: sum.name().to_string() });
        }
        Ok(())
    }

    /// Whether there are no rows.
    pub fn is_empty<M: Model>(&mut self) -> Result<bool, Error> {
        Ok(self.count::<M>()? == 0)
    }

    /// Whether an index can be used: its model is one of these, and it covers the table.
    fn ready<I: IndexOn>(&self, index: &I) -> Result<(), Error> {
        self.known::<I::Model>()?;
        self.index_ready::<I::Model>(index.name())
    }

    /// A row as written: its key, its value, and its index entries; where it has agreed times
    /// to fill in is declared. Refused if it serialises more `Ref`s than its fields' walk
    /// found: one is inside a struct that isn't `#[haplak_db::embedded]`, so it couldn't be
    /// checked.
    fn parts<M: Model>(&mut self, m: &M) -> Result<(RowKey, crate::core::envelope::Value, Vec<IndexKey>), Error> {
        let (value, serialised) = counting(|| encode(m));
        value?;
        let found = m.reference_keys().len();
        if serialised > found {
            return Err(Error::Invalid(format!(
                "{} holds a Ref inside a struct haplak-db can't see into: add #[haplak_db::embedded] (or #[haplak::embedded]) to that struct",
                M::NAME
            )));
        }
        let Encoded { value, indexes, stamps } = encode_row(m)?;
        let key = m.primary_key().to_key();
        self.txn.declare_stamps(M::TABLE_ID, key.clone(), stamps);
        Ok((key, value, indexes))
    }

    /// Adds a row; fails with [`Error::AlreadyExists`] if its key is taken. A serial model's
    /// counter moves past an id given here (an import's, say), so the next new row's never
    /// collides with it.
    pub fn insert<M: Model>(&mut self, m: M) -> Result<(), Error> {
        self.insert_ref(&m)
    }

    fn insert_ref<M: Model>(&mut self, m: &M) -> Result<(), Error> {
        self.writing::<M>()?;
        let (key, value, idx) = self.parts(m)?;
        self.txn.insert(M::TABLE_ID, key, value, idx).map_err(|e| txn_error(self.schema, e))?;
        self.carry(m);
        self.counted(m)
    }

    /// The next id of serial model `M`, taken: two calls in one transaction give two
    /// consecutive ids. For a row built in steps; [`Tx::insert_serial`] is the usual way.
    ///
    /// It reads and bumps `M`'s counter (a [`crate::Sequence`] row), so two transactions
    /// numbering rows of `M` at once conflict, and one runs again: ids have no gaps, and
    /// are never reused. A table without a counter yet (one that has just become serial)
    /// starts after its largest key.
    pub fn next_id<M: Model>(&mut self) -> Result<u64, Error> {
        self.writing::<M>()?;
        if !M::SERIAL {
            return Err(Error::Invalid(format!("{} has no serial key: mark its key #[primary_key(serial)]", M::NAME)));
        }
        let (next, _) = self.counter::<M>()?;
        let after = next.checked_add(1).ok_or_else(|| Error::Invalid(format!("{} has run out of ids", M::NAME)))?;
        self.put(crate::Sequence { model: M::TABLE_ID, next: after })?;
        Ok(next)
    }

    /// Adds a row of serial model `M`, numbered by the database: `build` gets the next id,
    /// and makes the row with it. Fails with [`Error::AlreadyExists`] if that id is taken (only if
    /// rows were written without moving the counter), and returns the row.
    ///
    /// ```ignore
    /// let ticket = db.write(|tx| tx.insert_serial(|id| Ticket { id, subject: subject.clone() }))?;
    /// ```
    pub fn insert_serial<M: Model>(&mut self, build: impl FnOnce(u64) -> M) -> Result<M, Error> {
        let id = self.next_id::<M>()?;
        let m = build(id);
        if m.serial_id() != Some(id) {
            return Err(Error::Invalid(format!("{} {id}: insert_serial's row must have the id it was given", M::NAME)));
        }
        self.insert_ref(&m)?;
        Ok(m)
    }

    /// `M`'s counter: the next id, and whether its row exists. Without one, after the largest
    /// key (read backwards, which reads the whole table, only this once).
    fn counter<M: Model>(&mut self) -> Result<(u64, bool), Error> {
        if let Some(s) = self.get::<crate::Sequence, _>(&M::TABLE_ID)? {
            return Ok((s.next, true));
        }
        let largest = self.last::<M>()?.and_then(|m| m.serial_id());
        Ok((largest.map_or(Some(1), |k| k.checked_add(1)).unwrap_or(u64::MAX), false))
    }

    /// After writing a row of a serial model with an id it chose: moves the counter past it.
    fn counted<M: Model>(&mut self, m: &M) -> Result<(), Error> {
        let Some(id) = m.serial_id() else { return Ok(()) };
        let (next, exists) = self.counter::<M>()?;
        let wanted = next.max(id.saturating_add(1));
        if !exists || wanted != next {
            self.put(crate::Sequence { model: M::TABLE_ID, next: wanted })?;
        }
        Ok(())
    }

    /// Replaces a row; fails with [`Error::NotFound`] if there is none. Returns the old one.
    pub fn update<M: Model>(&mut self, m: M) -> Result<M, Error> {
        self.writing::<M>()?;
        let (key, value, idx) = self.parts(&m)?;
        let old = self.txn.update(M::TABLE_ID, key, value, idx).map_err(|e| txn_error(self.schema, e))?;
        self.carry(&m);
        decode(&old.value)
    }

    /// Adds or replaces a row. Returns the old one, if any.
    pub fn upsert<M: Model>(&mut self, m: M) -> Result<Option<M>, Error> {
        self.writing::<M>()?;
        let (key, value, idx) = self.parts(&m)?;
        let old = self.txn.upsert(M::TABLE_ID, key, value, idx).map(|old| decode::<M>(&old.value)).transpose()?;
        self.carry(&m);
        self.counted(&m)?;
        Ok(old)
    }

    /// Writes a row without reading it: the last writer wins. It never conflicts, but for
    /// a serial model's, which reads the counter it moves past the row's id.
    pub fn put<M: Model>(&mut self, m: M) -> Result<(), Error> {
        self.writing::<M>()?;
        let (key, value, idx) = self.parts(&m)?;
        self.txn.put(M::TABLE_ID, key, value, idx);
        self.carry(&m);
        self.counted(&m)
    }

    /// Deletes the row with primary key `key`; fails with [`Error::NotFound`] if there is
    /// none. Returns it.
    ///
    /// Checked references to it decide what else happens, in the same transaction: the rows
    /// with a `"cascade"` reference to it are deleted too (and the rows with one to those);
    /// a `"restrict"` reference from any other row makes it fail with [`Error::Referenced`],
    /// deleting nothing; and every `"set_null"` reference is set to `None`. A cascade of more
    /// rows than a transaction can hold fails ([`crate::MAX_COMMAND_BYTES`]), and deletes none.
    pub fn delete<M: Model, Q: ToKey + ?Sized>(&mut self, key: &Q) -> Result<M, Error>
    where
        M::Key: Borrow<Q>,
    {
        self.writing::<M>()?;
        let key = key.to_key();
        if self.txn.get(M::TABLE_ID, &key).is_none() {
            return Err(Error::NotFound { model: M::NAME.to_string() });
        }
        let old = self.delete_with_references(M::TABLE_ID, &key)?;
        decode(&old.value)
    }
}
