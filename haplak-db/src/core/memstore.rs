//! An in-memory [`Store`] and [`Snapshot`], for tests, property checks and simulations.
//! Everything is in `BTreeMap`s, so iteration order, and so `apply`, is deterministic, and
//! a clone is a snapshot.
//!
//! Pure: no IO, clocks or threads.

use crate::core::amount::Amount;
use super::envelope::{KeyRange, TableId};
use super::key::Key;
use super::schema::{ModelDef, Schema};
use super::store::{Row, Snapshot, Store, Table};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemStore {
    applied: u64,
    rows: BTreeMap<TableId, BTreeMap<Key, Row>>,
    /// `(model, index)` to its `(secondary key, primary key)` entries.
    indexes: BTreeMap<(TableId, String), BTreeSet<(Key, Key)>>,
    versions: BTreeMap<Table, u64>,
    schema: Schema,
    /// The blobs each row holds, how many rows hold each.
    row_items: BTreeMap<(TableId, Key), Vec<String>>,
    item_refs: BTreeMap<String, u64>,
    /// `(model, sum, group)` to its total (none of them 0).
    sums: BTreeMap<(TableId, String, Key), Amount>,
}

impl MemStore {
    /// A store whose schema is already `schema` (as if a schema transaction had recorded it),
    /// for tests.
    pub fn with_schema(schema: &Schema) -> MemStore {
        MemStore { schema: schema.clone(), ..MemStore::default() }
    }

    /// Every row of `model`, in key order.
    pub fn rows(&self, model: TableId) -> impl Iterator<Item = (&Key, &Row)> {
        self.rows.get(&model).into_iter().flatten()
    }

    /// Checks that the indexes hold exactly the secondary keys the rows record.
    pub fn check_indexes(&self) -> Result<(), String> {
        let mut expected: BTreeMap<(TableId, String), BTreeSet<(Key, Key)>> = BTreeMap::new();
        for (model, rows) in &self.rows {
            for (pk, row) in rows {
                for ik in &row.indexes {
                    expected.entry((*model, ik.index.clone())).or_default().insert((ik.key.clone(), pk.clone()));
                }
            }
        }
        let actual: BTreeMap<_, _> = self.indexes.iter().filter(|(_, e)| !e.is_empty()).map(|(k, v)| (k.clone(), v.clone())).collect();
        if actual == expected { Ok(()) } else { Err(format!("indexes {actual:?}, rows say {expected:?}")) }
    }

    /// Checks that the totals are exactly what the rows' values add up to, and that rows keep
    /// values only for the sums their models have.
    pub fn check_sums(&self) -> Result<(), String> {
        let mut expected: BTreeMap<(TableId, String, Key), Amount> = BTreeMap::new();
        for (model, rows) in &self.rows {
            let sums = self.schema.models.get(model).map(|d| d.sums.clone()).unwrap_or_default();
            for (pk, row) in rows {
                for (name, &v) in &row.sums {
                    let Some(def) = sums.get(name) else { return Err(format!("row {} of model {model} keeps a value for sum {name:?}, which it doesn't have", pk.to_hex())) };
                    let groups: Vec<Key> = match &def.by {
                        None => vec![Key::default()],
                        Some(by) => row.indexes.iter().filter(|ik| &ik.index == by).map(|ik| ik.key.clone()).collect(),
                    };
                    for g in groups {
                        *expected.entry((*model, name.clone(), g)).or_default() += v;
                    }
                }
            }
        }
        expected.retain(|_, t| !t.is_zero());
        if self.sums == expected { Ok(()) } else { Err(format!("totals {:?}, rows say {expected:?}", self.sums)) }
    }
}

impl Snapshot for MemStore {
    fn applied_index(&self) -> u64 {
        self.applied
    }

    fn get(&self, model: TableId, key: &Key) -> Option<Row> {
        self.rows.get(&model)?.get(key).cloned()
    }

    fn scan(&self, model: TableId, range: &KeyRange) -> Vec<(Key, Row)> {
        self.rows(model).filter(|(k, _)| range.contains(k)).map(|(k, r)| (k.clone(), r.clone())).collect()
    }

    fn index_scan(&self, model: TableId, index: &str, range: &KeyRange) -> Vec<(Key, Key)> {
        let Some(entries) = self.indexes.get(&(model, index.to_string())) else { return Vec::new() };
        entries.iter().filter(|(sk, _)| range.contains(sk)).cloned().collect()
    }

    fn sum_total(&self, model: TableId, sum: &str, group: &Key) -> Amount {
        Store::sum_total(self, model, sum, group)
    }

