//! The redb [`Store`] (used by the applier, inside one write transaction) and [`Snapshot`]
//! (a read transaction, for transactions running on this node).
//!
//! Tables, all prefixed `haplak_db:` so an app may keep its own in the same file:
//!
//! | Table | Key | Value |
//! |---|---|---|
//! | `meta` | `"format"`, `"next_slot"`, `"next_index"`, `"last_time"` (the last applied slot's effective time), `"aborted_from"` (the first slot `aborted` covers) | `u64` |
//! | `table_versions` | `rows:<model>` or `index:<model>:<name>` | the highest version written |
//! | `rows:<model>` | encoded primary key | the row ([`crate::core::rowcodec`]) |
//! | `index:<model>:<name>` (multimap) | encoded secondary key | primary keys |
//! | `schema` | model id | its definition (JSON) |
//! | `schema_history` | (model id, version) | every definition recorded (JSON), for tools |
//! | `aborted` | slot | the positions (`u32`s, big-endian) of the slot's commands that did not commit, if any (duplicates aside) |
//! | `digest` | `"rolling"` | the rolling digest after `next_slot` slots (32 bytes) |
//! | `outcomes` | the command's key | its slot, index and outcome (JSON) |
//! | `outcome_order` | global index | the command's key (to forget the oldest) |
//! | `sums` | model id (`u32`, big-endian), sum name (`u16` length, then the name), group key (none for a sum without `by`) | its total (24 bytes: see `Amount::to_bytes`; never 0) |
//!
//! The core's traits cannot fail, so a redb error is kept (the first one) and reads return
//! nothing after it. Whoever uses the store must check [`RedbStore::error`] before
//! committing, and abandon the transaction if there is one: decisions taken after an error
//! are never committed.

use crate::core::amount::Amount;
use crate::core::envelope::{End, EntryRange, KeyRange, TableId};
use crate::core::key::Key;
use crate::core::rowcodec;
use crate::core::schema::{ModelDef, Schema};
use crate::core::store::{Row, Snapshot, Store, Table};
use redb::{
    MultimapTableDefinition, ReadTransaction, ReadableDatabase, ReadableMultimapTable, ReadableTable, ReadableTableMetadata, TableDefinition, TableError,
    WriteTransaction,
};
use std::cell::RefCell;
use std::ops::Bound;

pub(crate) const META: TableDefinition<&str, u64> = TableDefinition::new("haplak_db:meta");
pub(crate) const VERSIONS: TableDefinition<&str, u64> = TableDefinition::new("haplak_db:table_versions");
pub(crate) const SCHEMA: TableDefinition<u32, &[u8]> = TableDefinition::new("haplak_db:schema");
pub(crate) const DIGEST: TableDefinition<&str, &[u8]> = TableDefinition::new("haplak_db:digest");
pub(crate) const OUTCOMES: TableDefinition<&str, &[u8]> = TableDefinition::new("haplak_db:outcomes");
pub(crate) const OUTCOME_ORDER: TableDefinition<u64, &str> = TableDefinition::new("haplak_db:outcome_order");
pub(crate) const HISTORY: TableDefinition<(u32, u32), &[u8]> = TableDefinition::new("haplak_db:schema_history");
pub(crate) const ABORTED: TableDefinition<u64, &[u8]> = TableDefinition::new("haplak_db:aborted");
/// Each blob rows hold (its 32-byte commitment), and how many rows hold it (8 bytes,
/// big-endian).
pub(crate) const BLOB_REFS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("haplak_db:blob_refs");
/// Each row that holds blobs (its model id, 4 bytes big-endian, then its key), and
/// their commitments (32 bytes each, in order).
pub(crate) const ROW_ITEMS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("haplak_db:row_items");
/// Each sum's totals: see [`sum_prefix`].
pub(crate) const SUMS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("haplak_db:sums");

pub const FORMAT_KEY: &str = "format";
/// The log's format ([`crate::core::envelope::FORMAT`]), as the code that made the file writes
/// it: code that writes another must not join the nodes that read this one.
pub const LOG_FORMAT_KEY: &str = "log_format";
pub(crate) const NEXT_SLOT: &str = "next_slot";
pub(crate) const NEXT_INDEX: &str = "next_index";
pub(crate) const LAST_TIME: &str = "last_time";
pub(crate) const ABORTED_FROM: &str = "aborted_from";

