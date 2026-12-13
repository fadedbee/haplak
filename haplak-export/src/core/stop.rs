//! Which schema transactions stop a change export.
//!
//! A change export writes every row in the exporting code's current version, and never alters
//! a copy's tables. So it can't cross a schema transaction that gives an exported model a new
//! version with different fields (a different fingerprint), or that defines a model the copy
//! doesn't have yet (when it exports every model): the copy needs a fresh dump. A new version
//! that changes only secondary indexes keeps its fingerprint, and becomes index changes,
//! unless it changes a checked reference (a foreign key in the copy): that needs a fresh dump
//! too.
//!
//! Pure: no IO, clocks or threads.

use haplak_db::core::schema::ModelDef;
use haplak_db::{TableId, Reference};
use std::collections::{BTreeMap, BTreeSet};

/// What a copy holds of one model, as an export goes along.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub version: u32,
    pub fingerprint: Option<String>,
    /// Index name to whether it is unique.
    pub indexes: BTreeMap<String, bool>,
    /// The checked references, by index name.
    pub references: BTreeMap<String, Reference>,
}

impl Held {
    pub fn of(def: &ModelDef) -> Held {
        Held { version: def.version, fingerprint: def.fields_hash.clone(), indexes: def.indexes.iter().map(|(n, i)| (n.clone(), i.unique)).collect(), references: references(def) }
    }
}

fn references(def: &ModelDef) -> BTreeMap<String, Reference> {
    def.indexes.iter().filter_map(|(n, i)| i.references.map(|r| (n.clone(), r))).collect()
}

/// Why a change export must stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    pub model: String,
    pub slot: u64,
    /// The version the copy has (`None`: the copy doesn't have the model).
    pub from: Option<u32>,
    pub to: u32,
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.from {
            Some(from) => write!(f, "{} changed shape at slot {} (version {from} to {}): the copy needs a fresh dump", self.model, self.slot, self.to),
            None => write!(f, "{} was added at slot {} (version {}): the copy needs a fresh dump", self.model, self.slot, self.to),
        }
    }
}

/// What a schema transaction means for an export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Index changes to one model, which moves to `version`.
    Index { model: TableId, version: u32, create: BTreeMap<String, bool>, drop: Vec<String> },
    Stop(Stop),
}

/// Applies one committed schema transaction (`define`) at `slot` to what the copy holds.
/// `exported`: the models being exported (every model the code knows, unless the export
/// names some), so a model the copy doesn't hold yet stops it.
pub fn on_define(held: &mut BTreeMap<TableId, Held>, exported: &BTreeSet<TableId>, define: &BTreeMap<TableId, ModelDef>, slot: u64) -> Vec<Effect> {
    let mut out = Vec::new();
    for (&id, def) in define {
        if !exported.contains(&id) {
            continue;
        }
        match held.get_mut(&id) {
            None => out.push(Effect::Stop(Stop { model: def.name.clone(), slot, from: None, to: def.version })),
            Some(h) if def.version <= h.version => {} // the same (or an older) version: nothing changes
            Some(h) if def.fields_hash.is_some() && def.fields_hash == h.fingerprint && references(def) == h.references => {
                let new: BTreeMap<String, bool> = def.indexes.iter().map(|(n, i)| (n.clone(), i.unique)).collect();
                let create: BTreeMap<String, bool> = new.iter().filter(|(n, _)| !h.indexes.contains_key(*n)).map(|(n, u)| (n.clone(), *u)).collect();
                let drop: Vec<String> = h.indexes.keys().filter(|n| !new.contains_key(*n)).cloned().collect();
                *h = Held { version: def.version, fingerprint: def.fields_hash.clone(), indexes: new, references: references(def) };
                out.push(Effect::Index { model: id, version: def.version, create, drop });
            }
            Some(h) => out.push(Effect::Stop(Stop { model: def.name.clone(), slot, from: Some(h.version), to: def.version })),
        }
    }
    out
}

/// What a copy held at the start of a range, for each exported model: worked back from what
/// is recorded now (`now`), every definition recorded so far (`history`), and the committed
/// schema transactions in the range (`defines`, in order). A model the range defines for the
/// first time isn't held.
pub fn held_at_start(
    now: &BTreeMap<TableId, ModelDef>,
    history: &BTreeMap<(TableId, u32), ModelDef>,
    exported: &BTreeSet<TableId>,
    defines: &[(u64, BTreeMap<TableId, ModelDef>)],
) -> BTreeMap<TableId, Held> {
    let mut held = BTreeMap::new();
    for &id in exported {
        let first_new = defines.iter().filter_map(|(_, d)| d.get(&id)).map(|d| d.version).min();
        let def = match first_new {
            // The version before the first one the range records.
            Some(v) => history.range((id, 0)..(id, v)).next_back().map(|(_, d)| d.clone()),
            None => now.get(&id).cloned(),
        };
        if let Some(def) = def {
            held.insert(id, Held::of(&def));
        }
    }
    held
}

#[cfg(test)]
mod tests {
    use super::*;
    use haplak_db::Schema;

    fn def(version: u32, hash: &str, indexes: &[(&str, bool)]) -> ModelDef {
        let mut d = Schema::new().model(1, "Item", version, indexes).models[&1].clone();
        d.fields_hash = Some(hash.into());
        d
    }

    #[test]
    fn index_only_versions_carry_on_and_others_stop() {
        let exported = BTreeSet::from([1]);
        let mut held = BTreeMap::from([(1, Held::of(&def(1, "aa", &[("tag", false)])))]);
        // The same version again (another node opening): nothing.
        assert!(on_define(&mut held, &exported, &BTreeMap::from([(1, def(1, "aa", &[("tag", false)]))]), 5).is_empty());
        // A new version, same fields, a different index.
        let effects = on_define(&mut held, &exported, &BTreeMap::from([(1, def(2, "aa", &[("kind", true)]))]), 6);
        assert_eq!(effects, vec![Effect::Index { model: 1, version: 2, create: BTreeMap::from([("kind".into(), true)]), drop: vec!["tag".into()] }]);
        assert_eq!(held[&1].version, 2);
        // New fields: stop.
        let effects = on_define(&mut held, &exported, &BTreeMap::from([(1, def(3, "bb", &[("kind", true)]))]), 7);
        assert_eq!(effects, vec![Effect::Stop(Stop { model: "Item".into(), slot: 7, from: Some(2), to: 3 })]);
        // A model the copy doesn't have: stop too.
        let mut none = BTreeMap::new();
        assert!(matches!(on_define(&mut none, &exported, &BTreeMap::from([(1, def(1, "aa", &[]))]), 8)[..], [Effect::Stop(Stop { from: None, .. })]));
    }

    #[test]
    fn the_start_is_worked_back_from_history() {
        let now = BTreeMap::from([(1, def(3, "aa", &[]))]);
        let history = BTreeMap::from([((1, 1), def(1, "zz", &[])), ((1, 2), def(2, "aa", &[("tag", false)])), ((1, 3), def(3, "aa", &[]))]);
        let exported = BTreeSet::from([1]);
        // No definitions in the range: what is recorded now.
        assert_eq!(held_at_start(&now, &history, &exported, &[])[&1].version, 3);
        // Version 3 recorded in the range: the copy had version 2.
        let defines = vec![(9, BTreeMap::from([(1, def(3, "aa", &[]))]))];
        let held = held_at_start(&now, &history, &exported, &defines);
        assert_eq!((held[&1].version, held[&1].indexes.len()), (2, 1));
    }
}
