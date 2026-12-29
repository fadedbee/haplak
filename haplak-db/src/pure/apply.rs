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
//!   unique, nor what its keys are made from (drop it, and add it under another name). Sums
//!   likewise: one it adds starts building if the table has rows, one it drops has its totals
//!   deleted (and every row forgets its value for it), and one cannot change what it adds up
//!   or which index groups it. If the table has rows, the definition also records the oldest
//!   version they may be of: a migration is in progress until it finishes, whether or not it
//!   adds an index or a sum;
//! - defined with a newer version: a no-op (the schema never goes back; code that only knows
//!   the older version still applies, byte for byte, but cannot read newer rows).
//!
//! A definition with a **sum** grouped by an index it doesn't have is `Invalid`.
//!
//! An index may be a **checked reference** to another model (its keys are that model's
//! primary keys). A definition naming a model that the schema, as the command leaves it,
//! doesn't have is `Invalid`. When an index that covers its table (not building) becomes
//! checked, or checks another model, its entries must all name rows that exist; otherwise the
//! command is `Dangling`, and nothing is recorded (clean them up first, with code that
//! doesn't check them).
//!
//! For each model it **finishes**: if every row has been rewritten as the recorded version
//! (see `Database::migrate`), its building indexes and sums are ready, and no older version
//! is recorded; otherwise the command is
//! `Invalid` (some node wrote an older row meanwhile), and the migration carries on. A
//! building index that is a checked reference must then name only rows that exist, or the
//! command is `Dangling`.
//!
//! A write names the model version it was written as (0: byte-level code, which names
//! none). It must not be newer than the recorded version, nor older unless a migration of the
//! model is in progress: once a migration has finished, code that only knows an older version
//! can no longer write that model. During a migration, an older write's keys for indexes the
//! new version dropped, and its values for sums it dropped, are ignored, and it may lack values
//! for sums the new version added (which stay building until every row has been rewritten).
//!
//! A command in a slot whose agreed time is later than its `until` is `Expired`, whatever it
//! would have done. (Format 7 has no `until`, and is otherwise applied as format 8 is.)
//!
//! For any other command at global index `i`, in a slot whose agreed time is `t`:
//!
//! 0. **Fill in its agreed times** (`pure/stamp.rs`): each place a write names takes `t`.
//!    A place that holds no placeholder, or is in the key of a unique index or a checked
//!    reference, makes the command `Invalid`.
//! 1. **Check the writes** against the recorded schema: a write to a model, or a secondary key in an
//!    index, that the schema does not have makes the command `Invalid`, as does a row giving
//!    the same entry of an index twice, or a write that lacks a value for one of the model's
//!    sums, or gives one for a sum it doesn't have. (A row may have several entries in one index: a
//!    basket's `lines.product`, one per product.)
//! 2. **Validate the reads** against the current state: a `Get` holds if the row's version
//!    is still the one recorded (or there is still no row); a `Scan` holds if nothing in
//!    its model (and, for an index scan, the index) has been written at or after its
//!    snapshot's `since`; a `Count` holds if the number of rows is still the one seen; an
//!    `Edge` holds if the first (or last) `limit` entries of its range are still the ones it
//!    saw (fewer, if it saw fewer); a `Sum` holds if the total is still the one seen. The
//!    first that fails makes the command a `Conflict`. (An `Edge` recording more than
//!    [`super::envelope::EDGE_LIMIT`] entries, more than its `limit`, or index keys that
//!    don't match its entries, or a `Sum` whose total isn't a whole number, makes it
//!    `Invalid`, in step 1.)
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
//!    likewise. Each sum's totals follow: a row's old value is taken off under each key the
//!    old row had in the sum's `by` index (or the whole table's total), and its new value
//!    added under each key the new row has. A total of 0 is forgotten. Nothing is read to do
//!    so, so two transactions adding to one total don't conflict.
//!
//! Whatever the outcome, the store then records that `i + 1` commands have been applied.
//! A command's writes are applied in key order; if a key is written twice, the last write
//! counts.
//!
//! Pure: everything goes through the [`Store`] trait.