/// The on-disk format of the database file (its tables and row layout). Earlier formats
/// were earlier versions' (see [`crate::STARTS_AFRESH`]).
pub const DB_FORMAT: u64 = 6;

/// A commitment's 32 bytes, from its hex (which `apply` has checked).
fn commitment_bytes(hex: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap_or(0);
    }
    out
}

fn row_items_key(model: TableId, key: &Key) -> Vec<u8> {
    [model.to_be_bytes().as_slice(), key.as_bytes()].concat()
}

/// The start of every key of sum `sum` of `model` in [`SUMS`]: the model id (4 bytes,
/// big-endian), the name's length (2 bytes, big-endian) and the name. The group's key follows.
pub(crate) fn sum_prefix(model: TableId, sum: &str) -> Vec<u8> {
    [model.to_be_bytes().as_slice(), &(sum.len() as u16).to_be_bytes(), sum.as_bytes()].concat()
}

fn total_of(bytes: &[u8]) -> Amount {
    Amount::from_bytes(bytes).unwrap_or_default()
}

fn rows_name(model: TableId) -> String {
    format!("haplak_db:rows:{model}")
}

fn index_name(model: TableId, index: &str) -> String {
    format!("haplak_db:index:{model}:{index}")
}

fn bounds(range: &KeyRange) -> (Bound<&[u8]>, Bound<&[u8]>) {
    (
        range.from.as_ref().map_or(Bound::Unbounded, |k| Bound::Included(k.as_bytes())),
        range.to.as_ref().map_or(Bound::Unbounded, |k| Bound::Excluded(k.as_bytes())),
    )
}

/// The first error met, if any.
#[derive(Default)]
struct FirstError(RefCell<Option<String>>);

impl FirstError {
    fn keep<T: Default, E: std::fmt::Display>(&self, r: Result<T, E>) -> T {
        r.unwrap_or_else(|e| {
            self.0.borrow_mut().get_or_insert_with(|| e.to_string());
            T::default()
        })
    }

    fn failed(&self) -> bool {
        self.0.borrow().is_some()
    }

    fn take(&self) -> Option<String> {
        self.0.borrow_mut().take()
    }
}

/// The applier's view of the database: every change goes into `txn`.
pub struct RedbStore<'t> {
    txn: &'t WriteTransaction,
    error: FirstError,
}

impl<'t> RedbStore<'t> {
    pub fn new(txn: &'t WriteTransaction) -> Self {
        RedbStore { txn, error: FirstError::default() }
    }

    /// The first redb error met, if any: the transaction must then not be committed.
    pub fn error(&self) -> Option<String> {
        self.error.take()
    }

    pub fn meta(&self, key: &str) -> Option<u64> {
        let r = self.txn.open_table(META).and_then(|t| Ok(t.get(key)?.map(|v| v.value()))).map_err(redb::Error::from);
        self.error.keep(r)
    }

    /// The rolling digest after `next_slot` slots (zeros before any).
    pub fn digest(&self) -> [u8; 32] {
        let r = (|| -> Result<[u8; 32], redb::Error> {
            let t = self.txn.open_table(DIGEST)?;
            Ok(t.get("rolling")?.and_then(|v| v.value().try_into().ok()).unwrap_or([0; 32]))
        })();
        self.error.keep(r)
    }

    pub fn set_digest(&self, d: &[u8; 32]) {
        let r = (|| -> Result<(), redb::Error> {
            self.txn.open_table(DIGEST)?.insert("rolling", d.as_slice())?;
            Ok(())
        })();
        self.error.keep(r)
    }

    pub fn set_meta(&self, key: &str, value: u64) {
        let r = self.txn.open_table(META).and_then(|mut t| Ok(t.insert(key, value).map(|_| ())?)).map_err(redb::Error::from);
        self.error.keep(r)
    }
}

/// The primary keys of the first (or last) `limit` rows of `t` in `range`.
fn edge_keys_of<T: ReadableTable<&'static [u8], &'static [u8]>>(t: &T, range: &KeyRange, end: End, limit: usize) -> Result<Vec<Key>, redb::Error> {
    let rows = t.range(bounds(range))?;
    let mut out = Vec::new();
    match end {
        End::First => {
            for item in rows.take(limit) {
                out.push(Key(item?.0.value().to_vec()));
            }
        }
        End::Last => {
            for item in rows.rev().take(limit) {
                out.push(Key(item?.0.value().to_vec()));
            }
        }
    }
    Ok(out)
}

