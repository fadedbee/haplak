//! Validating and applying one decided transaction: the rules every node runs, in log
//! order, on the same commands, so every node reaches the same outcome and holds the same
//! contents.
//!
//! A **schema transaction** (an envelope with `define` or `finish`, and no reads or writes)
//! records model definitions, or finishes migrations. For each model it defines:
//!
//! - not yet defined: the definition is recorded;
//! - defined with the same version: the same definition is a no-op (two nodes opening with
//!   the same models at once is harmless); a different one makes the command a
//!   `SchemaMismatch`, and nothing is recorded (two releases disagree about a model). A
//!   recorded definition without a fields fingerprint (from before fingerprints existed)
//!   gets the one the command carries; a different fingerprint is a mismatch;
//! - defined with an older version: the newer one is recorded. An index it adds starts
//!   **building** if the table has rows (queries on it are refused until the migration
//!   finishes), an index it drops is deleted, and an index cannot change whether it is
//!   unique, nor what its keys are made from (drop it, and add it under another name). If the
//!   table has rows, the definition also records the oldest version they may be of: a
//!   migration is in progress until it finishes, whether or not it adds an index;
//! - defined with a newer version: a no-op (the schema never goes back; code that only knows
//!   the older version still applies, byte for byte, but cannot read newer rows).
//!
//! An index may be a **checked reference** to another model (its keys are that model's
//! primary keys). A definition naming a model that the schema, as the command leaves it,
//! doesn't have is `Invalid`. When an index that covers its table (not building) becomes
//! checked, or checks another model, its entries must all name rows that exist; otherwise the
//! command is `Dangling`, and nothing is recorded (clean them up first, with code that
//! doesn't check them).
//!
//! For each model it **finishes**: if every row has been rewritten as the recorded version
//! (see `Database::migrate`), its building indexes are ready, and no older version is
//! recorded; otherwise the command is
//! `Invalid` (some node wrote an older row meanwhile), and the migration carries on. A
//! building index that is a checked reference must then name only rows that exist, or the
//! command is `Dangling`.
//!
//! A write names the model version it was written as (0: byte-level code, which names
//! none). It must not be newer than the recorded version, nor older unless a migration of the
//! model is in progress: once a migration has finished, code that only knows an older version
//! can no longer write that model. During a migration, an older write's keys for indexes the
//! new version dropped are ignored.
//!
//! For any other command at global index `i`, in a slot whose agreed time is `t`:
//!
//! 0. **Fill in its agreed times** (`core/stamp.rs`): each place a write names takes `t`.
//!    A place that holds no placeholder, or is in the key of a unique index or a checked
//!    reference, makes the command `Invalid`.
//! 1. **Check the writes** against the recorded schema: a write to a model, or a secondary key in an
//!    index, that the schema does not have makes the command `Invalid`, as does a row giving
//!    the same entry of an index twice. (A row may have several entries in one index: a
//!    basket's `lines.product`, one per product.)
//! 2. **Validate the reads** against the current state: a `Get` holds if the row's version
//!    is still the one recorded (or there is still no row); a `Scan` holds if nothing in
//!    its model (and, for an index scan, the index) has been written at or after its
//!    snapshot's `since`; a `Count` holds if the number of rows is still the one seen. The
//!    first that fails makes the command a `Conflict`.
//! 3. **Check unique indexes** against the state the writes would leave: a key may belong to
//!    at most one row, counting rows this command rewrites or removes as it leaves them
//!    (so two rows may swap a unique key in one transaction).
//! 4. **Check references** against the state the writes would leave: every entry of a checked
//!    reference's index (one not building) names a row of the referenced model that exists.
//!    Each row written has its checked keys looked up, and each row removed has every checked
//!    index that refers to its model probed for its key. The first that fails makes the
//!    command `Dangling`. (So rows referring to each other can be written, or removed,
//!    together; the applier never edits a row to clear a reference: the transaction must.)
//! 5. **Apply the writes,** each row taking `i` as its version, and every table it touches
//!    likewise.
//!
//! Whatever the outcome, the store then records that `i + 1` commands have been applied.
//! A command's writes are applied in key order; if a key is written twice, the last write
//! counts.
//!
//! Pure: everything goes through the [`Store`] trait.

use super::envelope::{DecodeError, Envelope, IndexKey, KeyRange, TableId, Read, Write, FORMAT};
use super::key::Key;
use super::schema::{ModelDef, Schema};
use super::store::{Row, Store, Table};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What became of a decided transaction: the same on every node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Its writes were applied.
    Committed,
    /// A read no longer held at its log position: nothing was applied, and the submitter
    /// runs the transaction again on a fresh snapshot.
    Conflict { read: Read },
    /// A unique index would have had two rows with one key: nothing was applied.
    UniqueViolation { model: TableId, index: String },
    /// A checked reference (index `index` of `model`) would have named a row that doesn't
    /// exist, its primary key `key`: nothing was applied (or, for a schema transaction,
    /// recorded).
    Dangling { model: TableId, index: String, key: Key },
    /// A schema transaction defined a model differently from its recorded definition of
    /// the same version: nothing was recorded.
    SchemaMismatch { model: TableId },
    /// Not a transaction this code would write (bad JSON, an unknown model or index):
    /// nothing was applied.
    Invalid { reason: String },
}

/// One row a committed transaction changed: what it was and what it is (`None`: no row).
/// The applier hands these to watchers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub model: TableId,
    pub key: Key,
    pub old: Option<Row>,
    pub new: Option<Row>,
}

/// A command this node cannot apply without guessing: it must stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Halt {
    /// A transaction format this code doesn't apply: newer, or haplak 0.1's.
    UnknownFormat(u32),
}

impl std::fmt::Display for Halt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Halt::UnknownFormat(v) if *v < FORMAT => write!(f, "transaction format {v}: {}", crate::STARTS_AFRESH),
            Halt::UnknownFormat(v) => write!(f, "transaction format {v} is newer than this code (format {FORMAT})"),
        }
    }
}

/// Decodes and applies the command at global index `index`, in a slot whose agreed time is
/// `time` (ms since 1970).
pub fn apply_command<S: Store>(store: &mut S, index: u64, time: u64, text: &str) -> Result<Outcome, Halt> {
    apply_command_with(store, index, time, text, None)
}

