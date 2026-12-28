//! What validation and apply need from storage, as traits, so that the same rules run on
//! redb in production and on [`super::memstore::MemStore`] in tests and simulations.
//!
//! Pure: the traits and types only.

use crate::pure::amount::Amount;
use super::envelope::{End, EntryRange, IndexKey, KeyRange, TableId, Value};
use super::key::Key;
use super::schema::{ModelDef, Schema};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// A stored row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// The global index of the command that last wrote it.
    pub version: u64,
    /// The version of the model it was written as (0: unknown, written without one by
    /// byte-level code).
    pub model_version: u32,
    pub value: Value,
    /// Its secondary keys, kept with it so that an update or removal can delete the old
    /// index entries without decoding the value.
    pub indexes: Vec<IndexKey>,
    /// Its value for each of the model's sums, kept likewise, so that an update or removal
    /// can take the old values off the totals.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sums: BTreeMap<String, Amount>,
}

/// A model's rows, or one of its secondary indexes: what a scan covers, and what has a
/// version for scan validation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Table {
    Rows(TableId),
    Index(TableId, String),
}

impl fmt::Display for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Table::Rows(m) => write!(f, "rows:{m}"),
            Table::Index(m, i) => write!(f, "index:{m}:{i}"),
        }
    }
}

/// A consistent, read-only view of the database, as a transaction runs against it.
pub trait Snapshot {
    /// How many commands had been applied when this snapshot was taken. Every row version
    /// it shows is below this.
    fn applied_index(&self) -> u64;

    fn get(&self, model: TableId, key: &Key) -> Option<Row>;

    /// A model's rows in `range`, in key order.
    fn scan(&self, model: TableId, range: &KeyRange) -> Vec<(Key, Row)>;

    /// A secondary index's entries with keys in `range`, as `(secondary key, primary key)`,
    /// in that order.
    fn index_scan(&self, model: TableId, index: &str, range: &KeyRange) -> Vec<(Key, Key)>;

    /// The first `limit` of [`Snapshot::scan`]'s rows. A store that can stop reading early
    /// overrides it.
    fn scan_first(&self, model: TableId, range: &KeyRange, limit: usize) -> Vec<(Key, Row)> {
        let mut rows = self.scan(model, range);
        rows.truncate(limit);
        rows
    }

    /// The first `limit` of an index's entries in `range`, in [`Snapshot::index_scan`]'s
    /// order. A store that can stop reading early overrides it.
    fn index_scan_first(&self, model: TableId, index: &str, range: &EntryRange, limit: usize) -> Vec<(Key, Key)> {
        let mut entries = self.index_scan(model, index, range.keys());
        entries.retain(|(sk, pk)| range.contains(sk, pk));
        entries.truncate(limit);
        entries
    }

    /// The last `limit` of [`Snapshot::scan`]'s rows, the last first. A store that can read
    /// backwards overrides it.
    fn scan_last(&self, model: TableId, range: &KeyRange, limit: usize) -> Vec<(Key, Row)> {
        let mut rows = self.scan(model, range);
        rows.reverse();
        rows.truncate(limit);
        rows
    }

    /// The last `limit` of an index's entries in `range`, the last first. A store that can
    /// read backwards overrides it.
    fn index_scan_last(&self, model: TableId, index: &str, range: &EntryRange, limit: usize) -> Vec<(Key, Key)> {
        let mut entries = self.index_scan(model, index, range.keys());
        entries.retain(|(sk, pk)| range.contains(sk, pk));
        entries.reverse();
        entries.truncate(limit);
        entries
    }

    /// How many rows a model has. A store that keeps the number overrides it.
    fn row_count(&self, model: TableId) -> u64 {
        self.scan(model, &KeyRange::all()).len() as u64
    }

    /// How many rows have `key` in `index`. A store that keeps the number overrides it.
    fn key_count(&self, model: TableId, index: &str, key: &Key) -> u64 {
        self.index_scan(model, index, &KeyRange::only(key)).len() as u64
    }

    /// The total of sum `sum` of `model` for group `group` (the empty key for a sum without
    /// `by`): 0 if no row adds to it.
    fn sum_total(&self, model: TableId, sum: &str, group: &Key) -> Amount;

    /// The first `limit` groups of sum `sum` of `model` with keys in `range` and a total
    /// (never 0), in key order, with their totals.
    fn sum_groups(&self, model: TableId, sum: &str, range: &KeyRange, limit: usize) -> Vec<(Key, Amount)>;