/// The first (or last) `limit` entries of the multimap `t` in `range`, as `(key, value)`.
fn edge_entries_of<T: ReadableMultimapTable<&'static [u8], &'static [u8]>>(t: &T, range: &EntryRange, end: End, limit: usize) -> Result<Vec<(Key, Key)>, redb::Error> {
    let mut out = Vec::new();
    if range.keys().is_empty() || limit == 0 {
        return Ok(out);
    }
    // Entries outside the part of a key's values the range covers are stepped over.
    let take = |k: &[u8], v: &[u8], out: &mut Vec<(Key, Key)>| -> bool {
        let (outside, past) = match end {
            End::First => (range.starts_after(k, v), range.ends_before(k, v)),
            End::Last => (range.ends_before(k, v), range.starts_after(k, v)),
        };
        if outside {
            return true;
        }
        if past {
            return false;
        }
        out.push((Key(k.to_vec()), Key(v.to_vec())));
        out.len() < limit
    };
    let keys = t.range(bounds(range.keys()))?;
    match end {
        End::First => {
            for item in keys {
                let (k, values) = item?;
                for v in values {
                    if !take(k.value(), v?.value(), &mut out) {
                        return Ok(out);
                    }
                }
            }
        }
        End::Last => {
            for item in keys.rev() {
                let (k, values) = item?;
                for v in values.rev() {
                    if !take(k.value(), v?.value(), &mut out) {
                        return Ok(out);
                    }
                }
            }
        }
    }
    Ok(out)
}