/// As [`apply_command`], adding the rows a committed transaction changed to `changes`.
pub fn apply_command_with<S: Store>(store: &mut S, index: u64, time: u64, text: &str, changes: Option<&mut Vec<Change>>) -> Result<Outcome, Halt> {
    match Envelope::decode(text) {
        Ok(e) => Ok(apply_with(store, index, time, &e, changes)),
        Err(DecodeError::UnknownFormat(f)) => Err(Halt::UnknownFormat(f)),
        Err(DecodeError::Malformed(reason)) => {
            store.set_applied_index(index + 1);
            Ok(Outcome::Invalid { reason })
        }
    }
}

/// Records that the command at `index` was not applied (haplak-consensus flagged it a duplicate).
pub fn skip<S: Store>(store: &mut S, index: u64) {
    store.set_applied_index(index + 1);
}

/// Validates and applies one decoded transaction at global index `index`, in a slot whose
/// agreed time is `time` (ms since 1970).
pub fn apply<S: Store>(store: &mut S, index: u64, time: u64, e: &Envelope) -> Outcome {
    apply_with(store, index, time, e, None)
}

/// As [`apply`], adding the rows a committed transaction changed to `changes`.
pub fn apply_with<S: Store>(store: &mut S, index: u64, time: u64, e: &Envelope, changes: Option<&mut Vec<Change>>) -> Outcome {
    if !e.has_stamps() {
        return apply_stamped(store, index, e, changes);
    }
    match e.clone().stamped(time) {
        Ok(e) => apply_stamped(store, index, &e, changes),
        Err(reason) => {
            store.set_applied_index(index + 1);
            Outcome::Invalid { reason }
        }
    }
}

fn apply_stamped<S: Store>(store: &mut S, index: u64, e: &Envelope, changes: Option<&mut Vec<Change>>) -> Outcome {
    let declared = e.writes.iter().flat_map(|w| match w {
        Write::Put { items, .. } => items.as_slice(),
        Write::Remove { .. } => &[],
    });
    let outcome = if let Some(bad) = declared.into_iter().find(|h| !is_commitment(h)) {
        Outcome::Invalid { reason: format!("{bad:?} is not a blob's commitment") }
    } else if !e.is_schema() {
        let outcome = decide(store, e);
        if outcome == Outcome::Committed {
            write(store, index, &finals(e), changes);
        }
        outcome
    } else {
        schema(store, e)
    };
    store.set_applied_index(index + 1);
    outcome
}