    fn sum_groups(&self, model: TableId, sum: &str, range: &KeyRange, limit: usize) -> Vec<(Key, Amount)> {
        Store::sum_totals(self, model, sum).into_iter().filter(|(g, _)| range.contains(g)).take(limit).collect()
    }

    fn schema(&self) -> Schema {
        self.schema.clone()
    }
}

impl Store for MemStore {
    fn get(&self, model: TableId, key: &Key) -> Option<Row> {
        Snapshot::get(self, model, key)
    }

    fn index_owners(&self, model: TableId, index: &str, key: &Key) -> Vec<Key> {
        self.index_scan(model, index, &KeyRange::only(key)).into_iter().map(|(_, pk)| pk).collect()
    }

    fn row_count(&self, model: TableId) -> u64 {
        Snapshot::row_count(self, model)
    }

    fn key_count(&self, model: TableId, index: &str, key: &Key) -> u64 {
        Snapshot::key_count(self, model, index, key)
    }

    fn rows_in(&self, model: TableId, range: &KeyRange) -> Vec<(Key, Row)> {
        Snapshot::scan(self, model, range)
    }

    fn index_entries(&self, model: TableId, index: &str) -> Vec<(Key, Key)> {
        self.index_scan(model, index, &KeyRange::all())
    }

    fn sum_total(&self, model: TableId, sum: &str, group: &Key) -> Amount {
        self.sums.get(&(model, sum.to_string(), group.clone())).copied().unwrap_or_default()
    }

    fn set_sum_total(&mut self, model: TableId, sum: &str, group: &Key, total: Amount) {
        let id = (model, sum.to_string(), group.clone());
        if total.is_zero() {
            self.sums.remove(&id);
        } else {
            self.sums.insert(id, total);
        }
    }

    fn sum_totals(&self, model: TableId, sum: &str) -> Vec<(Key, Amount)> {
        self.sums.iter().filter(|((m, s, _), _)| *m == model && s == sum).map(|((_, _, g), t)| (g.clone(), *t)).collect()
    }

    fn table_version(&self, table: &Table) -> Option<u64> {
        self.versions.get(table).copied()
    }

    fn put(&mut self, model: TableId, key: Key, row: Row) {
        self.rows.entry(model).or_default().insert(key, row);
    }

    fn remove(&mut self, model: TableId, key: &Key) {
        if let Some(rows) = self.rows.get_mut(&model) {
            rows.remove(key);
            if rows.is_empty() {
                self.rows.remove(&model);
            }
        }
    }

    fn index_insert(&mut self, model: TableId, index: &str, key: Key, primary: Key) {
        self.indexes.entry((model, index.to_string())).or_default().insert((key, primary));
    }

    fn index_remove(&mut self, model: TableId, index: &str, key: &Key, primary: &Key) {
        let id = (model, index.to_string());
        if let Some(entries) = self.indexes.get_mut(&id) {
            entries.remove(&(key.clone(), primary.clone()));
            if entries.is_empty() {
                self.indexes.remove(&id);
            }
        }
    }

    fn set_table_version(&mut self, table: Table, version: u64) {
        self.versions.insert(table, version);
    }

    fn set_applied_index(&mut self, next: u64) {
        self.applied = next;
    }

    fn model(&self, model: TableId) -> Option<ModelDef> {
        self.schema.models.get(&model).cloned()
    }

    fn define(&mut self, model: TableId, def: ModelDef) {
        self.schema.models.insert(model, def);
    }

    fn recorded_schema(&self) -> Schema {
        self.schema.clone()
    }

    fn row_items(&self, model: TableId, key: &Key) -> Vec<String> {
        self.row_items.get(&(model, key.clone())).cloned().unwrap_or_default()
    }

    fn set_row_items(&mut self, model: TableId, key: &Key, items: &[String]) {
        if items.is_empty() {
            self.row_items.remove(&(model, key.clone()));
        } else {
            self.row_items.insert((model, key.clone()), items.to_vec());
        }
    }

    fn item_refs(&self, c: &str) -> u64 {
        self.item_refs.get(c).copied().unwrap_or_default()
    }

    fn set_item_refs(&mut self, c: &str, n: u64) {
        if n == 0 {
            self.item_refs.remove(c);
        } else {
            self.item_refs.insert(c.to_string(), n);
        }
    }
}

impl MemStore {
    /// How many rows hold each blob (commitments, as hex).
    pub fn item_refs(&self) -> &BTreeMap<String, u64> {
        &self.item_refs
    }
}