use super::amount::Amount;
use super::envelope::{DecodeError, Envelope, IndexKey, KeyRange, TableId, Read, Write, EDGE_LIMIT, OLDEST_FORMAT};
use super::key::Key;
use super::schema::{ModelDef, Schema, SumDef, SumRef};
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
    /// A sum's total (sum `sum` of `model`) would have passed what its type holds: nothing
    /// was applied.
    SumOverflow { model: TableId, sum: String },
    /// A row (`key`, of `model`) would have had less for its bounded sum `sum` than its bound,
    /// sum `by_sum` of model `by`, for it: `short_by` less. Nothing was applied.
    BelowSum { model: TableId, sum: String, key: Key, by: TableId, by_sum: String, short_by: Amount },
    /// A row (`key`, of `model`) would have had more for its bounded sum `sum` than its bound,
    /// sum `by_sum` of model `by`, for it: `over_by` more. Nothing was applied.
    AboveSum { model: TableId, sum: String, key: Key, by: TableId, by_sum: String, over_by: Amount },
    /// It was decided after the time until which it counted ([`Envelope::until`]): nothing was
    /// applied.
    Expired,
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
            Halt::UnknownFormat(v) if *v < OLDEST_FORMAT => write!(f, "transaction format {v}: {}", super::upgrade::STARTS_AFRESH),
            Halt::UnknownFormat(v) => write!(f, "transaction format {v} is newer than this code (format {})", super::envelope::NEWEST_FORMAT),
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
    if e.expired(time) {
        store.set_applied_index(index + 1);
        return Outcome::Expired;
    }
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
    let mut drop_sums: Vec<(TableId, String)> = Vec::new();
    for (&model, def) in &e.define {
        let mut def = def.clone();
        if let Some(why) = def.malformed() {
            return Outcome::Invalid { reason: format!("model {model}: {why}") };
        }
        for i in def.indexes.values_mut() {
            i.building = false;
        }
        for s in def.sums.values_mut() {
            s.building = false;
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
                for (name, sum) in def.sums.iter_mut() {
                    sum.building = old.sums.get(name).map_or(has_rows, |o| o.building);
                }
                // Until a migration finishes, older code may go on writing the model, and code
                // that can't read the older rows is refused.
                def.rows_from = has_rows.then(|| old.rows_from.unwrap_or(old.version));
                drop.extend(old.indexes.keys().filter(|n| !def.indexes.contains_key(*n)).map(|n| (model, n.clone())));
                drop_sums.extend(old.sums.keys().filter(|n| !def.sums.contains_key(*n)).map(|n| (model, n.clone())));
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
        for s in done.sums.values_mut() {
            s.building = false;
        }
        done.rows_from = None;
        record.push((model, done));
    }
    for (model, index) in drop {
        for (sk, pk) in store.index_entries(model, &index) {
            store.index_remove(model, &index, &sk, &pk);
        }
    }
    for (model, sum) in drop_sums {
        for (group, _) in store.sum_totals(model, &sum) {
            store.set_sum_total(model, &sum, &group, Amount::ZERO);
        }
        // So a sum added later under the same name doesn't take off values it never added.
        for (key, mut row) in store.rows_in(model, &KeyRange::all()) {
            if row.sums.remove(&sum).is_some() {
                store.put(model, key, row);
            }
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
    if let Some((model, sum)) = overflow(store, &finals) {
        return Outcome::SumOverflow { model, sum };
    }
    if let Some(broken) = broken_bound(store, &finals) {
        return broken;
    }
    Outcome::Committed
}

/// The first bound (`SumDef::at_least`, `SumDef::at_most`) the writes would break: a row whose
/// value for a bounded sum would be less, or more, than the other model's total for the group
/// that is the row. Each row written of a bounded model is checked, and each row whose group's
/// total the writes change. A row with no value for the sum (none, or written before the bound)
/// isn't bounded, and an upper bound isn't in force while the other model's sum is building, as
/// its totals are too low until then.
fn broken_bound<S: Store>(store: &S, finals: &BTreeMap<(TableId, Key), &Write>) -> Option<Outcome> {
    let changes = total_changes(store, finals);
    let puts_sums = finals.values().any(|w| matches!(w, Write::Put { sums, .. } if !sums.is_empty()));
    if changes.is_empty() && !puts_sums {
        return None;
    }
    let schema = store.recorded_schema();
    let built = |r: &SumRef| schema.models.get(&r.model).and_then(|d| d.sums.get(&r.sum)).is_some_and(|s| !s.building);
    let mut bounds: Vec<(TableId, &String, &SumRef, Bound)> = Vec::new();
    for (model, def) in &schema.models {
        for (name, sum) in def.sums.iter().filter(|(_, s)| !s.building) {
            bounds.extend(sum.at_least.iter().map(|r| (*model, name, r, Bound::AtLeast)));
            bounds.extend(sum.at_most.iter().filter(|r| built(r)).map(|r| (*model, name, r, Bound::AtMost)));
        }
    }
    let mut checks: BTreeSet<(usize, Key)> = BTreeSet::new();
    for (i, (model, _, r, _)) in bounds.iter().enumerate() {
        checks.extend(finals.iter().filter(|((m, _), w)| m == model && matches!(w, Write::Put { .. })).map(|((_, k), _)| (i, k.clone())));
        checks.extend(changes.keys().filter(|(m, s, _)| *m == r.model && *s == r.sum).map(|(_, _, g)| (i, g.clone())));
    }
    for (i, key) in checks {
        let (model, name, r, bound) = bounds[i];
        let value = match finals.get(&(model, key.clone())) {
            Some(Write::Put { sums, .. }) => sums.get(name).copied(),
            Some(Write::Remove { .. }) => None,
            None => store.get(model, &key).and_then(|row| row.sums.get(name).copied()),
        };
        let Some(value) = value else { continue };
        let change = changes.get(&(r.model, r.sum.clone(), key.clone())).copied().unwrap_or_default();
        let total = store.sum_total(r.model, &r.sum, &key) + change;
        let (sum, by, by_sum) = (name.clone(), r.model, r.sum.clone());
        match bound {
            Bound::AtLeast if value < total => return Some(Outcome::BelowSum { model, sum, key, by, by_sum, short_by: total - value }),
            Bound::AtMost if value > total => return Some(Outcome::AboveSum { model, sum, key, by, by_sum, over_by: value - total }),
            _ => {}
        }
    }
    None
}

/// Which side of the other model's total a bounded value stays on.
#[derive(Clone, Copy)]
enum Bound {
    AtLeast,
    AtMost,
}

/// The first sum (its model and name) whose total the writes would take past its type.
fn overflow<S: Store>(store: &S, finals: &BTreeMap<(TableId, Key), &Write>) -> Option<(TableId, String)> {
    total_changes(store, finals).into_iter().find_map(|((model, sum, group), change)| {
        let def = store.model(model)?.sums.remove(&sum)?;
        let total = store.sum_total(model, &sum, &group) + change;
        (!def.fits(total)).then_some((model, sum))
    })
}

/// How much the writes change each total, by (model, sum, group): what each row adds once
/// they are written, less what it added before.
fn total_changes<S: Store>(store: &S, finals: &BTreeMap<(TableId, Key), &Write>) -> BTreeMap<(TableId, String, Key), Amount> {
    let mut changes = BTreeMap::new();
    let mut defs: BTreeMap<TableId, BTreeMap<String, SumDef>> = BTreeMap::new();
    for ((model, key), w) in finals {
        let sums = defs.entry(*model).or_insert_with(|| store.model(*model).map(|d| d.sums).unwrap_or_default());
        if sums.is_empty() {
            continue;
        }
        if let Some(old) = store.get(*model, key) {
            add_values(&mut changes, *model, sums, &old.sums, &old.indexes, true);
        }
        if let Write::Put { indexes, sums: values, .. } = w {
            add_values(&mut changes, *model, sums, values, indexes, false);
        }
    }
    changes.retain(|_, c: &mut Amount| !c.is_zero());
    changes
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
    for r in &e.reads {
        if let Read::Edge { index, limit, seen, keys, .. } = r {
            if *limit as usize > EDGE_LIMIT || seen.len() > *limit as usize {
                return Some(format!("an edge read of {} entries, limit {limit}: at most {EDGE_LIMIT}", seen.len()));
            }
            if keys.len() != if index.is_some() { seen.len() } else { 0 } {
                return Some("an edge read's index keys don't match its entries".into());
            }
        }
        if let Read::Sum { seen, .. } = r
            && seen.parse::<i128>().is_err()
        {
            return Some(format!("a sum read saw {seen:?}, which isn't a whole number"));
        }
    }
    for w in &e.writes {
        let Some(def) = store.model(w.model()) else {
            return Some(format!("no model {}", w.model()));
        };
        if let Write::Put { indexes, model_version, stamps, sums, .. } = w {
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
            // Every sum the model has, and no other (older code may lack sums the new version
            // added, and name ones it dropped: see `write`).
            if let Some((name, v)) = sums.iter().find(|(n, v)| def.sums.get(*n).is_some_and(|d| !d.holds(**v))) {
                return Some(format!("sum {name:?} of model {} can't add {v}: its values are {}s", w.model(), def.sums[name].of.name()));
            }
            if !older {
                if let Some(name) = sums.keys().find(|n| !def.sums.contains_key(*n)) {
                    return Some(format!("model {} has no sum {name:?}", w.model()));
                }
                if let Some(name) = def.sums.keys().find(|n| !sums.contains_key(*n)) {
                    return Some(format!("a write to model {} lacks a value for sum {name:?}", w.model()));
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
        Read::Edge { model, index: None, range, end, limit, seen, .. } => store.edge_keys(*model, range, *end, *limit as usize) == *seen,
        Read::Edge { model, index: Some(index), end, limit, seen, keys, .. } => {
            let range = read.edge_range().expect("an edge");
            let now = store.edge_entries(*model, index, &range, *end, *limit as usize);
            now.len() == seen.len() && now.iter().zip(keys.iter().zip(seen)).all(|((sk, pk), (k, p))| sk == k && pk == p)
        }
        Read::Sum { model, sum, of, seen } => seen.parse::<Amount>().is_ok_and(|seen| store.sum_total(*model, sum, of.as_ref().unwrap_or(&Key::default())) == seen),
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
    // Worked out before any row changes, from the rows as they were.
    let totals = total_changes(store, finals);
    for ((model, key), w) in finals {
        let (model, key) = (*model, key.clone());
        let old = store.get(model, &key);
        let def = store.model(model);
        let sum_defs = def.as_ref().map(|d| &d.sums);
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
            Write::Put { value, indexes, model_version, sums, .. } => {
                // Only the indexes and sums the model has now (older code may name dropped ones).
                let indexes: Vec<IndexKey> = indexes.iter().filter(|ik| def.as_ref().is_some_and(|d| d.indexes.contains_key(&ik.index))).cloned().collect();
                let sums: BTreeMap<String, Amount> = sums.iter().filter(|(n, _)| sum_defs.is_some_and(|d| d.contains_key(*n))).map(|(n, v)| (n.clone(), *v)).collect();
                for ik in &indexes {
                    store.index_insert(model, &ik.index, ik.key.clone(), key.clone());
                    store.set_table_version(Table::Index(model, ik.index.clone()), index);
                }
                let row = Row { version: index, model_version: *model_version, value: value.clone(), indexes, sums };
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
    for ((model, sum, group), change) in totals {
        let total = store.sum_total(model, &sum, &group);
        store.set_sum_total(model, &sum, &group, total + change);
    }
}

/// Adds each of a row's values (or takes them off, if `off`) to the changes in `totals`, under
/// each group the row's `indexes` give it in the sum's `by` (or the whole table's, the empty
/// key).
fn add_values(totals: &mut BTreeMap<(TableId, String, Key), Amount>, model: TableId, defs: &BTreeMap<String, SumDef>, values: &BTreeMap<String, Amount>, indexes: &[IndexKey], off: bool) {
    for (name, &v) in values {
        let Some(def) = defs.get(name) else { continue };
        let v = if off { -v } else { v };
        match &def.by {
            None => *totals.entry((model, name.clone(), Key::default())).or_default() += v,
            Some(by) => {
                for ik in indexes.iter().filter(|ik| &ik.index == by) {
                    *totals.entry((model, name.clone(), ik.key.clone())).or_default() += v;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::envelope::{End, KeyRange, Stamps, Value};
    use crate::pure::key::ToKey;
    use crate::pure::memstore::MemStore;
    use crate::pure::schema::Schema;
    use crate::pure::store::Snapshot;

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
        Write::Put { model, key: k.to_key(), value: json(v), indexes, model_version: 0, items: vec![], stamps: Stamps::default(), sums: Default::default() }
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
    fn an_edge_conflicts_only_when_the_entries_it_saw_change() {
        let mut s = MemStore::with_schema(&schema());
        let setup = Envelope::new(vec![], vec![put(ITEM, 2, "b", &[("tag", "m")]), put(ITEM, 4, "d", &[("tag", "p")]), put(ITEM, 6, "f", &[("tag", "t")])]);
        assert_eq!(apply(&mut s, 0, 0, &setup), Outcome::Committed);
        // The first two rows, and the first entry of the index from "n" on.
        let first_rows = Read::Edge { model: ITEM, index: None, range: KeyRange::all(), from: None, to: None, end: End::First, limit: 2, seen: vec![2u32.to_key(), 4u32.to_key()], keys: vec![] };
        let from_n = KeyRange { from: Some("n".to_key()), to: None };
        let first_tag = Read::Edge { model: ITEM, index: Some("tag".into()), range: from_n.clone(), from: None, to: None, end: End::First, limit: 1, seen: vec![4u32.to_key()], keys: vec!["p".to_key()] };
        let last_row = Read::Edge { model: ITEM, index: None, range: KeyRange::all(), from: None, to: None, end: End::Last, limit: 1, seen: vec![6u32.to_key()], keys: vec![] };
        let reading = |r: &Read| Envelope::new(vec![r.clone()], vec![put(USER, 1, "x", &[])]);
        // Writes further in, or outside the range, don't matter.
        let mut t = s.clone();
        assert_eq!(apply(&mut t, 1, 0, &Envelope::new(vec![], vec![put(ITEM, 5, "e", &[("tag", "a")])])), Outcome::Committed);
        for r in [&first_rows, &first_tag, &last_row] {
            assert_eq!(apply(&mut t.clone(), 2, 0, &reading(r)), Outcome::Committed, "{r:?}");
        }
        // A row before the first, or after the last, does.
        let mut t = s.clone();
        assert_eq!(apply(&mut t, 1, 0, &Envelope::new(vec![], vec![put(ITEM, 1, "a", &[("tag", "o")]), put(ITEM, 9, "z", &[])])), Outcome::Committed);
        for r in [&first_rows, &first_tag, &last_row] {
            assert!(matches!(apply(&mut t.clone(), 2, 0, &reading(r)), Outcome::Conflict { .. }), "{r:?}");
        }
        // So does a change of the first entry's key, though the row stays.
        let mut t = s.clone();
        assert_eq!(apply(&mut t, 1, 0, &Envelope::new(vec![], vec![put(ITEM, 4, "d", &[("tag", "q")])])), Outcome::Committed);
        assert!(matches!(apply(&mut t.clone(), 2, 0, &reading(&first_tag)), Outcome::Conflict { .. }));
        assert_eq!(apply(&mut t.clone(), 2, 0, &reading(&first_rows)), Outcome::Committed, "the rows' keys didn't change");
        // Fewer than the limit means there were no more: one more is a change.
        let all_tags = Read::Edge { model: ITEM, index: Some("tag".into()), range: from_n, from: None, to: None, end: End::First, limit: 5, seen: vec![4u32.to_key(), 6u32.to_key()], keys: vec!["p".to_key(), "t".to_key()] };
        assert_eq!(apply(&mut s.clone(), 1, 0, &reading(&all_tags)), Outcome::Committed);
        let mut t = s.clone();
        assert_eq!(apply(&mut t, 1, 0, &Envelope::new(vec![], vec![put(ITEM, 8, "h", &[("tag", "w")])])), Outcome::Committed);
        assert!(matches!(apply(&mut t, 2, 0, &reading(&all_tags)), Outcome::Conflict { .. }));
        // An edge longer than allowed, or with keys that don't match, is refused.
        let long = Read::Edge { model: ITEM, index: None, range: KeyRange::all(), from: None, to: None, end: End::First, limit: EDGE_LIMIT as u32 + 1, seen: vec![], keys: vec![] };
        let unmatched = Read::Edge { model: ITEM, index: Some("tag".into()), range: KeyRange::all(), from: None, to: None, end: End::First, limit: 2, seen: vec![2u32.to_key()], keys: vec![] };
        for r in [long, unmatched] {
            assert!(matches!(apply(&mut s.clone(), 1, 0, &reading(&r)), Outcome::Invalid { .. }), "{r:?}");
        }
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
        let at = |v: u32, k: u32, tag: &str| Write::Put { model: ITEM, key: k.to_key(), value: json("1"), indexes: vec![IndexKey { index: "tag".into(), key: tag.to_key() }], model_version: v, items: vec![], stamps: Stamps::default(), sums: Default::default() };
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
        let v2row = |k: u32| Write::Put { model: ITEM, key: k.to_key(), value: json("2"), indexes: vec![IndexKey { index: "colour".into(), key: "red".to_key() }], model_version: 2, items: vec![], stamps: Stamps::default(), sums: Default::default() };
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
    fn a_command_decided_after_its_time_changes_nothing_whatever_it_is() {
        let mut s = MemStore::with_schema(&schema());
        let e = Envelope::new(vec![], vec![put(ITEM, 1, "1", &[])]).until(5_000);
        assert_eq!(apply(&mut s, 0, 5_001, &e), Outcome::Expired);
        assert!(s.scan(ITEM, &KeyRange::all()).is_empty());
        assert_eq!(s.applied_index(), 1, "it still has its place in the log");
        assert_eq!(apply(&mut s, 1, 5_000, &e), Outcome::Committed, "in time");
        // Before anything else is looked at: here, a model that doesn't exist.
        let bad = Envelope::new(vec![], vec![put(9, 1, "1", &[])]).until(5_000);
        assert_eq!(apply(&mut s, 2, 5_001, &bad), Outcome::Expired);
        assert!(matches!(apply(&mut s, 3, 5_000, &bad), Outcome::Invalid { .. }));
        // Format 7, as haplak-db 0.4.0 wrote it, counts whenever it's decided.
        let seven = r#"{"format":7,"writes":[{"remove":{"model":1,"key":"00000001"}}]}"#;
        assert_eq!(apply_command(&mut s, 4, u64::MAX, seven), Ok(Outcome::Committed));
    }

    #[test]
    fn invalid_commands_change_nothing_and_new_formats_halt() {
        let mut s = MemStore::with_schema(&schema());
        let unknown_model = Envelope::new(vec![], vec![put(9, 1, "1", &[])]);
        assert!(matches!(apply(&mut s, 0, 0, &unknown_model), Outcome::Invalid { .. }));
        let unknown_index = Envelope::new(vec![], vec![put(ITEM, 1, "1", &[("colour", "red")])]);
        assert!(matches!(apply(&mut s, 1, 0, &unknown_index), Outcome::Invalid { .. }));
        assert!(matches!(apply_command(&mut s, 2, 0, "not json"), Ok(Outcome::Invalid { .. })));
        assert_eq!(apply_command(&mut s, 3, 0, r#"{"format":10,"writes":[]}"#), Err(Halt::UnknownFormat(10)));
        assert_eq!(s.applied_index(), 3, "a halt does not count as applied");
        assert!(s.scan(ITEM, &KeyRange::all()).is_empty());
    }

    mod sums {
        use super::*;
        use crate::pure::amount::IntType;

        const ORDER: TableId = 3;

        /// Orders, each with a total: summed over the table (`total`), by day (`by_day`), and
        /// by product (`by_product`: an order of several products adds to each), with `gift`
        /// an optional index (most orders have no key there) grouping `gifted`.
        fn schema() -> Schema {
            Schema::new()
                .model(ORDER, "Order", 1, &[("day", false), ("product", false), ("gift", false)])
                .sum(ORDER, "total", None)
                .sum(ORDER, "by_day", Some("day"))
                .sum(ORDER, "by_product", Some("product"))
                .sum(ORDER, "gifted", Some("gift"))
        }

        /// An order of `pence` on `day`, of `products`, as model version `v`, giving a value
        /// for each of `sums` (all four, if `None`).
        fn order_as(v: u32, k: u32, day: u32, products: &[u32], gift: bool, pence: impl Into<Amount>, sums: Option<&[&str]>) -> Write {
            let pence: Amount = pence.into();
            let mut indexes = vec![IndexKey { index: "day".into(), key: day.to_key() }];
            indexes.extend(products.iter().map(|p| IndexKey { index: "product".into(), key: p.to_key() }));
            if gift {
                indexes.push(IndexKey { index: "gift".into(), key: "yes".to_key() });
            }
            let names = sums.unwrap_or(&["total", "by_day", "by_product", "gifted"]);
            let sums = names.iter().map(|n| (n.to_string(), pence)).collect();
            Write::Put { model: ORDER, key: k.to_key(), value: json("{}"), indexes, model_version: v, items: vec![], stamps: Stamps::default(), sums }
        }

        fn order(k: u32, day: u32, products: &[u32], pence: impl Into<Amount>) -> Write {
            order_as(0, k, day, products, false, pence, None)
        }

        fn total(s: &MemStore, sum: &str, group: Option<u32>) -> i128 {
            Store::sum_total(s, ORDER, sum, &group.map_or(Key::default(), |g| g.to_key())).try_into().unwrap()
        }

        /// The groups of a sum with totals, and the totals.
        fn totals(s: &MemStore, sum: &str) -> Vec<(Key, i128)> {
            Store::sum_totals(s, ORDER, sum).into_iter().map(|(k, t)| (k, t.try_into().unwrap())).collect()
        }

        fn commit(s: &mut MemStore, writes: Vec<Write>) {
            let at = s.applied_index();
            assert_eq!(apply(s, at, 0, &Envelope::new(vec![], writes)), Outcome::Committed);
            s.check_sums().unwrap();
            s.check_indexes().unwrap();
        }

        #[test]
        fn totals_follow_inserts_updates_and_removals() {
            let mut s = MemStore::with_schema(&schema());
            commit(&mut s, vec![order(1, 10, &[7], 500), order(2, 10, &[7, 8], 250)]);
            assert_eq!(total(&s, "total", None), 750);
            assert_eq!(total(&s, "by_day", Some(10)), 750);
            // A row with two keys in `by` adds to each.
            assert_eq!((total(&s, "by_product", Some(7)), total(&s, "by_product", Some(8))), (750, 250));
            // A row the optional index leaves out adds nothing.
            assert_eq!(totals(&s, "gifted"), vec![]);
            commit(&mut s, vec![order_as(0, 3, 11, &[8], true, 40, None)]);
            assert_eq!(totals(&s, "gifted"), vec![("yes".to_key(), 40)]);
            // An update moving an order to another day, with another value and products.
            commit(&mut s, vec![order(2, 11, &[9], -100)]);
            assert_eq!(total(&s, "total", None), 440);
            assert_eq!((total(&s, "by_day", Some(10)), total(&s, "by_day", Some(11))), (500, -60));
            assert_eq!((total(&s, "by_product", Some(7)), total(&s, "by_product", Some(8)), total(&s, "by_product", Some(9))), (500, 40, -100));
            // Removals take values off; a total that reaches 0 is forgotten.
            commit(&mut s, vec![Write::Remove { model: ORDER, key: 1u32.to_key() }]);
            assert_eq!(totals(&s, "by_day"), vec![(11u32.to_key(), -60)]);
            commit(&mut s, vec![Write::Remove { model: ORDER, key: 2u32.to_key() }, Write::Remove { model: ORDER, key: 3u32.to_key() }]);
            for sum in ["total", "by_day", "by_product", "gifted"] {
                assert_eq!(totals(&s, sum), vec![], "{sum}");
            }
            // Values at the ends of i64 add up without overflowing.
            commit(&mut s, vec![order(1, 1, &[], i64::MAX), order(2, 1, &[], i64::MAX), order(3, 2, &[], i64::MIN)]);
            assert_eq!(total(&s, "total", None), i128::from(i64::MAX) * 2 + i128::from(i64::MIN));
        }

        #[test]
        fn a_write_that_would_take_a_total_past_its_type_is_refused() {
            let sums_of = |of: IntType| {
                let mut schema = schema();
                schema.models.get_mut(&ORDER).unwrap().sums.values_mut().for_each(|d| d.of = of);
                MemStore::with_schema(&schema)
            };
            // Sums of `u8`s: their totals are `u64`s, so they pass 16 bits freely.
            let mut s = sums_of(IntType::U8);
            let negative = Envelope::new(vec![], vec![order(1, 10, &[], -1)]);
            assert!(matches!(apply(&mut s, 0, 0, &negative), Outcome::Invalid { reason } if reason.contains("u8")));
            commit(&mut s, (1..=258).map(|k| order(k, 10, &[], 255)).collect());
            assert_eq!(total(&s, "total", None), 65_790);
            // Sums of `u128`s, which the macro refuses (their totals are `u128`s too), are the
            // ones few enough rows can overflow to test it.
            let mut s = sums_of(IntType::U128);
            commit(&mut s, vec![order(1, 10, &[], u128::MAX - 5), order(2, 10, &[], 5)]);
            let kept = |s: &MemStore, sum: &str, of: Key| Store::sum_total(s, ORDER, sum, &of);
            assert_eq!(kept(&s, "total", Key::default()), Amount::from(u128::MAX));
            let at = s.applied_index();
            let over = Envelope::new(vec![], vec![order(3, 10, &[], 1)]);
            assert_eq!(apply(&mut s, at, 0, &over), Outcome::SumOverflow { model: ORDER, sum: "by_day".into() });
            // Room made in the same write, by an update or a removal, is room.
            commit(&mut s, vec![order(3, 10, &[], 1), order(1, 10, &[], u128::MAX - 6)]);
            commit(&mut s, vec![order(4, 10, &[], 5), Write::Remove { model: ORDER, key: 2u32.to_key() }]);
            assert_eq!(kept(&s, "by_day", 10u32.to_key()), Amount::from(u128::MAX));
            // A signed sum (of `i64`s here) doesn't take what an unsigned one does.
            let mut s = MemStore::with_schema(&schema());
            let big = Envelope::new(vec![], vec![order(1, 10, &[], u64::MAX)]);
            assert!(matches!(apply(&mut s, 0, 0, &big), Outcome::Invalid { reason } if reason.contains("i64")));
        }

        /// A product's `stock` (a sum of its own) is at least its lines' `by_product`.
        mod bounds {
            use super::*;
            use crate::pure::schema::SumRef;

            const PRODUCT: TableId = 4;
            const LINE: TableId = 5;

            fn schema() -> Schema {
                let mut s = Schema::new().model(PRODUCT, "Product", 1, &[]).sum(PRODUCT, "stock", None).model(LINE, "Line", 1, &[("product", false)]).sum(LINE, "by_product", Some("product"));
                s.models.get_mut(&PRODUCT).unwrap().sums.get_mut("stock").unwrap().at_least = Some(SumRef { model: LINE, sum: "by_product".into() });
                s
            }

            fn product(k: u32, stock: i64) -> Write {
                let sums = [("stock".to_string(), Amount::from(stock))].into();
                Write::Put { model: PRODUCT, key: k.to_key(), value: json("{}"), indexes: vec![], model_version: 0, items: vec![], stamps: Stamps::default(), sums }
            }

            fn line(k: u32, product: u32, quantity: i64) -> Write {
                let sums = [("by_product".to_string(), Amount::from(quantity))].into();
                let indexes = vec![IndexKey { index: "product".into(), key: product.to_key() }];
                Write::Put { model: LINE, key: k.to_key(), value: json("{}"), indexes, model_version: 0, items: vec![], stamps: Stamps::default(), sums }
            }

            fn refused(s: &mut MemStore, writes: Vec<Write>) -> Outcome {
                let at = s.applied_index();
                apply(s, at, 0, &Envelope::new(vec![], writes))
            }

            fn below(product: u32, short_by: i64) -> Outcome {
                Outcome::BelowSum { model: PRODUCT, sum: "stock".into(), key: product.to_key(), by: LINE, by_sum: "by_product".into(), short_by: Amount::from(short_by) }
            }

            #[test]
            fn a_row_may_never_have_less_than_its_bound() {
                let mut s = MemStore::with_schema(&schema());
                commit(&mut s, vec![product(1, 2), product(2, 5), line(1, 1, 2)]);
                // A line past the stock is refused, whoever writes it: here, with no check
                // before it was sent.
                assert_eq!(refused(&mut s, vec![line(2, 1, 1)]), below(1, 1));
                // So is lowering the stock below what lines hold.
                assert_eq!(refused(&mut s, vec![product(1, 0)]), below(1, 2));
                // Other products are bounded by their own lines only.
                commit(&mut s, vec![line(2, 2, 5)]);
                // Room made in the same write is room: the line goes, and the stock with it.
                commit(&mut s, vec![Write::Remove { model: LINE, key: 1u32.to_key() }, product(1, 0)]);
                // Moving a line to another product checks that one.
                assert_eq!(refused(&mut s, vec![line(2, 1, 5)]), below(1, 5));
                // A product written before the bound (no value for the sum) isn't bounded.
                let bare = Write::Put { model: PRODUCT, key: 3u32.to_key(), value: json("{}"), indexes: vec![], model_version: 0, items: vec![], stamps: Stamps::default(), sums: BTreeMap::new() };
                assert!(matches!(refused(&mut s, vec![bare]), Outcome::Invalid { .. }), "a write lacking a sum's value is invalid already");
            }
        }

        /// An order's `refunded` (a sum of its own) is at most its payments' `by_order`.
        mod upper_bounds {
            use super::*;
            use crate::pure::schema::SumRef;

            const ORDERS: TableId = 4;
            const PAYMENT: TableId = 5;

            fn schema(payments: &[(&str, bool)]) -> Schema {
                let mut s = Schema::new().model(ORDERS, "Orders", 1, &[]).sum(ORDERS, "refunded", None).model(PAYMENT, "Payment", 1, payments);
                if !payments.is_empty() {
                    s = s.sum(PAYMENT, "by_order", Some("order"));
                    s.models.get_mut(&ORDERS).unwrap().sums.get_mut("refunded").unwrap().at_most = Some(SumRef { model: PAYMENT, sum: "by_order".into() });
                }
                s
            }

            fn order(k: u32, refunded: i64) -> Write {
                let sums = [("refunded".to_string(), Amount::from(refunded))].into();
                Write::Put { model: ORDERS, key: k.to_key(), value: json("{}"), indexes: vec![], model_version: 0, items: vec![], stamps: Stamps::default(), sums }
            }

            fn payment(k: u32, order: u32, amount: i64) -> Write {
                let sums = [("by_order".to_string(), Amount::from(amount))].into();
                let indexes = vec![IndexKey { index: "order".into(), key: order.to_key() }];
                Write::Put { model: PAYMENT, key: k.to_key(), value: json("{}"), indexes, model_version: 0, items: vec![], stamps: Stamps::default(), sums }
            }

            fn unpay(k: u32) -> Write {
                Write::Remove { model: PAYMENT, key: k.to_key() }
            }

            fn refused(s: &mut MemStore, writes: Vec<Write>) -> Outcome {
                let at = s.applied_index();
                apply(s, at, 0, &Envelope::new(vec![], writes))
            }

            fn above(order: u32, over_by: i64) -> Outcome {
                Outcome::AboveSum { model: ORDERS, sum: "refunded".into(), key: order.to_key(), by: PAYMENT, by_sum: "by_order".into(), over_by: Amount::from(over_by) }
            }

            #[test]
            fn a_row_may_never_have_more_than_its_bound() {
                let mut s = MemStore::with_schema(&schema(&[("order", false)]));
                // Nothing is paid yet, so nothing can be refunded, unless both are written at once.
                assert_eq!(refused(&mut s, vec![order(1, 5)]), above(1, 5));
                commit(&mut s, vec![order(1, 5), payment(1, 1, 5), order(2, 0)]);
                assert_eq!(refused(&mut s, vec![order(1, 6)]), above(1, 1));
                // What was paid can't go below what was refunded: not by a removal, a lower
                // amount, or a move to another order.
                assert_eq!(refused(&mut s, vec![unpay(1)]), above(1, 5));
                assert_eq!(refused(&mut s, vec![payment(1, 1, 3)]), above(1, 2));
                assert_eq!(refused(&mut s, vec![payment(1, 2, 5)]), above(1, 5));
                // Unless the refund goes too, or another payment covers it, in the same write.
                commit(&mut s, vec![unpay(1), payment(2, 1, 4), payment(3, 1, 1)]);
                commit(&mut s, vec![unpay(2), order(1, 1)]);
                // An order that has gone has no bound.
                commit(&mut s, vec![Write::Remove { model: ORDERS, key: 1u32.to_key() }, unpay(3)]);
            }

            /// Totals still being built are too low, so they'd refuse what they shouldn't.
            #[test]
            fn an_upper_bound_waits_for_the_totals_to_be_built() {
                let mut s = MemStore::with_schema(&schema(&[]));
                let old = Write::Put { model: PAYMENT, key: 1u32.to_key(), value: json("{}"), indexes: vec![], model_version: 0, items: vec![], stamps: Stamps::default(), sums: BTreeMap::new() };
                commit(&mut s, vec![old]);
                let mut next = schema(&[("order", false)]);
                next.models.values_mut().for_each(|d| d.version = 2);
                let at = s.applied_index();
                assert_eq!(apply(&mut s, at, 0, &Envelope::define(next.models)), Outcome::Committed);
                let v2 = |w: Write| match w {
                    Write::Put { model, key, value, indexes, items, stamps, sums, .. } => Write::Put { model, key, value, indexes, model_version: 2, items, stamps, sums },
                    gone => gone,
                };
                // (The orders had no rows, so their own sum is ready.) Payment 1 isn't counted yet.
                commit(&mut s, vec![v2(order(1, 5))]);
                commit(&mut s, vec![v2(payment(1, 1, 5))]);
                let at = s.applied_index();
                assert_eq!(apply(&mut s, at, 0, &Envelope::finish(vec![PAYMENT])), Outcome::Committed);
                assert_eq!(refused(&mut s, vec![v2(order(1, 6))]), above(1, 1));
            }
        }

        #[test]
        fn writers_adding_to_one_total_do_not_conflict() {
            let mut s = MemStore::with_schema(&schema());
            // Two transactions from one snapshot, each adding an order to day 10, each having
            // read its own order's key (absent).
            let adding = |k: u32| Envelope::new(vec![Read::Get { model: ORDER, key: k.to_key(), version: None }], vec![order(k, 10, &[], 100)]);
            assert_eq!(apply(&mut s, 0, 0, &adding(1)), Outcome::Committed);
            assert_eq!(apply(&mut s, 1, 0, &adding(2)), Outcome::Committed);
            assert_eq!(total(&s, "by_day", Some(10)), 200);
        }

        #[test]
        fn a_write_gives_every_sum_and_no_other() {
            let mut s = MemStore::with_schema(&schema());
            let lacking = order_as(0, 1, 10, &[], false, 5, Some(&["total", "by_day", "by_product"]));
            assert!(matches!(apply(&mut s, 0, 0, &Envelope::new(vec![], vec![lacking])), Outcome::Invalid { reason } if reason.contains("gifted")));
            let extra = order_as(0, 1, 10, &[], false, 5, Some(&["total", "by_day", "by_product", "gifted", "tax"]));
            assert!(matches!(apply(&mut s, 1, 0, &Envelope::new(vec![], vec![extra])), Outcome::Invalid { reason } if reason.contains("tax")));
            assert!(totals(&s, "total").is_empty());
            // A value its sum's type can't have: past i64 for a signed sum.
            let big = order(1, 10, &[], i128::from(i64::MAX) + 1);
            assert!(matches!(apply(&mut s, 2, 0, &Envelope::new(vec![], vec![big])), Outcome::Invalid { reason } if reason.contains("i64")));
            // A definition grouping a sum by an index it doesn't have.
            let bad = Schema::new().model(9, "Bad", 1, &[]).sum(9, "x", Some("day"));
            assert!(matches!(apply(&mut s, 3, 0, &Envelope::define(bad.models)), Outcome::Invalid { .. }));
        }

        #[test]
        fn a_new_sum_builds_until_the_migration_finishes_and_a_dropped_one_is_forgotten() {
            let v1 = Schema::new().model(ORDER, "Order", 1, &[("day", false), ("product", false), ("gift", false)]).sum(ORDER, "total", None);
            let v2 = Schema::new().model(ORDER, "Order", 2, &[("day", false), ("product", false), ("gift", false)]).sum(ORDER, "by_day", Some("day"));
            let mut s = MemStore::default();
            apply(&mut s, 0, 0, &Envelope::define(v1.models.clone()));
            commit(&mut s, vec![order_as(1, 1, 10, &[], false, 300, Some(&["total"])), order_as(1, 2, 11, &[], false, 200, Some(&["total"]))]);
            assert_eq!(total(&s, "total", None), 500);
            // Version 2 drops "total" (its totals, and the rows' values, go) and adds "by_day",
            // building: there are rows.
            assert_eq!(apply(&mut s, 2, 0, &Envelope::define(v2.models.clone())), Outcome::Committed);
            let def = Store::model(&s, ORDER).unwrap();
            assert!(def.sums["by_day"].building && !def.sums.contains_key("total"));
            assert!(totals(&s, "total").is_empty());
            assert!(s.rows(ORDER).all(|(_, r)| r.sums.is_empty()));
            s.check_sums().unwrap();
            // While it builds, older code may still write, without the new sum (and its value
            // for the dropped one is ignored).
            commit(&mut s, vec![order_as(1, 3, 10, &[], false, 50, Some(&["total"]))]);
            assert!(totals(&s, "by_day").is_empty());
            // The migration rewrites every row as version 2.
            commit(&mut s, (1..=3).map(|k| order_as(2, k, 10 + k % 2, &[], false, 100 * i128::from(k), Some(&["by_day"]))).collect());
            assert_eq!(apply(&mut s, 5, 0, &Envelope::finish(vec![ORDER])), Outcome::Committed);
            assert!(!Store::model(&s, ORDER).unwrap().sums["by_day"].building);
            assert_eq!(totals(&s, "by_day"), vec![(10u32.to_key(), 200), (11u32.to_key(), 400)]);
            // Now every write gives it.
            assert!(matches!(apply(&mut s, 6, 0, &Envelope::new(vec![], vec![order_as(2, 4, 10, &[], false, 1, Some(&[]))])), Outcome::Invalid { .. }));
            // Adding "total" back, under the same name, starts from nothing.
            let v3 = Schema::new().model(ORDER, "Order", 3, &[("day", false), ("product", false), ("gift", false)]).sum(ORDER, "by_day", Some("day")).sum(ORDER, "total", None);
            assert_eq!(apply(&mut s, 7, 0, &Envelope::define(v3.models.clone())), Outcome::Committed);
            assert!(Store::model(&s, ORDER).unwrap().sums["total"].building);
            commit(&mut s, (1..=3).map(|k| order_as(3, k, 10, &[], false, 1, Some(&["by_day", "total"]))).collect());
            assert_eq!(apply(&mut s, 9, 0, &Envelope::finish(vec![ORDER])), Outcome::Committed);
            assert_eq!((total(&s, "total", None), total(&s, "by_day", Some(10))), (3, 3));
            // A sum can't change how it groups.
            let regrouped = Schema::new().model(ORDER, "Order", 4, &[("day", false), ("product", false), ("gift", false)]).sum(ORDER, "by_day", Some("product")).sum(ORDER, "total", None);
            assert!(matches!(apply(&mut s, 10, 0, &Envelope::define(regrouped.models)), Outcome::Invalid { reason } if reason.contains("by_day")));
            // A sum added to an empty table is ready at once.
            let mut e = MemStore::default();
            apply(&mut e, 0, 0, &Envelope::define(v1.models.clone()));
            apply(&mut e, 1, 0, &Envelope::define(v2.models.clone()));
            assert!(!Store::model(&e, ORDER).unwrap().sums["by_day"].building);
        }
    }

    mod references {
        use super::*;
        use crate::pure::schema::OnDelete;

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
            Write::Put { model, key: k.to_key(), value: json("{}"), indexes, model_version: 0, items: vec![], stamps: Stamps::default(), sums: Default::default() }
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
                Write::Put { model, key, value, indexes, model_version: 2, items: vec![], stamps: Stamps::default(), sums: Default::default() }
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
            Write::Put { model, key, value, indexes, model_version, items: items.iter().map(|&i| c(i)).collect(), stamps: Stamps::default(), sums: Default::default() }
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
        let pending = crate::pure::time::PENDING_MS;
        let at = |index: &str, stamps: Stamps| Write::Put {
            model: if index == "email" { USER } else { ITEM },
            key: 1u32.to_key(),
            value: json(&format!("{{\"at\":{pending}}}")),
            indexes: vec![IndexKey { index: index.into(), key: pending.to_key() }],
            model_version: 0,
            items: vec![],
            stamps,
            sums: Default::default(),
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