impl Store for RedbStore<'_> {
    fn get(&self, model: TableId, key: &Key) -> Option<Row> {
        if self.error.failed() {
            return None;
        }
        let name = rows_name(model);
        let r = (|| -> Result<Option<Row>, String> {
            let t = self.txn.open_table(TableDefinition::<&[u8], &[u8]>::new(&name)).map_err(|e| e.to_string())?;
            let Some(v) = t.get(key.as_bytes()).map_err(|e| e.to_string())? else { return Ok(None) };
            rowcodec::decode(v.value()).map(Some)
        })();
        self.error.keep(r)
    }

    fn index_owners(&self, model: TableId, index: &str, key: &Key) -> Vec<Key> {
        if self.error.failed() {
            return Vec::new();
        }
        let name = index_name(model, index);
        let r = (|| -> Result<Vec<Key>, redb::Error> {
            let t = self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name))?;
            t.get(key.as_bytes())?.map(|v| Ok(Key(v?.value().to_vec()))).collect()
        })();
        self.error.keep(r)
    }

    fn row_count(&self, model: TableId) -> u64 {
        if self.error.failed() {
            return 0;
        }
        let name = rows_name(model);
        let r = self.txn.open_table(TableDefinition::<&[u8], &[u8]>::new(&name)).map_err(redb::Error::from).and_then(|t| Ok(t.len()?));
        self.error.keep(r)
    }

    fn key_count(&self, model: TableId, index: &str, key: &Key) -> u64 {
        if self.error.failed() {
            return 0;
        }
        let name = index_name(model, index);
        let r = (|| -> Result<u64, redb::Error> {
            let t = self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name))?;
            Ok(t.get(key.as_bytes())?.len())
        })();
        self.error.keep(r)
    }

    fn rows_in(&self, model: TableId, range: &KeyRange) -> Vec<(Key, Row)> {
        if self.error.failed() {
            return Vec::new();
        }
        let name = rows_name(model);
        let r = (|| -> Result<Vec<(Key, Row)>, String> {
            let t = self.txn.open_table(TableDefinition::<&[u8], &[u8]>::new(&name)).map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for item in t.range(bounds(range)).map_err(|e| e.to_string())? {
                let (k, v) = item.map_err(|e| e.to_string())?;
                out.push((Key(k.value().to_vec()), rowcodec::decode(v.value())?));
            }
            Ok(out)
        })();
        self.error.keep(r)
    }

    fn index_entries(&self, model: TableId, index: &str) -> Vec<(Key, Key)> {
        if self.error.failed() {
            return Vec::new();
        }
        let name = index_name(model, index);
        let r = (|| -> Result<Vec<(Key, Key)>, redb::Error> {
            let t = self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name))?;
            let mut out = Vec::new();
            for item in t.iter()? {
                let (k, values) = item?;
                for v in values {
                    out.push((Key(k.value().to_vec()), Key(v?.value().to_vec())));
                }
            }
            Ok(out)
        })();
        self.error.keep(r)
    }

    fn edge_keys(&self, model: TableId, range: &KeyRange, end: End, limit: usize) -> Vec<Key> {
        if self.error.failed() {
            return Vec::new();
        }
        let name = rows_name(model);
        let r = (|| -> Result<Vec<Key>, redb::Error> {
            let t = self.txn.open_table(TableDefinition::<&[u8], &[u8]>::new(&name))?;
            edge_keys_of(&t, range, end, limit)
        })();
        self.error.keep(r)
    }

    fn edge_entries(&self, model: TableId, index: &str, range: &EntryRange, end: End, limit: usize) -> Vec<(Key, Key)> {
        if self.error.failed() {
            return Vec::new();
        }
        let name = index_name(model, index);
        let r = (|| -> Result<Vec<(Key, Key)>, redb::Error> {
            let t = self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name))?;
            edge_entries_of(&t, range, end, limit)
        })();
        self.error.keep(r)
    }

    fn sum_total(&self, model: TableId, sum: &str, group: &Key) -> Amount {
        if self.error.failed() {
            return Amount::ZERO;
        }
        let r = (|| -> Result<Amount, redb::Error> {
            let t = self.txn.open_table(SUMS)?;
            let k = [sum_prefix(model, sum).as_slice(), group.as_bytes()].concat();
            Ok(t.get(k.as_slice())?.map_or(Amount::ZERO, |v| total_of(v.value())))
        })();
        self.error.keep(r)
    }

    fn set_sum_total(&mut self, model: TableId, sum: &str, group: &Key, total: Amount) {
        let r = (|| -> Result<(), redb::Error> {
            let mut t = self.txn.open_table(SUMS)?;
            let k = [sum_prefix(model, sum).as_slice(), group.as_bytes()].concat();
            if total.is_zero() {
                t.remove(k.as_slice())?;
            } else {
                t.insert(k.as_slice(), total.to_bytes().as_slice())?;
            }
            Ok(())
        })();
        self.error.keep(r)
    }

    fn sum_totals(&self, model: TableId, sum: &str) -> Vec<(Key, Amount)> {
        if self.error.failed() {
            return Vec::new();
        }
        let r = (|| -> Result<Vec<(Key, Amount)>, redb::Error> {
            let t = self.txn.open_table(SUMS)?;
            let prefix = sum_prefix(model, sum);
            let mut out = Vec::new();
            for item in t.range(prefix.as_slice()..)? {
                let (k, v) = item?;
                let Some(group) = k.value().strip_prefix(prefix.as_slice()) else { break };
                out.push((Key(group.to_vec()), total_of(v.value())));
            }
            Ok(out)
        })();
        self.error.keep(r)
    }

    fn table_version(&self, table: &Table) -> Option<u64> {
        if self.error.failed() {
            return None;
        }
        let r = self.txn.open_table(VERSIONS).and_then(|t| Ok(t.get(table.to_string().as_str())?.map(|v| v.value()))).map_err(redb::Error::from);
        self.error.keep(r)
    }

    fn put(&mut self, model: TableId, key: Key, row: Row) {
        let name = rows_name(model);
        let r = (|| -> Result<(), redb::Error> {
            let mut t = self.txn.open_table(TableDefinition::<&[u8], &[u8]>::new(&name))?;
            t.insert(key.as_bytes(), rowcodec::encode(&row).as_slice())?;
            Ok(())
        })();
        self.error.keep(r)
    }

    fn remove(&mut self, model: TableId, key: &Key) {
        let name = rows_name(model);
        let r = (|| -> Result<(), redb::Error> {
            self.txn.open_table(TableDefinition::<&[u8], &[u8]>::new(&name))?.remove(key.as_bytes())?;
            Ok(())
        })();
        self.error.keep(r)
    }

    fn index_insert(&mut self, model: TableId, index: &str, key: Key, primary: Key) {
        let name = index_name(model, index);
        let r = (|| -> Result<(), redb::Error> {
            self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name))?.insert(key.as_bytes(), primary.as_bytes())?;
            Ok(())
        })();
        self.error.keep(r)
    }

    fn index_remove(&mut self, model: TableId, index: &str, key: &Key, primary: &Key) {
        let name = index_name(model, index);
        let r = (|| -> Result<(), redb::Error> {
            self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name))?.remove(key.as_bytes(), primary.as_bytes())?;
            Ok(())
        })();
        self.error.keep(r)
    }

    fn set_table_version(&mut self, table: Table, version: u64) {
        let r = (|| -> Result<(), redb::Error> {
            self.txn.open_table(VERSIONS)?.insert(table.to_string().as_str(), version)?;
            Ok(())
        })();
        self.error.keep(r)
    }

    fn set_applied_index(&mut self, next: u64) {
        self.set_meta(NEXT_INDEX, next)
    }

    fn row_items(&self, model: TableId, key: &Key) -> Vec<String> {
        if self.error.failed() {
            return Vec::new();
        }
        let r = (|| -> Result<Vec<String>, redb::Error> {
            let t = self.txn.open_table(ROW_ITEMS)?;
            let Some(v) = t.get(row_items_key(model, key).as_slice())? else { return Ok(Vec::new()) };
            Ok(v.value().chunks_exact(32).map(|c| c.iter().map(|b| format!("{b:02x}")).collect()).collect())
        })();
        self.error.keep(r)
    }

    fn set_row_items(&mut self, model: TableId, key: &Key, items: &[String]) {
        let r = (|| -> Result<(), redb::Error> {
            let mut t = self.txn.open_table(ROW_ITEMS)?;
            let k = row_items_key(model, key);
            if items.is_empty() {
                t.remove(k.as_slice())?;
            } else {
                let v: Vec<u8> = items.iter().flat_map(|c| commitment_bytes(c)).collect();
                t.insert(k.as_slice(), v.as_slice())?;
            }
            Ok(())
        })();
        self.error.keep(r)
    }

    fn item_refs(&self, c: &str) -> u64 {
        if self.error.failed() {
            return 0;
        }
        let r = (|| -> Result<u64, redb::Error> {
            let t = self.txn.open_table(BLOB_REFS)?;
            Ok(t.get(commitment_bytes(c).as_slice())?.and_then(|v| v.value().try_into().ok()).map(u64::from_be_bytes).unwrap_or(0))
        })();
        self.error.keep(r)
    }

    fn set_item_refs(&mut self, c: &str, n: u64) {
        let r = (|| -> Result<(), redb::Error> {
            let mut t = self.txn.open_table(BLOB_REFS)?;
            let k = commitment_bytes(c);
            if n == 0 {
                t.remove(k.as_slice())?;
            } else {
                t.insert(k.as_slice(), n.to_be_bytes().as_slice())?;
            }
            Ok(())
        })();
        self.error.keep(r)
    }

    fn model(&self, model: TableId) -> Option<ModelDef> {
        if self.error.failed() {
            return None;
        }
        let r = (|| -> Result<Option<ModelDef>, String> {
            let t = self.txn.open_table(SCHEMA).map_err(|e| e.to_string())?;
            let Some(v) = t.get(model).map_err(|e| e.to_string())? else { return Ok(None) };
            serde_json::from_slice(v.value()).map(Some).map_err(|e| e.to_string())
        })();
        self.error.keep(r)
    }

    fn define(&mut self, model: TableId, def: ModelDef) {
        let r = (|| -> Result<(), redb::Error> {
            let json = serde_json::to_vec(&def).expect("a definition always serialises");
            self.txn.open_table(SCHEMA)?.insert(model, json.as_slice())?;
            // Every version's definition, for tools that compare versions.
            self.txn.open_table(HISTORY)?.insert((model, def.version), json.as_slice())?;
            Ok(())
        })();
        self.error.keep(r)
    }

    fn recorded_schema(&self) -> Schema {
        if self.error.failed() {
            return Schema::default();
        }
        let r = (|| -> Result<Schema, String> {
            let t = self.txn.open_table(SCHEMA).map_err(|e| e.to_string())?;
            let mut schema = Schema::default();
            for item in t.iter().map_err(|e| e.to_string())? {
                let (id, def) = item.map_err(|e| e.to_string())?;
                schema.models.insert(id.value(), serde_json::from_slice(def.value()).map_err(|e| e.to_string())?);
            }
            Ok(schema)
        })();
        self.error.keep(r)
    }
}