    /// The first `limit` keys of `index` in `range`, in key order, each with how many rows have
    /// it. A store that keeps the numbers overrides it.
    fn index_groups(&self, model: TableId, index: &str, range: &KeyRange, limit: usize) -> Vec<(Key, u64)> {
        let mut out: Vec<(Key, u64)> = Vec::new();
        for (sk, _) in self.index_scan(model, index, range) {
            if let Some((k, n)) = out.last_mut()
                && *k == sk
            {
                *n += 1;
            } else if out.len() == limit {
                break;
            } else {
                out.push((sk, 1));
            }
        }
        out
    }

    /// The schema recorded so far.
    fn schema(&self) -> Schema;
}

/// The state the applier changes. Its methods are called only by `apply`, in log order.
pub trait Store {
    fn get(&self, model: TableId, key: &Key) -> Option<Row>;

    /// The primary keys whose rows have `key` in `index`.
    fn index_owners(&self, model: TableId, index: &str, key: &Key) -> Vec<Key>;

    /// How many rows a model has.
    fn row_count(&self, model: TableId) -> u64;

    /// How many rows have `key` in `index`.
    fn key_count(&self, model: TableId, index: &str, key: &Key) -> u64;

    /// A model's rows in `range`, in key order (for schema transactions, which check or
    /// change a whole table).
    fn rows_in(&self, model: TableId, range: &KeyRange) -> Vec<(Key, Row)>;

    /// An index's entries, as `(secondary key, primary key)`.
    fn index_entries(&self, model: TableId, index: &str) -> Vec<(Key, Key)>;

    /// The primary keys of the first (or last, the last first) `limit` of a model's rows in
    /// `range`, for an [`super::envelope::Read::Edge`]. A store that can stop reading early
    /// overrides it.
    fn edge_keys(&self, model: TableId, range: &KeyRange, end: End, limit: usize) -> Vec<Key> {
        let mut keys: Vec<Key> = self.rows_in(model, range).into_iter().map(|(k, _)| k).collect();
        if end == End::Last {
            keys.reverse();
        }
        keys.truncate(limit);
        keys
    }

    /// The first (or last, the last first) `limit` of an index's entries in `range`, as
    /// `(secondary key, primary key)`. A store that can stop reading early overrides it.
    fn edge_entries(&self, model: TableId, index: &str, range: &EntryRange, end: End, limit: usize) -> Vec<(Key, Key)> {
        let mut entries: Vec<(Key, Key)> = self.index_entries(model, index).into_iter().filter(|(sk, pk)| range.contains(sk, pk)).collect();
        entries.sort();
        if end == End::Last {
            entries.reverse();
        }
        entries.truncate(limit);
        entries
    }

    /// The total of sum `sum` of `model` for group `group` (the empty key for a sum without
    /// `by`): 0 if no row adds to it.
    fn sum_total(&self, model: TableId, sum: &str, group: &Key) -> Amount;

    /// Sets it (0: forgets the group).
    fn set_sum_total(&mut self, model: TableId, sum: &str, group: &Key, total: Amount);

    /// Every group of sum `sum` of `model` with a total, in key order.
    fn sum_totals(&self, model: TableId, sum: &str) -> Vec<(Key, Amount)>;

    /// The highest row version written in `table`, if anything has been.
    fn table_version(&self, table: &Table) -> Option<u64>;

    fn put(&mut self, model: TableId, key: Key, row: Row);

    fn remove(&mut self, model: TableId, key: &Key);

    fn index_insert(&mut self, model: TableId, index: &str, key: Key, primary: Key);

    fn index_remove(&mut self, model: TableId, index: &str, key: &Key, primary: &Key);

    fn set_table_version(&mut self, table: Table, version: u64);

    /// Records that commands up to (not including) `next` have been applied.
    fn set_applied_index(&mut self, next: u64);

    /// A model's recorded definition.
    fn model(&self, model: TableId) -> Option<ModelDef>;

    /// Records a model's definition.
    fn define(&mut self, model: TableId, def: ModelDef);

    /// Every recorded definition (for the checks on references, which need the models that
    /// refer to a removed row's).
    fn recorded_schema(&self) -> Schema;

    /// The blobs (commitments, as hex, sorted) that row `key` of `model` holds, as
    /// the write that put it declared.
    fn row_items(&self, model: TableId, key: &Key) -> Vec<String>;

    /// Records them (none: forgets the row's entry).
    fn set_row_items(&mut self, model: TableId, key: &Key, items: &[String]);

    /// How many rows hold blob `c` (as hex).
    fn item_refs(&self, c: &str) -> u64;

    /// Records it (0: forgets the item).
    fn set_item_refs(&mut self, c: &str, n: u64);
}
