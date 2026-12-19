//! The schema: which models exist, and their secondary indexes.
//!
//! Applying needs to know which models and indexes exist, which indexes are unique, and
//! which are checked references to another model. The schema is recorded in the log, by
//! schema transactions (an envelope's `define`), and kept in the store, so every node agrees
//! on it from the same command on. See [`super::apply`] for the rules a definition follows.
//!
//! Pure: no IO, clocks or threads.

use super::envelope::TableId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One secondary index of a model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexDef {
    /// At most one row may have each key.
    pub unique: bool,
    /// Added to a table that already had rows, and not yet covering them all: queries on it
    /// are refused until a migration finishes (recorded by the log; definitions from code
    /// leave it false).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub building: bool,
    /// A checked reference: every key in this index names a row of another model that
    /// exists (see [`super::apply`]). Part of the definition, so changing it needs a new
    /// model version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<Reference>,
    /// What its keys are made from, if not simply the field it is named after (`customer,
    /// placed_at`, `by(email)`): a new version can't change it (see [`super::apply`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<String>,
}

/// What a checked reference names, and what removing that row does to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    /// The model whose primary keys this index's keys are.
    pub model: TableId,
    pub on_delete: OnDelete,
}

/// What deleting a row still referred to does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnDelete {
    /// The deletion is refused (SQL's `ON DELETE RESTRICT`).
    Restrict,
    /// The transaction that deletes it sets each reference to it to none (SQL's `ON DELETE SET NULL`; the applier only
    /// checks that it did: it can't edit a row's value).
    SetNull,
    /// The transaction that deletes it deletes the rows that refer to it too, and theirs (SQL's
    /// `ON DELETE CASCADE`; the applier only checks that none is left).
    Cascade,
}

/// How a model's values are serialised.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    /// serde_json: readable in the log (the default).
    #[default]
    Json,
    /// postcard: compact, for bulky tables.
    Postcard,
}

/// One model: a table of rows, by primary key, and its secondary indexes, by name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDef {
    pub name: String,
    pub version: u32,
    #[serde(default)]
    pub encoding: Encoding,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub indexes: BTreeMap<String, IndexDef>,
    /// The fingerprint of the version's field description
    /// ([`super::fields::FieldsDef::fingerprint`]); `None` for a byte-level model, or one
    /// recorded before fingerprints existed (filled in when code that has one opens it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields_hash: Option<String>,
    /// The oldest version some rows may still be of, until a migration has rewritten them all
    /// (recorded by the log, as `building` is; definitions from code leave it out). `None`:
    /// every row is of this version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows_from: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schema {
    pub models: BTreeMap<TableId, ModelDef>,
}

impl Schema {
    pub fn new() -> Schema {
        Schema::default()
    }

    /// Adds a JSON model with these `(index name, unique)` secondary indexes.
    pub fn model(mut self, id: TableId, name: &str, version: u32, indexes: &[(&str, bool)]) -> Schema {
        let indexes = indexes.iter().map(|&(n, unique)| (n.to_string(), IndexDef { unique, building: false, references: None, over: None })).collect();
        self.models.insert(id, ModelDef { name: name.into(), version, encoding: Encoding::Json, indexes, fields_hash: None, rows_from: None });
        self
    }

    pub fn index(&self, model: TableId, index: &str) -> Option<&IndexDef> {
        self.models.get(&model)?.indexes.get(index)
    }

    /// Makes index `index` of `model` a checked reference to `target` (for tests).
    pub fn reference(mut self, model: TableId, index: &str, target: TableId, on_delete: OnDelete) -> Schema {
        let def = self.models.get_mut(&model).and_then(|m| m.indexes.get_mut(index)).expect("the model and index are defined");
        def.references = Some(Reference { model: target, on_delete });
        self
    }

    /// The checked references to rows of `target`: `(model, index, on_delete)`. With
    /// `building`, those whose index is still building too.
    pub fn references_to(&self, target: TableId, building: bool) -> Vec<(TableId, &str, OnDelete)> {
        let mut out = Vec::new();
        for (&m, def) in &self.models {
            for (name, i) in &def.indexes {
                if let Some(r) = i.references.filter(|r| r.model == target && (building || !i.building)) {
                    out.push((m, name.as_str(), r.on_delete));
                }
            }
        }
        out
    }
}

impl ModelDef {
    /// The same definition, whatever state its indexes are in. Fingerprints are compared
    /// only when both have one: a definition recorded before fingerprints existed matches its
    /// version with any.
    pub fn same_as(&self, other: &ModelDef) -> bool {
        let shape = |d: &ModelDef| (d.name.clone(), d.version, d.encoding, d.indexes.iter().map(|(n, i)| (n.clone(), i.unique, i.references, i.over.clone())).collect::<Vec<_>>());
        let fields = match (&self.fields_hash, &other.fields_hash) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        shape(self) == shape(other) && fields
    }

    /// Whether `other` (the same version, [`same_as`](Self::same_as) this one) would add the
    /// fingerprint this recorded definition lacks.
    pub fn fills_fingerprint(&self, other: &ModelDef) -> bool {
        self.fields_hash.is_none() && other.fields_hash.is_some()
    }

    /// Whether a migration is in progress: some rows may still be of an older version (and
    /// some index may still be building).
    pub fn migrating(&self) -> bool {
        self.rows_from.is_some()
    }

    /// Why `next`, a later version, can't follow this one, whatever the rows hold.
    pub fn cannot_become(&self, next: &ModelDef) -> Option<String> {
        next.indexes.iter().find_map(|(name, index)| match self.indexes.get(name) {
            Some(o) if o.unique != index.unique => Some(format!("index {name:?} cannot change whether it is unique")),
            // The rows' entries were made the old way, and older code, writing during the
            // migration, would go on making them so.
            Some(o) if o.over != index.over => Some(format!("index {name:?} cannot change what it is over: give it another name")),
            _ => None,
        })
    }
}