/// A consistent, read-only view of the database at some applied position. Holding one
/// keeps its pages alive, so drop it when the transaction is done.
pub struct RedbSnapshot {
    txn: ReadTransaction,
    next_slot: u64,
    next_index: u64,
    error: FirstError,
}

impl RedbSnapshot {
    pub fn new(db: &impl ReadableDatabase) -> Result<RedbSnapshot, String> {
        let txn = db.begin_read().map_err(|e| e.to_string())?;
        let meta = |key: &str| -> Result<u64, String> {
            match txn.open_table(META) {
                Ok(t) => Ok(t.get(key).map_err(|e| e.to_string())?.map_or(0, |v| v.value())),
                Err(TableError::TableDoesNotExist(_)) => Ok(0),
                Err(e) => Err(e.to_string()),
            }
        };
        let (next_slot, next_index) = (meta(NEXT_SLOT)?, meta(NEXT_INDEX)?);
        Ok(RedbSnapshot { txn, next_slot, next_index, error: FirstError::default() })
    }

    /// The number of slots applied when this snapshot was taken.
    pub fn next_slot(&self) -> u64 {
        self.next_slot
    }

    /// A value from the `meta` table (0 if absent).
    pub fn meta(&self, key: &str) -> Result<u64, String> {
        match self.txn.open_table(META) {
            Ok(t) => Ok(t.get(key).map_err(|e| e.to_string())?.map_or(0, |v| v.value())),
            Err(TableError::TableDoesNotExist(_)) => Ok(0),
            Err(e) => Err(e.to_string()),
        }
    }