/// A commitment as hex: 64 lowercase hex digits.
fn is_commitment(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A schema transaction: every definition, and every migration to finish, is checked before
/// anything is recorded.
fn schema<S: Store>(store: &mut S, e: &Envelope) -> Outcome {
    if !e.reads.is_empty() || !e.writes.is_empty() {
        return Outcome::Invalid { reason: "a schema transaction has no reads or writes".into() };
    }
    let mut record: Vec<(TableId, ModelDef)> = Vec::new();
    let mut drop: Vec<(TableId, String)> = Vec::new();
    for (&model, def) in &e.define {
        let mut def = def.clone();
        for i in def.indexes.values_mut() {
            i.building = false;
        }
        def.rows_from = None;
        match store.model(model) {
            None => record.push((model, def)),
            Some(old) if old.version == def.version => {
                if !old.same_as(&def) {
                    return Outcome::SchemaMismatch { model };
                }
                if old.fills_fingerprint(&def) {
                    let mut filled = old.clone();
                    filled.fields_hash = def.fields_hash.clone();
                    record.push((model, filled));
                }
            }
            Some(old) if old.version < def.version => {
                if let Some(why) = old.cannot_become(&def) {
                    return Outcome::Invalid { reason: format!("model {model}: {why}") };
                }
                let has_rows = store.row_count(model) > 0;
                for (name, index) in def.indexes.iter_mut() {
                    index.building = old.indexes.get(name).map_or(has_rows, |o| o.building);
                }
                // Until a migration finishes, older code may go on writing the model, and code
                // that can't read the older rows is refused.
                def.rows_from = has_rows.then(|| old.rows_from.unwrap_or(old.version));
                drop.extend(old.indexes.keys().filter(|n| !def.indexes.contains_key(*n)).map(|n| (model, n.clone())));
                record.push((model, def));
            }
            Some(_) => {} // newer already: never go back
        }
    }
    // The checked references, as the command leaves the schema.
    let mut after = store.recorded_schema();
    after.models.extend(record.iter().cloned());
    for (&model, def) in &after.models {
        for (name, i) in &def.indexes {
            if let Some(r) = i.references.filter(|r| !after.models.contains_key(&r.model)) {
                return Outcome::Invalid { reason: format!("model {model}: index {name:?} refers to model {}, which isn't defined", r.model) };
            }
        }
    }
    for (model, def) in &record {
        let old = store.model(*model);
        for (name, i) in &def.indexes {
            let was = old.as_ref().and_then(|o| o.indexes.get(name)).and_then(|o| o.references).map(|r| r.model);
            if let Some(r) = i.references.filter(|r| !i.building && was != Some(r.model))
                && let Some(key) = unresolved(store, *model, name, r.model)
            {
                return Outcome::Dangling { model: *model, index: name.clone(), key };
            }
        }
    }
    for &model in &e.finish {
        let Some(def) = store.model(model) else { return Outcome::Invalid { reason: format!("no model {model} to finish migrating") } };
        if !def.migrating() {
            continue;
        }
        if let Some((key, row)) = store.rows_in(model, &KeyRange::all()).into_iter().find(|(_, r)| r.model_version < def.version) {
            return Outcome::Invalid {
                reason: format!("model {model}: row {} is still version {}, not {}: migrate again", key.to_hex(), row.model_version, def.version),
            };
        }
        for (name, i) in def.indexes.iter().filter(|(_, i)| i.building) {
            if let Some(key) = i.references.and_then(|r| unresolved(store, model, name, r.model)) {
                return Outcome::Dangling { model, index: name.clone(), key };
            }
        }
        let mut done = def.clone();
        for i in done.indexes.values_mut() {
            i.building = false;
        }
        done.rows_from = None;
        record.push((model, done));
    }
    for (model, index) in drop {
        for (sk, pk) in store.index_entries(model, &index) {
            store.index_remove(model, &index, &sk, &pk);
        }
    }
    for (model, def) in record {
        store.define(model, def);
    }
    Outcome::Committed
}

/// The first key in `model`'s index `index` that names no row of `target`.
fn unresolved<S: Store>(store: &S, model: TableId, index: &str, target: TableId) -> Option<Key> {
    store.index_entries(model, index).into_iter().map(|(sk, _)| sk).find(|sk| store.get(target, sk).is_none())
}

/// Steps 1 to 4: the outcome, without changing anything.
fn decide<S: Store>(store: &S, e: &Envelope) -> Outcome {
    if let Some(reason) = invalid(store, e) {
        return Outcome::Invalid { reason };
    }
    if let Some(read) = e.reads.iter().find(|r| !holds(store, r)) {
        return Outcome::Conflict { read: read.clone() };
    }
    let finals = finals(e);
    if let Some((model, index)) = unique_violation(store, &finals) {
        return Outcome::UniqueViolation { model, index };
    }
    if let Some((model, index, key)) = dangling(store, &finals) {
        return Outcome::Dangling { model, index, key };
    }
    Outcome::Committed
}

/// Step 4: the first checked reference the writes would leave naming no row.
fn dangling<S: Store>(store: &S, finals: &BTreeMap<(TableId, Key), &Write>) -> Option<(TableId, String, Key)> {
    // Whether a row exists once the writes are applied.
    let exists = |m: TableId, k: &Key| match finals.get(&(m, k.clone())) {
        Some(Write::Put { .. }) => true,
        Some(Write::Remove { .. }) => false,
        None => store.get(m, k).is_some(),
    };
    let mut defs: BTreeMap<TableId, Option<ModelDef>> = BTreeMap::new();
    for ((model, _), w) in finals {
        let Write::Put { indexes, .. } = w else { continue };
        let def = defs.entry(*model).or_insert_with(|| store.model(*model));
        for IndexKey { index, key } in indexes {
            let Some(i) = def.as_ref().and_then(|d| d.indexes.get(index)) else { continue };
            if let Some(r) = i.references.filter(|_| !i.building)
                && !exists(r.model, key)
            {
                return Some((*model, index.clone(), key.clone()));
            }
        }
    }
    let removed: Vec<&(TableId, Key)> = finals.iter().filter(|(mk, w)| matches!(w, Write::Remove { .. }) && store.get(mk.0, &mk.1).is_some()).map(|(mk, _)| mk).collect();
    if removed.is_empty() {
        return None;
    }
    let schema: Schema = store.recorded_schema();
    for (target, key) in removed {
        for (model, index, _) in schema.references_to(*target, false) {
            // Rows this command rewrites were checked above, as they'll be.
            if store.index_owners(model, index, key).into_iter().any(|pk| !finals.contains_key(&(model, pk))) {
                return Some((model, index.to_string(), key.clone()));
            }
        }
    }
    None
}

fn invalid<S: Store>(store: &S, e: &Envelope) -> Option<String> {
    for w in &e.writes {
        let Some(def) = store.model(w.model()) else {
            return Some(format!("no model {}", w.model()));
        };
        if let Write::Put { indexes, model_version, stamps, .. } = w {
            let v = *model_version;
            if v > def.version {
                return Some(format!("model {} is written as version {v}, newer than its recorded version {}", w.model(), def.version));
            }
            if v != 0 && v < def.version && !def.migrating() {
                return Some(format!(
                    "model {} is written as version {v}, but its recorded version is {}: this node's code is older than the schema",
                    w.model(),
                    def.version
                ));
            }
            // Older code, writing during a migration, may name indexes the new version
            // dropped: those keys are ignored (see `write`).
            let older = v != 0 && v < def.version;
            let mut seen = BTreeSet::new();
            for ik in indexes {
                if !def.indexes.contains_key(&ik.index) && !older {
                    return Some(format!("model {} has no index {:?}", w.model(), ik.index));
                }
                // An index may have several entries for a row (a basket's `lines.product`,
                // one per product), but each once.
                if !seen.insert((&ik.index, &ik.key)) {
                    return Some(format!("index {:?} given the same key twice", ik.index));
                }
            }
            // Two writes in one slot have one time, so it can't be a key that must be unique
            // (nor name a row).
            for ik in stamps.keys.iter().filter_map(|&(entry, _)| indexes.get(entry as usize)) {
                if def.indexes.get(&ik.index).is_some_and(|i| i.unique || i.references.is_some()) {
                    return Some(format!("index {:?} can't hold an agreed time that isn't known yet", ik.index));
                }
            }
        }
    }
    None
}

fn holds<S: Store>(store: &S, read: &Read) -> bool {
    match read {
        Read::Get { model, key, version } => store.get(*model, key).map(|r| r.version) == *version,
        Read::Scan { model, index, since, .. } => {
            // An index scan also reads the rows it finds, so the rows count too.
            let mut tables = vec![Table::Rows(*model)];
            if let Some(i) = index {
                tables.push(Table::Index(*model, i.clone()));
            }
            tables.iter().all(|t| store.table_version(t).is_none_or(|v| v < *since))
        }
        Read::Count { model, of: None, seen } => store.row_count(*model) == *seen,
        Read::Count { model, of: Some(ik), seen } => store.key_count(*model, &ik.index, &ik.key) == *seen,
    }
}

/// The last write to each key.
fn finals(e: &Envelope) -> BTreeMap<(TableId, Key), &Write> {
    e.writes.iter().map(|w| ((w.model(), w.key().clone()), w)).collect()
}

fn unique_violation<S: Store>(store: &S, finals: &BTreeMap<(TableId, Key), &Write>) -> Option<(TableId, String)> {
    // The unique keys this command puts, with the rows that would have them.
    let mut claimed: BTreeMap<(TableId, &str, &Key), BTreeSet<&Key>> = BTreeMap::new();
    let mut defs: BTreeMap<TableId, Option<ModelDef>> = BTreeMap::new();
    for ((model, key), w) in finals {
        if let Write::Put { indexes, .. } = w {
            let def = defs.entry(*model).or_insert_with(|| store.model(*model));
            for IndexKey { index, key: sk } in indexes {
                if def.as_ref().and_then(|d| d.indexes.get(index)).is_some_and(|d| d.unique) {
                    claimed.entry((*model, index, sk)).or_default().insert(key);
                }
            }
        }
    }
    for ((model, index, sk), mine) in claimed {
        // Rows that have the key now and that this command doesn't rewrite keep it.
        let others = store.index_owners(model, index, sk).into_iter().filter(|pk| !finals.contains_key(&(model, pk.clone())));
        if mine.len() + others.count() > 1 {
            return Some((model, index.to_string()));
        }
    }
    None
}

/// The blobs rows hold: each row's, and how many rows hold each item.
fn note_items<S: Store>(store: &mut S, model: TableId, key: &Key, existed: bool, w: &Write) {
    let new: Vec<String> = match w {
        Write::Put { items, .. } => {
            let mut v = items.clone();
            v.sort();
            v.dedup();
            v
        }
        Write::Remove { .. } => Vec::new(),
    };
    let old = if existed { store.row_items(model, key) } else { Vec::new() };
    if old == new {
        return;
    }
    for c in old.iter().filter(|c| !new.contains(c)) {
        let n = store.item_refs(c);
        store.set_item_refs(c, n.saturating_sub(1));
    }
    for c in new.iter().filter(|c| !old.contains(c)) {
        let n = store.item_refs(c);
        store.set_item_refs(c, n + 1);
    }
    store.set_row_items(model, key, &new);
}

/// Step 5.
fn write<S: Store>(store: &mut S, index: u64, finals: &BTreeMap<(TableId, Key), &Write>, mut changes: Option<&mut Vec<Change>>) {
    for ((model, key), w) in finals {
        let (model, key) = (*model, key.clone());
        let old = store.get(model, &key);
        if old.is_some() || matches!(w, Write::Put { .. }) {
            note_items(store, model, &key, old.is_some(), w);
        }
        if let Some(old) = &old {
            for ik in &old.indexes {
                store.index_remove(model, &ik.index, &ik.key, &key);
                store.set_table_version(Table::Index(model, ik.index.clone()), index);
            }
        }
        match w {
            Write::Put { value, indexes, model_version, .. } => {
                // Only the indexes the model has now (older code may name dropped ones).
                let defined = store.model(model).map(|d| d.indexes).unwrap_or_default();
                let indexes: Vec<IndexKey> = indexes.iter().filter(|ik| defined.contains_key(&ik.index)).cloned().collect();
                for ik in &indexes {
                    store.index_insert(model, &ik.index, ik.key.clone(), key.clone());
                    store.set_table_version(Table::Index(model, ik.index.clone()), index);
                }
                let row = Row { version: index, model_version: *model_version, value: value.clone(), indexes };
                if let Some(c) = changes.as_deref_mut() {
                    c.push(Change { model, key: key.clone(), old: old.clone(), new: Some(row.clone()) });
                }
                store.put(model, key, row);
                store.set_table_version(Table::Rows(model), index);
            }
            Write::Remove { .. } => {
                if old.is_some() {
                    store.remove(model, &key);
                    store.set_table_version(Table::Rows(model), index);
                    if let Some(c) = changes.as_deref_mut() {
                        c.push(Change { model, key: key.clone(), old: old.clone(), new: None });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::envelope::{KeyRange, Stamps, Value};
    use crate::core::key::ToKey;
    use crate::core::memstore::MemStore;
    use crate::core::schema::Schema;
    use crate::core::store::Snapshot;

    const ITEM: TableId = 1;
    const USER: TableId = 2;

    fn schema() -> Schema {
        Schema::new().model(ITEM, "Item", 1, &[("tag", false)]).model(USER, "User", 1, &[("email", true)])
    }

    fn json(s: &str) -> Value {
        Value::Json(s.into())
    }

    fn put(model: TableId, k: u32, v: &str, idx: &[(&str, &str)]) -> Write {
        let indexes = idx.iter().map(|(i, sk)| IndexKey { index: i.to_string(), key: sk.to_key() }).collect();
        Write::Put { model, key: k.to_key(), value: json(v), indexes, model_version: 0, items: vec![], stamps: Stamps::default() }
    }

    fn user(k: u32, email: &str) -> Write {
        put(USER, k, &format!("{{\"email\":\"{email}\"}}"), &[("email", email)])
    }

    #[test]
    fn a_write_applies_and_versions_follow_the_command_index() {
        let mut s = MemStore::with_schema(&schema());
        let e = Envelope::new(vec![], vec![put(ITEM, 1, "1", &[("tag", "a")])]);
        assert_eq!(apply(&mut s, 0, 0, &e), Outcome::Committed);
        assert_eq!(Snapshot::get(&s, ITEM, &1u32.to_key()).unwrap().version, 0);
        assert_eq!(s.applied_index(), 1);
        assert_eq!(s.index_scan(ITEM, "tag", &KeyRange::all()), vec![("a".to_key(), 1u32.to_key())]);
        assert_eq!(Store::table_version(&s, &Table::Rows(ITEM)), Some(0));
    }

    #[test]
    fn a_changed_row_is_a_conflict_and_nothing_is_applied() {
        let mut s = MemStore::with_schema(&schema());
        apply(&mut s, 0, 0, &Envelope::new(vec![], vec![put(ITEM, 1, "1", &[])]));
        // Read at version 0, but someone else wrote it at 1 first.
        let mine = Envelope::new(vec![Read::Get { model: ITEM, key: 1u32.to_key(), version: Some(0) }], vec![put(ITEM, 1, "2", &[])]);
        apply(&mut s, 1, 0, &Envelope::new(vec![], vec![put(ITEM, 1, "9", &[])]));
        let before = s.clone();
        assert!(matches!(apply(&mut s, 2, 0, &mine), Outcome::Conflict { .. }));
        assert_eq!(Snapshot::get(&s, ITEM, &1u32.to_key()), Snapshot::get(&before, ITEM, &1u32.to_key()));
        assert_eq!(s.applied_index(), 3, "the index moves on whatever the outcome");
        // Reading "absent" conflicts once the row exists.
        let insert = Envelope::new(vec![Read::Get { model: ITEM, key: 1u32.to_key(), version: None }], vec![put(ITEM, 1, "3", &[])]);
        assert!(matches!(apply(&mut s, 3, 0, &insert), Outcome::Conflict { .. }));
    }

    #[test]
    fn a_scan_conflicts_with_any_later_write_to_its_table() {
        let mut s = MemStore::with_schema(&schema());
        apply(&mut s, 0, 0, &Envelope::new(vec![], vec![put(ITEM, 1, "1", &[("tag", "a")])]));
        let scan = |since| Read::Scan { model: ITEM, index: Some("tag".into()), range: KeyRange::all(), since };
        let e = Envelope::new(vec![scan(1)], vec![put(ITEM, 5, "0", &[])]);
        assert_eq!(apply(&mut s, 1, 0, &e), Outcome::Committed, "nothing written since the snapshot");
        let stale = Envelope::new(vec![scan(1)], vec![put(ITEM, 6, "0", &[])]);
        assert!(matches!(apply(&mut s, 2, 0, &stale), Outcome::Conflict { .. }), "row 5 was written at 1");
    }

    #[test]
    fn unique_keys_are_checked_against_the_state_the_writes_leave() {
        let mut s = MemStore::with_schema(&schema());
        assert_eq!(apply(&mut s, 0, 0, &Envelope::new(vec![], vec![user(1, "ann@x"), user(2, "bob@x")])), Outcome::Committed);
        let clash = Envelope::new(vec![], vec![user(3, "ann@x")]);
        assert_eq!(apply(&mut s, 1, 0, &clash), Outcome::UniqueViolation { model: USER, index: "email".into() });
        let twice = Envelope::new(vec![], vec![user(4, "cy@x"), user(5, "cy@x")]);
        assert!(matches!(apply(&mut s, 2, 0, &twice), Outcome::UniqueViolation { .. }));
        // Two rows swap their addresses in one transaction.
        let swap = Envelope::new(vec![], vec![user(1, "bob@x"), user(2, "ann@x")]);
        assert_eq!(apply(&mut s, 3, 0, &swap), Outcome::Committed);
        assert_eq!(Store::index_owners(&s, USER, "email", &"ann@x".to_key()), vec![2u32.to_key()]);
        // A removed row's key is free again in the same transaction.
        let mv = Envelope::new(vec![], vec![Write::Remove { model: USER, key: 2u32.to_key() }, user(6, "ann@x")]);
        assert_eq!(apply(&mut s, 4, 0, &mv), Outcome::Committed);
        assert_eq!(Store::index_owners(&s, USER, "email", &"ann@x".to_key()), vec![6u32.to_key()]);
    }

    #[test]
    fn updates_and_removals_keep_indexes_exact() {
        let mut s = MemStore::with_schema(&schema());
        apply(&mut s, 0, 0, &Envelope::new(vec![], vec![put(ITEM, 1, "1", &[("tag", "a")])]));
        apply(&mut s, 1, 0, &Envelope::new(vec![], vec![put(ITEM, 1, "2", &[("tag", "b")])]));
        assert_eq!(s.index_scan(ITEM, "tag", &KeyRange::all()), vec![("b".to_key(), 1u32.to_key())]);
        apply(&mut s, 2, 0, &Envelope::new(vec![], vec![Write::Remove { model: ITEM, key: 1u32.to_key() }]));
        assert!(s.index_scan(ITEM, "tag", &KeyRange::all()).is_empty() && Snapshot::get(&s, ITEM, &1u32.to_key()).is_none());
        assert!(s.check_indexes().is_ok());
    }

    #[test]
    fn a_missing_fingerprint_is_filled_in_and_a_different_one_refused() {
        let mut s = MemStore::default();
        let old = Schema::new().model(ITEM, "Item", 1, &[("tag", false)]);
        let define = |sc: &Schema| Envelope::define(sc.models.clone());
        assert_eq!(apply(&mut s, 0, 0, &define(&old)), Outcome::Committed);
        // Code that describes its fields opens it: the same version gains the fingerprint.
        let mut with = old.clone();
        with.models.get_mut(&ITEM).unwrap().fields_hash = Some("aa".into());
        assert_eq!(apply(&mut s, 1, 0, &define(&with)), Outcome::Committed);
        assert_eq!(Store::model(&s, ITEM).unwrap().fields_hash.as_deref(), Some("aa"));
        // Code without one (byte-level) still matches it.
        assert_eq!(apply(&mut s, 2, 0, &define(&old)), Outcome::Committed);
        assert_eq!(Store::model(&s, ITEM).unwrap().fields_hash.as_deref(), Some("aa"));
        // Different fields at the same version are two releases disagreeing.
        let mut other = old.clone();
        other.models.get_mut(&ITEM).unwrap().fields_hash = Some("bb".into());
        assert_eq!(apply(&mut s, 3, 0, &define(&other)), Outcome::SchemaMismatch { model: ITEM });
    }

    #[test]
    fn schema_transactions_follow_the_rules() {
        let mut s = MemStore::default();
        let v1 = Schema::new().model(ITEM, "Item", 1, &[("tag", false)]);
        let define = |sc: &Schema| Envelope::define(sc.models.clone());
        // Writing to a model before it is defined is invalid, the same everywhere.
        assert!(matches!(apply(&mut s, 0, 0, &Envelope::new(vec![], vec![put(ITEM, 1, "1", &[])])), Outcome::Invalid { .. }));
        assert_eq!(apply(&mut s, 1, 0, &define(&v1)), Outcome::Committed);
        assert_eq!(Snapshot::schema(&s), v1);
        // The same definition again (another node opening at the same time) is a no-op.
        assert_eq!(apply(&mut s, 2, 0, &define(&v1)), Outcome::Committed);
        // A different definition at the same version is refused, and nothing is recorded,
        // not even the other models in the same transaction.
        let clash = Schema::new().model(ITEM, "Item", 1, &[("tag", true)]).model(USER, "User", 1, &[]);
        assert_eq!(apply(&mut s, 3, 0, &define(&clash)), Outcome::SchemaMismatch { model: ITEM });
        assert_eq!(Snapshot::schema(&s), v1);
        // A newer version with the same indexes is recorded; one that makes an index unique is
        // refused (drop it, and add it renamed).
        let v2 = Schema::new().model(ITEM, "Item", 2, &[("tag", false)]);
        assert_eq!(apply(&mut s, 4, 0, &define(&v2)), Outcome::Committed);
        assert_eq!(Store::model(&s, ITEM).unwrap().version, 2);
        let v3 = Schema::new().model(ITEM, "Item", 3, &[("tag", true)]);
        assert!(matches!(apply(&mut s, 5, 0, &define(&v3)), Outcome::Invalid { .. }));
        // An older version never goes back.
        assert_eq!(apply(&mut s, 6, 0, &define(&v1)), Outcome::Committed);
        assert_eq!(Store::model(&s, ITEM).unwrap().version, 2);
        // A schema transaction carries nothing else.
        let mut mixed = define(&v2);
        mixed.writes.push(put(ITEM, 1, "1", &[]));
        assert!(matches!(apply(&mut s, 7, 0, &mixed), Outcome::Invalid { .. }));
        assert_eq!(s.applied_index(), 8);
    }

    #[test]
    fn a_new_index_builds_until_the_migration_finishes() {
        let v1 = Schema::new().model(ITEM, "Item", 1, &[("tag", false)]);
        let v2 = Schema::new().model(ITEM, "Item", 2, &[("colour", false)]);
        let mut s = MemStore::default();
        apply(&mut s, 0, 0, &Envelope::define(v1.models.clone()));
        let at = |v: u32, k: u32, tag: &str| Write::Put { model: ITEM, key: k.to_key(), value: json("1"), indexes: vec![IndexKey { index: "tag".into(), key: tag.to_key() }], model_version: v, items: vec![], stamps: Stamps::default() };
        apply(&mut s, 1, 0, &Envelope::new(vec![], vec![at(1, 1, "a"), at(1, 2, "b")]));
        // Version 2 drops "tag" (its entries go) and adds "colour", building: there are rows.
        assert_eq!(apply(&mut s, 2, 0, &Envelope::define(v2.models.clone())), Outcome::Committed);
        let def = Store::model(&s, ITEM).unwrap();
        assert!(def.indexes["colour"].building && !def.indexes.contains_key("tag"));
        assert!(s.index_scan(ITEM, "tag", &KeyRange::all()).is_empty());
        // While it builds, older code may still write; newer code than the schema may not.
        assert_eq!(apply(&mut s, 3, 0, &Envelope::new(vec![], vec![at(1, 3, "c")])), Outcome::Committed);
        assert!(matches!(apply(&mut s, 4, 0, &Envelope::new(vec![], vec![at(3, 4, "c")])), Outcome::Invalid { .. }));
        // Finishing is refused while version 1 rows remain.
        assert!(matches!(apply(&mut s, 5, 0, &Envelope::finish(vec![ITEM])), Outcome::Invalid { .. }));
        let v2row = |k: u32| Write::Put { model: ITEM, key: k.to_key(), value: json("2"), indexes: vec![IndexKey { index: "colour".into(), key: "red".to_key() }], model_version: 2, items: vec![], stamps: Stamps::default() };
        apply(&mut s, 6, 0, &Envelope::new(vec![], vec![v2row(1), v2row(2), v2row(3)]));
        assert_eq!(apply(&mut s, 7, 0, &Envelope::finish(vec![ITEM])), Outcome::Committed);
        assert!(!Store::model(&s, ITEM).unwrap().migrating());
        assert_eq!(s.index_scan(ITEM, "colour", &KeyRange::all()).len(), 3);
        // Afterwards, code older than the schema can no longer write; byte-level code (version
        // 0) still can.
        assert!(matches!(apply(&mut s, 8, 0, &Envelope::new(vec![], vec![at(1, 9, "z")])), Outcome::Invalid { .. }));
        assert_eq!(apply(&mut s, 9, 0, &Envelope::new(vec![], vec![put(ITEM, 9, "0", &[])])), Outcome::Committed);
        // An index added to an empty table is ready at once.
        let mut e = MemStore::default();
        apply(&mut e, 0, 0, &Envelope::define(v1.models.clone()));
        apply(&mut e, 1, 0, &Envelope::define(v2.models.clone()));
        assert!(!Store::model(&e, ITEM).unwrap().migrating());
        assert!(s.check_indexes().is_ok());
    }

    #[test]
    fn invalid_commands_change_nothing_and_new_formats_halt() {
        let mut s = MemStore::with_schema(&schema());
        let unknown_model = Envelope::new(vec![], vec![put(9, 1, "1", &[])]);
        assert!(matches!(apply(&mut s, 0, 0, &unknown_model), Outcome::Invalid { .. }));
        let unknown_index = Envelope::new(vec![], vec![put(ITEM, 1, "1", &[("colour", "red")])]);
        assert!(matches!(apply(&mut s, 1, 0, &unknown_index), Outcome::Invalid { .. }));
        assert!(matches!(apply_command(&mut s, 2, 0, "not json"), Ok(Outcome::Invalid { .. })));
        assert_eq!(apply_command(&mut s, 3, 0, r#"{"format":6,"writes":[]}"#), Err(Halt::UnknownFormat(6)));
        assert_eq!(s.applied_index(), 3, "a halt does not count as applied");
        assert!(s.scan(ITEM, &KeyRange::all()).is_empty());
    }

    mod references {
        use super::*;
        use crate::core::schema::OnDelete;

        const ORDER: TableId = 3;

        /// Users invite users (`invited_by`, cleared), and orders name a user (`customer`,
        /// cleared) and an item (`item`, refused).
        fn schema() -> Schema {
            Schema::new()
                .model(ITEM, "Item", 1, &[])
                .model(USER, "User", 1, &[("invited_by", false)])
                .model(ORDER, "Order", 1, &[("customer", false), ("item", false)])
                .reference(USER, "invited_by", USER, OnDelete::SetNull)
                .reference(ORDER, "customer", USER, OnDelete::SetNull)
                .reference(ORDER, "item", ITEM, OnDelete::Restrict)
        }

        /// A row whose secondary keys are other rows' primary keys.
        fn row(model: TableId, k: u32, refs: &[(&str, u32)]) -> Write {
            let indexes = refs.iter().map(|(i, to)| IndexKey { index: i.to_string(), key: to.to_key() }).collect();
            Write::Put { model, key: k.to_key(), value: json("{}"), indexes, model_version: 0, items: vec![], stamps: Stamps::default() }
        }

        fn gone(model: TableId, k: u32) -> Write {
            Write::Remove { model, key: k.to_key() }
        }

        fn dangling(model: TableId, index: &str, k: u32) -> Outcome {
            Outcome::Dangling { model, index: index.into(), key: k.to_key() }
        }

        /// A store with item 1, users 1 and 2, and order 1 (user 1's, for item 1).
        fn shop() -> MemStore {
            let mut s = MemStore::with_schema(&schema());
            let e = Envelope::new(vec![], vec![row(ITEM, 1, &[]), row(USER, 1, &[]), row(USER, 2, &[]), row(ORDER, 1, &[("customer", 1), ("item", 1)])]);
            assert_eq!(apply(&mut s, 0, 0, &e), Outcome::Committed);
            s
        }

        #[test]
        fn a_reference_must_name_a_row_that_exists() {
            let mut s = shop();
            let e = Envelope::new(vec![], vec![row(ORDER, 2, &[("customer", 9)])]);
            assert_eq!(apply(&mut s, 1, 0, &e), dangling(ORDER, "customer", 9));
            // A row written in the same transaction counts; one removed in it doesn't.
            let e = Envelope::new(vec![], vec![row(USER, 9, &[]), row(ORDER, 2, &[("customer", 9)])]);
            assert_eq!(apply(&mut s, 2, 0, &e), Outcome::Committed);
            let e = Envelope::new(vec![], vec![gone(USER, 2), row(ORDER, 3, &[("customer", 2)])]);
            assert_eq!(apply(&mut s, 3, 0, &e), dangling(ORDER, "customer", 2));
            assert!(Snapshot::get(&s, USER, &2u32.to_key()).is_some(), "nothing was applied");
        }

        #[test]
        fn a_row_still_referred_to_cannot_be_removed() {
            let mut s = shop();
            // The applier refuses both kinds: clearing is the transaction's job.
            assert_eq!(apply(&mut s, 1, 0, &Envelope::new(vec![], vec![gone(USER, 1)])), dangling(ORDER, "customer", 1));
            assert_eq!(apply(&mut s, 2, 0, &Envelope::new(vec![], vec![gone(ITEM, 1)])), dangling(ORDER, "item", 1));
            // Cleared in the same transaction, or removed with it: fine.
            let cleared = Envelope::new(vec![], vec![gone(USER, 1), row(ORDER, 1, &[("item", 1)])]);
            assert_eq!(apply(&mut s, 3, 0, &cleared), Outcome::Committed);
            let both = Envelope::new(vec![], vec![gone(ITEM, 1), gone(ORDER, 1)]);
            assert_eq!(apply(&mut s, 4, 0, &both), Outcome::Committed);
            assert!(s.check_indexes().is_ok());
        }

        #[test]
        fn a_reference_can_move_while_its_old_row_goes() {
            let mut s = shop();
            let e = Envelope::new(vec![], vec![row(ORDER, 1, &[("customer", 2), ("item", 1)]), gone(USER, 1)]);
            assert_eq!(apply(&mut s, 1, 0, &e), Outcome::Committed);
            assert_eq!(Store::index_owners(&s, ORDER, "customer", &2u32.to_key()), vec![1u32.to_key()]);
        }

        #[test]
        fn rows_referring_to_each_other_come_and_go_together() {
            let mut s = shop();
            let pair = vec![row(USER, 5, &[("invited_by", 6)]), row(USER, 6, &[("invited_by", 5)])];
            assert_eq!(apply(&mut s, 1, 0, &Envelope::new(vec![], pair)), Outcome::Committed);
            assert_eq!(apply(&mut s, 2, 0, &Envelope::new(vec![], vec![gone(USER, 5)])), dangling(USER, "invited_by", 5));
            assert_eq!(apply(&mut s, 3, 0, &Envelope::new(vec![], vec![gone(USER, 6), gone(USER, 5)])), Outcome::Committed);
            // A row may name itself, and go with that reference.
            assert_eq!(apply(&mut s, 4, 0, &Envelope::new(vec![], vec![row(USER, 7, &[("invited_by", 7)])])), Outcome::Committed);
            assert_eq!(apply(&mut s, 5, 0, &Envelope::new(vec![], vec![gone(USER, 7)])), Outcome::Committed);
        }

        #[test]
        fn the_outcome_does_not_depend_on_the_order_of_the_writes() {
            let writes = [row(ORDER, 2, &[("customer", 3), ("item", 1)]), row(USER, 3, &[]), gone(USER, 2), gone(ITEM, 1)];
            let mut outcomes = BTreeSet::new();
            // Every rotation and its reverse.
            for i in 0..writes.len() {
                let mut w = writes.to_vec();
                w.rotate_left(i);
                for w in [w.clone(), w.into_iter().rev().collect()] {
                    let mut s = shop();
                    outcomes.insert(format!("{:?}", apply(&mut s, 1, 0, &Envelope::new(vec![], w))));
                }
            }
            assert_eq!(outcomes.len(), 1, "{outcomes:?}");
        }

        #[test]
        fn turning_a_check_on_needs_clean_data() {
            let unchecked = Schema::new().model(USER, "User", 1, &[]).model(ORDER, "Order", 1, &[("customer", false)]);
            let mut v2 = schema_v(&unchecked, 2);
            v2 = v2.reference(ORDER, "customer", USER, OnDelete::SetNull);
            let mut s = MemStore::default();
            apply(&mut s, 0, 0, &Envelope::define(unchecked.models.clone()));
            apply(&mut s, 1, 0, &Envelope::new(vec![], vec![row(USER, 1, &[]), row(ORDER, 1, &[("customer", 1)]), row(ORDER, 2, &[("customer", 9)])]));
            // Order 2 names user 9, who doesn't exist: refused, and nothing recorded.
            assert_eq!(apply(&mut s, 2, 0, &Envelope::define(v2.models.clone())), dangling(ORDER, "customer", 9));
            assert_eq!(Store::model(&s, ORDER).unwrap().version, 1);
            // Cleaned up (by code that doesn't check), it's in force from then on.
            apply(&mut s, 3, 0, &Envelope::new(vec![], vec![row(ORDER, 2, &[])]));
            assert_eq!(apply(&mut s, 4, 0, &Envelope::define(v2.models.clone())), Outcome::Committed);
            assert_eq!(apply(&mut s, 5, 0, &Envelope::new(vec![], vec![gone(USER, 1)])), dangling(ORDER, "customer", 1));
            // A reference to a model the schema doesn't have is invalid.
            let nowhere = schema_v(&unchecked, 3).reference(ORDER, "customer", 42, OnDelete::Restrict);
            assert!(matches!(apply(&mut s, 6, 0, &Envelope::define(nowhere.models.clone())), Outcome::Invalid { .. }));
        }

        #[test]
        fn a_building_check_is_in_force_once_the_migration_finishes() {
            let v1 = Schema::new().model(USER, "User", 1, &[]).model(ORDER, "Order", 1, &[]);
            let v2 = Schema::new().model(USER, "User", 1, &[]).model(ORDER, "Order", 2, &[("customer", false)]).reference(ORDER, "customer", USER, OnDelete::Restrict);
            let mut s = MemStore::default();
            apply(&mut s, 0, 0, &Envelope::define(v1.models.clone()));
            apply(&mut s, 1, 0, &Envelope::new(vec![], vec![row(USER, 1, &[]), row(ORDER, 1, &[])]));
            assert_eq!(apply(&mut s, 2, 0, &Envelope::define(v2.models.clone())), Outcome::Committed);
            assert!(Store::model(&s, ORDER).unwrap().migrating());
            // While the index builds, the check isn't in force: version 2 rows may dangle.
            let v2row = |k: u32, to: u32| {
                let Write::Put { model, key, value, indexes, .. } = row(ORDER, k, &[("customer", to)]) else { unreachable!() };
                Write::Put { model, key, value, indexes, model_version: 2, items: vec![], stamps: Stamps::default() }
            };
            assert_eq!(apply(&mut s, 3, 0, &Envelope::new(vec![], vec![v2row(1, 9)])), Outcome::Committed);
            assert_eq!(apply(&mut s, 4, 0, &Envelope::finish(vec![ORDER])), dangling(ORDER, "customer", 9));
            apply(&mut s, 5, 0, &Envelope::new(vec![], vec![v2row(1, 1)]));
            assert_eq!(apply(&mut s, 6, 0, &Envelope::finish(vec![ORDER])), Outcome::Committed);
            assert_eq!(apply(&mut s, 7, 0, &Envelope::new(vec![], vec![gone(USER, 1)])), dangling(ORDER, "customer", 1));
        }

        /// `schema` with every model at version `v`.
        fn schema_v(schema: &Schema, v: u32) -> Schema {
            let mut out = schema.clone();
            for d in out.models.values_mut() {
                d.version = v;
            }
            out
        }
    }

    #[test]
    fn rows_count_the_blobs_they_hold() {
        let mut s = MemStore::with_schema(&schema());
        let c = |k: u8| format!("{k:02x}").repeat(32);
        let holding = |k: u32, items: &[u8]| {
            let Write::Put { model, key, value, indexes, model_version, .. } = put(ITEM, k, "1", &[]) else { unreachable!() };
            Write::Put { model, key, value, indexes, model_version, items: items.iter().map(|&i| c(i)).collect(), stamps: Stamps::default() }
        };
        let refs = |s: &MemStore| s.item_refs().iter().map(|(k, n)| (k[..2].to_string(), *n)).collect::<Vec<_>>();
        // Two rows hold item 1; one holds item 2 too.
        assert_eq!(apply(&mut s, 0, 0, &Envelope::new(vec![], vec![holding(1, &[1, 2]), holding(2, &[1])])), Outcome::Committed);
        assert_eq!(refs(&s), [("01".into(), 2), ("02".into(), 1)]);
        // Rewriting a row with item 3 instead of 2, and removing the other.
        let e = Envelope::new(vec![], vec![holding(1, &[3, 1]), Write::Remove { model: ITEM, key: 2u32.to_key() }]);
        assert_eq!(apply(&mut s, 1, 0, &e), Outcome::Committed);
        assert_eq!(refs(&s), [("01".into(), 1), ("03".into(), 1)]);
        // A command that doesn't commit changes nothing; a bad commitment is invalid.
        let stale = Envelope::new(vec![Read::Get { model: ITEM, key: 1u32.to_key(), version: Some(0) }], vec![holding(1, &[])]);
        assert_eq!(apply(&mut s, 2, 0, &stale), Outcome::Conflict { read: stale.reads[0].clone() });
        let mut bad = holding(5, &[]);
        if let Write::Put { items, .. } = &mut bad {
            items.push("xyz".into());
        }
        assert!(matches!(apply(&mut s, 3, 0, &Envelope::new(vec![], vec![bad])), Outcome::Invalid { .. }));
        assert_eq!(refs(&s), [("01".into(), 1), ("03".into(), 1)]);
    }
    #[test]
    fn agreed_times_are_filled_in_with_the_slots() {
        const T: u64 = 1_764_000_000_000;
        let pending = crate::core::time::PENDING_MS;
        let at = |index: &str, stamps: Stamps| Write::Put {
            model: if index == "email" { USER } else { ITEM },
            key: 1u32.to_key(),
            value: json(&format!("{{\"at\":{pending}}}")),
            indexes: vec![IndexKey { index: index.into(), key: pending.to_key() }],
            model_version: 0,
            items: vec![],
            stamps,
        };
        let both = || Stamps { value: vec![6], keys: vec![(0, 0)] };
        let mut s = MemStore::with_schema(&schema());
        let mut changes = Vec::new();
        let e = Envelope::new(vec![], vec![at("tag", both())]);
        assert_eq!(apply_with(&mut s, 0, T, &e, Some(&mut changes)), Outcome::Committed);
        let row = Snapshot::get(&s, ITEM, &1u32.to_key()).unwrap();
        assert_eq!(row.value, json(&format!("{{\"at\":{T}}}")));
        assert_eq!(s.index_scan(ITEM, "tag", &KeyRange::all()), vec![(T.to_key(), 1u32.to_key())]);
        assert_eq!(changes[0].new.as_ref(), Some(&row), "watchers see the time too");
        // Replacing it removes the entry under the time it was filled in with.
        assert_eq!(apply(&mut s, 1, T + 5, &e), Outcome::Committed);
        assert_eq!(s.index_scan(ITEM, "tag", &KeyRange::all()), vec![((T + 5).to_key(), 1u32.to_key())]);
        // Never in a unique index, nor where there is no placeholder: nothing is applied.
        for bad in [at("email", both()), at("tag", Stamps { value: vec![7], keys: vec![] }), at("tag", Stamps { value: vec![], keys: vec![(3, 0)] })] {
            let before = s.clone();
            let outcome = apply(&mut s, 2, T, &Envelope::new(vec![], vec![bad]));
            assert!(matches!(outcome, Outcome::Invalid { .. }), "{outcome:?}");
            assert_eq!(Snapshot::get(&s, ITEM, &1u32.to_key()), Snapshot::get(&before, ITEM, &1u32.to_key()));
            assert_eq!(s.applied_index(), 3, "but the log moves on");
        }
    }
}