    /// The effective time of the last slot applied (ms since the Unix epoch; 0 before any,
    /// or if applied by code that didn't record it).
    pub fn last_time(&self) -> Result<u64, String> {
        self.meta(LAST_TIME)
    }

    /// The first slot whose aborted commands are recorded ([`aborted`](Self::aborted)).
    pub fn aborted_from(&self) -> Result<u64, String> {
        self.meta(ABORTED_FROM)
    }

    /// The positions of slot `slot`'s commands that did not commit (duplicates aside), for a
    /// slot at or after [`aborted_from`](Self::aborted_from) and before
    /// [`next_slot`](Self::next_slot).
    pub fn aborted(&self, slot: u64) -> Result<Vec<u32>, String> {
        let t = match self.txn.open_table(ABORTED) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(e) => return Err(e.to_string()),
        };
        let Some(v) = t.get(slot).map_err(|e| e.to_string())? else { return Ok(Vec::new()) };
        Ok(v.value().chunks_exact(4).map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]])).collect())
    }

    /// Every model definition recorded since this table existed, by (model, version).
    pub fn schema_history(&self) -> Result<std::collections::BTreeMap<(TableId, u32), ModelDef>, String> {
        let t = match self.txn.open_table(HISTORY) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Ok(Default::default()),
            Err(e) => return Err(e.to_string()),
        };
        let mut out = std::collections::BTreeMap::new();
        for item in t.iter().map_err(|e| e.to_string())? {
            let (k, v) = item.map_err(|e| e.to_string())?;
            out.insert(k.value(), serde_json::from_slice(v.value()).map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    /// Calls `f` with each of a model's rows, in key order, without holding them all in
    /// memory (unlike [`Snapshot::scan`]). Stops at `f`'s first error.
    pub fn for_each_row(&self, model: TableId, mut f: impl FnMut(Key, Row) -> Result<(), String>) -> Result<(), String> {
        let t = match self.txn.open_table(TableDefinition::<&[u8], &[u8]>::new(&rows_name(model))) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        for item in t.iter().map_err(|e| e.to_string())? {
            let (k, v) = item.map_err(|e| e.to_string())?;
            f(Key(k.value().to_vec()), rowcodec::decode(v.value())?)?;
        }
        Ok(())
    }

    /// The first redb error met while reading, if any: reads after it returned nothing,
    /// so a transaction that met one must not be submitted.
    pub fn error(&self) -> Option<String> {
        self.error.take()
    }

    fn rows(&self, model: TableId) -> Option<redb::ReadOnlyTable<&'static [u8], &'static [u8]>> {
        let name = rows_name(model);
        match self.txn.open_table(TableDefinition::<&[u8], &[u8]>::new(&name)) {
            Ok(t) => Some(t),
            Err(TableError::TableDoesNotExist(_)) => None,
            Err(e) => self.error.keep::<Option<_>, _>(Err(e)),
        }
    }
}

impl Snapshot for RedbSnapshot {
    fn applied_index(&self) -> u64 {
        self.next_index
    }

    fn get(&self, model: TableId, key: &Key) -> Option<Row> {
        let t = self.rows(model)?;
        let r = (|| -> Result<Option<Row>, String> {
            let Some(v) = t.get(key.as_bytes()).map_err(|e| e.to_string())? else { return Ok(None) };
            rowcodec::decode(v.value()).map(Some)
        })();
        self.error.keep(r)
    }

    fn scan(&self, model: TableId, range: &KeyRange) -> Vec<(Key, Row)> {
        self.scan_first(model, range, usize::MAX)
    }

    fn scan_first(&self, model: TableId, range: &KeyRange, limit: usize) -> Vec<(Key, Row)> {
        let Some(t) = self.rows(model) else { return Vec::new() };
        let r = (|| -> Result<Vec<(Key, Row)>, String> {
            let mut out = Vec::new();
            for item in t.range(bounds(range)).map_err(|e| e.to_string())?.take(limit) {
                let (k, v) = item.map_err(|e| e.to_string())?;
                out.push((Key(k.value().to_vec()), rowcodec::decode(v.value())?));
            }
            Ok(out)
        })();
        self.error.keep(r)
    }

    fn scan_last(&self, model: TableId, range: &KeyRange, limit: usize) -> Vec<(Key, Row)> {
        let Some(t) = self.rows(model) else { return Vec::new() };
        let r = (|| -> Result<Vec<(Key, Row)>, String> {
            let mut out = Vec::new();
            for item in t.range(bounds(range)).map_err(|e| e.to_string())?.rev().take(limit) {
                let (k, v) = item.map_err(|e| e.to_string())?;
                out.push((Key(k.value().to_vec()), rowcodec::decode(v.value())?));
            }
            Ok(out)
        })();
        self.error.keep(r)
    }

    fn index_scan(&self, model: TableId, index: &str, range: &KeyRange) -> Vec<(Key, Key)> {
        self.index_scan_first(model, index, &range.clone().into(), usize::MAX)
    }

    fn index_scan_last(&self, model: TableId, index: &str, range: &EntryRange, limit: usize) -> Vec<(Key, Key)> {
        if range.keys().is_empty() {
            return Vec::new();
        }
        let name = index_name(model, index);
        let t = match self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name)) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Vec::new(),
            Err(e) => return self.error.keep::<Vec<_>, _>(Err(e)),
        };
        let r = (|| -> Result<Vec<(Key, Key)>, redb::Error> {
            let mut out = Vec::new();
            for item in t.range(bounds(range.keys()))?.rev() {
                let (k, values) = item?;
                for v in values.rev() {
                    let v = v?;
                    if range.ends_before(k.value(), v.value()) {
                        continue;
                    }
                    if out.len() == limit || range.starts_after(k.value(), v.value()) {
                        return Ok(out);
                    }
                    out.push((Key(k.value().to_vec()), Key(v.value().to_vec())));
                }
            }
            Ok(out)
        })();
        self.error.keep(r)
    }

    fn index_scan_first(&self, model: TableId, index: &str, range: &EntryRange, limit: usize) -> Vec<(Key, Key)> {
        if range.keys().is_empty() {
            return Vec::new();
        }
        let name = index_name(model, index);
        let t = match self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name)) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Vec::new(),
            Err(e) => return self.error.keep::<Vec<_>, _>(Err(e)),
        };
        let r = (|| -> Result<Vec<(Key, Key)>, redb::Error> {
            let mut out = Vec::new();
            for item in t.range(bounds(range.keys()))? {
                let (k, values) = item?;
                // redb can't start part of the way through a key's values, so those before the
                // range are stepped over (their rows aren't read).
                for v in values {
                    let v = v?;
                    if range.starts_after(k.value(), v.value()) {
                        continue;
                    }
                    if out.len() == limit || range.ends_before(k.value(), v.value()) {
                        return Ok(out);
                    }
                    out.push((Key(k.value().to_vec()), Key(v.value().to_vec())));
                }
            }
            Ok(out)
        })();
        self.error.keep(r)
    }

    /// redb keeps each table's length in its header, so no row is read.
    fn row_count(&self, model: TableId) -> u64 {
        self.rows(model).map_or(0, |t| self.error.keep(t.len()))
    }

    /// Nor here: redb keeps how many values each key of a multimap has.
    fn index_groups(&self, model: TableId, index: &str, range: &KeyRange, limit: usize) -> Vec<(Key, u64)> {
        let name = index_name(model, index);
        let t = match self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name)) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Vec::new(),
            Err(e) => return self.error.keep::<Vec<(Key, u64)>, _>(Err(e)),
        };
        let r = (|| -> Result<Vec<(Key, u64)>, redb::Error> {
            let mut out = Vec::new();
            for item in t.range(bounds(range))? {
                if out.len() == limit {
                    break;
                }
                let (k, values) = item?;
                out.push((Key(k.value().to_vec()), values.len()));
            }
            Ok(out)
        })();
        self.error.keep(r)
    }

    /// Nor here: redb keeps how many values each key of a multimap has.
    fn key_count(&self, model: TableId, index: &str, key: &Key) -> u64 {
        let name = index_name(model, index);
        match self.txn.open_multimap_table(MultimapTableDefinition::<&[u8], &[u8]>::new(&name)) {
            Ok(t) => self.error.keep(t.get(key.as_bytes()).map(|v| v.len())),
            Err(TableError::TableDoesNotExist(_)) => 0,
            Err(e) => self.error.keep::<u64, _>(Err(e)),
        }
    }

    fn sum_total(&self, model: TableId, sum: &str, group: &Key) -> Amount {
        let t = match self.txn.open_table(SUMS) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Amount::ZERO,
            Err(e) => return self.error.keep::<Amount, _>(Err(e)),
        };
        let k = [sum_prefix(model, sum).as_slice(), group.as_bytes()].concat();
        self.error.keep(t.get(k.as_slice()).map(|v| v.map_or(Amount::ZERO, |v| total_of(v.value()))))
    }

    fn sum_groups(&self, model: TableId, sum: &str, range: &KeyRange, limit: usize) -> Vec<(Key, Amount)> {
        let t = match self.txn.open_table(SUMS) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Vec::new(),
            Err(e) => return self.error.keep::<Vec<(Key, Amount)>, _>(Err(e)),
        };
        let prefix = sum_prefix(model, sum);
        let at = |k: &Option<Key>| k.as_ref().map(|k| [prefix.as_slice(), k.as_bytes()].concat());
        let (from, to) = (at(&range.from).unwrap_or_else(|| prefix.clone()), at(&range.to));
        let r = (|| -> Result<Vec<(Key, Amount)>, redb::Error> {
            let mut out = Vec::new();
            for item in t.range(from.as_slice()..)? {
                let (k, v) = item?;
                let k = k.value();
                if out.len() == limit || to.as_deref().is_some_and(|to| k >= to) {
                    break;
                }
                let Some(group) = k.strip_prefix(prefix.as_slice()) else { break };
                out.push((Key(group.to_vec()), total_of(v.value())));
            }
            Ok(out)
        })();
        self.error.keep(r)
    }

    fn schema(&self) -> Schema {
        let t = match self.txn.open_table(SCHEMA) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Schema::default(),
            Err(e) => return self.error.keep::<Schema, _>(Err(e)),
        };
        let r = (|| -> Result<Schema, String> {
            let mut schema = Schema::default();
            for item in t.iter().map_err(|e| e.to_string())? {
                let (id, def) = item.map_err(|e| e.to_string())?;
                schema.models.insert(id.value(), serde_json::from_slice(def.value()).map_err(|e| e.to_string())?);
            }
            Ok(schema)
        })();
        self.error.keep(r)
    }
}
