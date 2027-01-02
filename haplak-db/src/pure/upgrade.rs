//! What would happen to a database's data if other code opened it: kept, migrated, or
//! refused. A node says what it holds ([`Inventory`]), and code that hasn't opened it yet judges
//! that against its own models ([`judge`]), so a deployment can find out before it replaces
//! anything.
//!
//! The rules are those a node follows when it opens its database: the same functions decide
//! ([`ModelDef::same_as`], [`ModelDef::cannot_become`], [`rows_to_upgrade`]).
//!
//! Pure: no IO, clocks or threads.

use super::envelope::{OLDEST_FORMAT, TableId};
use super::schema::{ModelDef, Schema};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What [`Finding::Format`] calls the log.
const LOG: &str = "the log";

/// What a node says when it finds data an earlier, incompatible version wrote.
pub const STARTS_AFRESH: &str = "it was written by an earlier version of haplak, which this one can't read: stop every node, delete every node's data (its log and its database), and start again";

/// The on-disk format of the database file (its tables and row layout). Earlier formats
/// were earlier versions'.
pub const DB_FORMAT: u64 = 6;

/// The formats that code must share with the data, and with the other nodes, to use them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Formats {
    /// The database file's ([`DB_FORMAT`]).
    pub database: u64,
    /// The log's transactions' ([`super::envelope::FORMAT`]).
    pub log: u64,
    /// The compacted log's ([`haplak_consensus::pure::base::BASE_FORMAT`]).
    pub base: u64,
    /// The frames nodes send each other ([`haplak_consensus::pure::frame::VERSION`]).
    pub peers: u64,
}

impl Formats {
    /// This code's.
    pub const OURS: Formats = Formats {
        database: DB_FORMAT,
        log: super::envelope::FORMAT as u64,
        base: haplak_consensus::pure::base::BASE_FORMAT as u64,
        peers: haplak_consensus::pure::frame::VERSION as u64,
    };

    /// Each, with what to call it.
    fn named(self) -> [(&'static str, u64); 4] {
        [("the database file", self.database), (LOG, self.log), ("the compacted log", self.base), ("the messages between nodes", self.peers)]
    }
}

/// One model, as a database holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    /// Its definition, as the log recorded it.
    pub definition: ModelDef,
    pub rows: u64,
    /// The version that the node's own program has, which is older if it was put back after
    /// a newer one had begun a migration (none: the node is stopped, or lacks the model).
    pub known: Option<u32>,
}

/// What a node holds: enough to judge other code by, and nothing from any row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[doc(alias = "Holds")]
pub struct Inventory {
    pub formats: Formats,
    pub models: BTreeMap<TableId, Held>,
}

impl Inventory {
    /// Reads what a node of any version said, as JSON. If its formats aren't this code's,
    /// its models may be described in a way this code doesn't know, so they are left out.
    pub fn parse(json: &str) -> Result<Inventory, String> {
        #[derive(Deserialize)]
        struct Outer {
            formats: Formats,
            models: serde_json::Value,
        }
        let outer: Outer = serde_json::from_str(json).map_err(|e| format!("not what a node says it holds: {e}"))?;
        let models = if outer.formats == Formats::OURS { serde_json::from_value(outer.models).map_err(|e| format!("the models it holds: {e}"))? } else { BTreeMap::new() };
        Ok(Inventory { formats: outer.formats, models })
    }
}

/// Which older versions of a model code can read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reads {
    /// Any of them, as the current version ([`crate::Models::reads_older`]).
    pub older: bool,
    /// Those it was given a function for ([`crate::Models::upgrade`]).
    pub from: BTreeSet<u32>,
}

impl Reads {
    pub fn can_read(&self, version: u32) -> bool {
        self.older || self.from.contains(&version)
    }
}

/// The code to judge: its models, and which older rows it can read. A model with no entry in
/// `reads` is byte-level, and has nothing to say about its rows.
#[derive(Clone, Copy, Debug)]
pub struct Code<'a> {
    pub schema: &'a Schema,
    pub reads: &'a BTreeMap<TableId, Reads>,
}

/// The oldest version that a model's `rows` rows, recorded as `held`, may be of, if code
/// with the definition `ours` must upgrade them.
pub fn rows_to_upgrade(held: &ModelDef, rows: u64, ours: &ModelDef) -> Option<u32> {
    if rows == 0 || held.version > ours.version {
        return None;
    }
    held.rows_from.or((held.version < ours.version).then_some(held.version))
}

/// What to do about rows no code reads: the rest of a sentence that names the model.
pub fn no_upgrade(name: &str, from: u32, to: u32) -> String {
    format!(
        "{name} has rows of version {from}, and this code (version {to}) doesn't say how to read them. Add to the App:\n\
         \x20   .migrate_from::<{name}V{from}, {name}>(..)?   with version {from}'s struct, and a function from it to version {to}; or\n\
         \x20   .migrate::<{name}>()   if version {to} can read them as they are (its new fields have\n\
         \x20                            #[serde(default)], or only its indexes changed)"
    )
}

/// What would become of the data, from best to worst.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    /// Kept as it is.
    Keep,
    /// Kept; a migration this code knows is still in progress.
    Migrating,
    /// Kept, and migrated: then older code can't write it.
    Migrate,
    /// Refused: this code can't use it.
    Refuse,
}

/// One thing that judging found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    /// A model the data doesn't have yet.
    New { name: String },
    /// A model this code doesn't have.
    Gone { name: String, rows: u64 },
    /// A newer version of a model with no rows to rewrite.
    Raised { name: String, from: u32, to: u32 },
    /// A newer release began a migration, and the program there now is as old as this code:
    /// it can go on until every node has the newer one.
    Waiting { name: String, from: u32, to: u32 },
    /// A migration that hasn't finished.
    Migrating { name: String, from: u32, to: u32 },
    /// Rows to migrate. `checks`: the fields whose references are checked from now on.
    Migrate { name: String, from: u32, to: u32, rows: u64, checks: Vec<String> },
    /// Another format than this code's.
    Format { what: &'static str, held: u64, ours: u64 },
    /// The same version, defined differently: how.
    Changed { name: String, version: u32, how: Vec<String> },
    /// The data has a newer version than this code.
    Newer { name: String, held: u32, ours: u32 },
    /// Rows this code doesn't say how to read.
    NoUpgrade { name: String, from: u32, to: u32 },
    /// A version that can't follow the one recorded, and why.
    Impossible { name: String, why: String },
}

impl Finding {
    pub fn verdict(&self) -> Verdict {
        match self {
            Finding::New { .. } | Finding::Gone { .. } | Finding::Raised { .. } | Finding::Waiting { .. } => Verdict::Keep,
            Finding::Migrating { .. } => Verdict::Migrating,
            Finding::Migrate { .. } => Verdict::Migrate,
            Finding::Format { .. } | Finding::Changed { .. } | Finding::Newer { .. } | Finding::NoUpgrade { .. } | Finding::Impossible { .. } => Verdict::Refuse,
        }
    }
}

/// `1 row`, `2 rows`.
fn rows_text(rows: u64) -> String {
    format!("{rows} row{}", if rows == 1 { "" } else { "s" })
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Finding::New { name } => write!(f, "{name}: new"),
            Finding::Gone { name, rows } => write!(f, "{name}: not in this code; its {} stay, unseen", rows_text(*rows)),
            Finding::Raised { name, from, to } => write!(f, "{name}: version {from} to {to}, with no rows to rewrite"),
            Finding::Waiting { name, from, to } => write!(f, "{name}: a newer release has begun to migrate it, from version {from} to {to}, which waits until every node has that release"),
            Finding::Migrating { name, from, to } => write!(f, "{name}: still being migrated, from version {from} to {to}"),
            Finding::Migrate { name, from, to, rows, checks } => {
                write!(f, "{name}: version {from} to {to}, rewriting {} once every node runs the new code", rows_text(*rows))?;
                if !checks.is_empty() {
                    write!(f, " (whether each row's {} names a row that exists is only checked as the node starts)", checks.join(" and "))?;
                }
                Ok(())
            }
            Finding::Format { what: LOG, held, ours } if (u64::from(OLDEST_FORMAT)..*ours).contains(held) => write!(
                f,
                "{LOG} is in format {held}. This code keeps the data, but writes format {ours}, which would stop every node still running the older code. So it can't be upgraded a node at a time: stop every node, install this on each, and start them again"
            ),
            Finding::Format { what, held, ours } if held < ours => write!(f, "{what} is in format {held}, which this code (format {ours}) can't read"),
            Finding::Format { what, held, ours } => write!(f, "{what} is in format {held}, newer than this code's ({ours}): is this an older release?"),
            Finding::Changed { name, version, how } => write!(f, "{name}: changed, but still version {version} ({}): give it version {}", how.join(", "), version + 1),
            Finding::Newer { name, held, ours } => write!(f, "{name}: the data has version {held}, and this code only version {ours}: is this an older release?"),
            Finding::NoUpgrade { name, from, to } => f.write_str(&no_upgrade(name, *from, *to)),
            Finding::Impossible { name, why } => write!(f, "{name}: {why}"),
        }
    }
}

/// How `ours` differs from `held`, for a person.
fn differences(held: &ModelDef, ours: &ModelDef) -> Vec<String> {
    let mut out = Vec::new();
    if held.name != ours.name {
        out.push(format!("it was called {}", held.name));
    }
    if held.encoding != ours.encoding {
        out.push("its encoding".into());
    }
    if matches!((&held.fields_hash, &ours.fields_hash), (Some(a), Some(b)) if a != b) {
        out.push("its fields".into());
    }
    let names: BTreeSet<&String> = held.indexes.keys().chain(ours.indexes.keys()).collect();
    for n in names {
        match (held.indexes.get(n), ours.indexes.get(n)) {
            (None, _) => out.push(format!("index {n} is new")),
            (_, None) => out.push(format!("index {n} is gone")),
            (Some(a), Some(b)) if (a.unique, &a.references, &a.over) != (b.unique, &b.references, &b.over) => out.push(format!("index {n}")),
            _ => {}
        }
    }
    let names: BTreeSet<&String> = held.sums.keys().chain(ours.sums.keys()).collect();
    for n in names {
        match (held.sums.get(n), ours.sums.get(n)) {
            (None, _) => out.push(format!("sum {n} is new")),
            (_, None) => out.push(format!("sum {n} is gone")),
            (Some(a), Some(b)) if (&a.by, &a.over, a.of) != (&b.by, &b.over, b.of) => out.push(format!("sum {n}")),
            (Some(a), Some(b)) if a.at_most != b.at_most => out.push(format!("the most {n} can be")),
            _ => {}
        }
    }
    out
}

/// What would happen if `code` opened a database that holds `inventory`, the worst first.
pub fn judge(inventory: &Inventory, code: Code) -> Vec<Finding> {
    let ours = Formats::OURS.named();
    let formats: Vec<Finding> = inventory.formats.named().into_iter().zip(ours).filter(|(h, o)| h.1 != o.1).map(|(h, o)| Finding::Format { what: h.0, held: h.1, ours: o.1 }).collect();
    if !formats.is_empty() {
        return formats;
    }
    let mut found = Vec::new();
    for (id, held) in &inventory.models {
        let def = &held.definition;
        let name = def.name.clone();
        let Some(next) = code.schema.models.get(id) else {
            found.push(Finding::Gone { name, rows: held.rows });
            continue;
        };
        if def.version > next.version {
            if def.rows_from == Some(next.version) && held.known == Some(next.version) {
                found.push(Finding::Waiting { name, from: next.version, to: def.version });
                continue;
            }
            found.push(Finding::Newer { name, held: def.version, ours: next.version });
            continue;
        }
        if def.version == next.version && !def.same_as(next) {
            found.push(Finding::Changed { name, version: def.version, how: differences(def, next) });
            continue;
        }
        if def.version < next.version
            && let Some(why) = def.cannot_become(next)
        {
            found.push(Finding::Impossible { name, why });
            continue;
        }
        let (name, to) = (next.name.clone(), next.version);
        match rows_to_upgrade(def, held.rows, next) {
            Some(from) if code.reads.get(id).is_some_and(|r| !r.can_read(from)) => found.push(Finding::NoUpgrade { name, from, to }),
            // (If the program there is an older one, the migration hasn't really begun.)
            Some(from) if def.version == to && held.known == Some(to) => found.push(Finding::Migrating { name, from, to }),
            Some(from) => {
                // A check turned on for an index that covers its table already is made at once.
                let was = |n: &String| def.indexes.get(n).map(|i| i.references.map(|r| r.model));
                let checks = next.indexes.iter().filter(|(n, i)| i.references.is_some_and(|r| was(n).is_some_and(|w| w != Some(r.model)))).map(|(n, _)| n.clone()).collect();
                found.push(Finding::Migrate { name, from, to, rows: held.rows, checks });
            }
            None if def.version < to => found.push(Finding::Raised { name, from: def.version, to }),
            None => {}
        }
    }
    for (id, def) in &code.schema.models {
        if !inventory.models.contains_key(id) {
            found.push(Finding::New { name: def.name.clone() });
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.verdict()));
    found
}

/// The worst of what was found.
pub fn verdict(found: &[Finding]) -> Verdict {
    found.iter().map(Finding::verdict).max().unwrap_or(Verdict::Keep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::schema::OnDelete;

    const ITEM: TableId = 1;

    fn inventory(schema: Schema, rows: u64) -> Inventory {
        Inventory { formats: Formats::OURS, models: schema.models.into_iter().map(|(id, definition)| (id, Held { known: Some(definition.version), definition, rows })).collect() }
    }

    fn item(version: u32, indexes: &[(&str, bool)]) -> Schema {
        Schema::new().model(ITEM, "Item", version, indexes)
    }

    fn judged(h: &Inventory, schema: &Schema, reads: Reads) -> Vec<Finding> {
        judge(h, Code { schema, reads: &BTreeMap::from([(ITEM, reads)]) })
    }

    fn older() -> Reads {
        Reads { older: true, ..Reads::default() }
    }

    #[test]
    fn the_same_models_are_kept() {
        let h = inventory(item(1, &[("tag", false)]), 5);
        assert_eq!(judged(&h, &item(1, &[("tag", false)]), Reads::default()), []);
        assert_eq!(verdict(&[]), Verdict::Keep);
        // New and removed models need nothing.
        let found = judged(&h, &Schema::new().model(2, "Other", 1, &[]), Reads::default());
        assert_eq!(found, [Finding::Gone { name: "Item".into(), rows: 5 }, Finding::New { name: "Other".into() }]);
        assert_eq!(verdict(&found), Verdict::Keep);
    }

    #[test]
    fn a_newer_version_migrates_if_the_code_can_read_the_older_rows() {
        let h = inventory(item(1, &[]), 5);
        let next = item(2, &[("tag", false)]);
        let migrate = [Finding::Migrate { name: "Item".into(), from: 1, to: 2, rows: 5, checks: vec![] }];
        assert_eq!(judged(&h, &next, older()), migrate);
        assert_eq!(judged(&h, &next, Reads { from: [1].into(), ..Reads::default() }), migrate);
        assert_eq!(verdict(&migrate), Verdict::Migrate);
        let refused = judged(&h, &next, Reads { from: [3].into(), ..Reads::default() });
        assert_eq!(refused, [Finding::NoUpgrade { name: "Item".into(), from: 1, to: 2 }]);
        assert_eq!(verdict(&refused), Verdict::Refuse);
        assert!(refused[0].to_string().contains(".migrate_from::<ItemV1, Item>(..)?"), "{}", refused[0]);
        // With no rows there is nothing to read, and byte-level code has nothing to say.
        assert_eq!(judged(&inventory(item(1, &[]), 0), &next, Reads::default()), [Finding::Raised { name: "Item".into(), from: 1, to: 2 }]);
        assert_eq!(verdict(&judge(&h, Code { schema: &next, reads: &BTreeMap::new() })), Verdict::Migrate);
    }

    #[test]
    fn an_unfinished_migration_still_needs_its_upgrade() {
        let mut schema = item(2, &[]);
        schema.models.get_mut(&ITEM).unwrap().rows_from = Some(1);
        let h = inventory(schema, 5);
        assert_eq!(judged(&h, &item(2, &[]), older()), [Finding::Migrating { name: "Item".into(), from: 1, to: 2 }]);
        assert_eq!(judged(&h, &item(2, &[]), Reads::default()), [Finding::NoUpgrade { name: "Item".into(), from: 1, to: 2 }]);
        // The older program was put back: the migration is still to come, and that program can
        // be replaced by another as old, until it has.
        let put_back = |known| Inventory { models: h.models.iter().map(|(id, m)| (*id, Held { known, ..m.clone() })).collect(), ..h.clone() };
        assert_eq!(judged(&put_back(Some(1)), &item(2, &[]), older()), [Finding::Migrate { name: "Item".into(), from: 1, to: 2, rows: 5, checks: vec![] }]);
        assert_eq!(judged(&put_back(None), &item(2, &[]), older()), [Finding::Migrate { name: "Item".into(), from: 1, to: 2, rows: 5, checks: vec![] }]);
        let waiting = judged(&put_back(Some(1)), &item(1, &[]), Reads::default());
        assert_eq!((verdict(&waiting), &waiting[..]), (Verdict::Keep, &[Finding::Waiting { name: "Item".into(), from: 1, to: 2 }][..]));
        for known in [Some(2), None] {
            assert_eq!(judged(&put_back(known), &item(1, &[]), Reads::default()), [Finding::Newer { name: "Item".into(), held: 2, ours: 1 }]);
        }
        // Another version on top: some rows may still be the oldest's.
        assert_eq!(judged(&h, &item(3, &[]), Reads { from: [2].into(), ..Reads::default() }), [Finding::NoUpgrade { name: "Item".into(), from: 1, to: 3 }]);
    }

    #[test]
    fn what_this_code_cannot_use_is_refused() {
        let h = inventory(item(2, &[("tag", false)]), 5);
        let one = |schema: Schema| {
            let mut found = judged(&h, &schema, older());
            assert_eq!((found.len(), verdict(&found)), (1, Verdict::Refuse), "{found:?}");
            found.remove(0)
        };
        assert_eq!(one(item(1, &[("tag", false)])), Finding::Newer { name: "Item".into(), held: 2, ours: 1 });
        assert_eq!(one(item(2, &[("tag", true), ("size", false)])), Finding::Changed { name: "Item".into(), version: 2, how: vec!["index size is new".into(), "index tag".into()] });
        // Sums, and an upper bound on one.
        let how = |held: Schema, ours: Schema| match judged(&inventory(held, 5), &ours, Reads::default()).remove(0) {
            Finding::Changed { how, .. } => how,
            other => panic!("{other:?}"),
        };
        let summed = |bound: Option<&str>| {
            let mut s = item(1, &[]).sum(ITEM, "size", None);
            s.models.get_mut(&ITEM).unwrap().sums.get_mut("size").unwrap().at_most = bound.map(|sum| crate::pure::schema::SumRef { model: 2, sum: sum.into() });
            s
        };
        assert_eq!(how(item(1, &[]), summed(None)), ["sum size is new"]);
        assert_eq!(how(summed(None), item(1, &[])), ["sum size is gone"]);
        assert_eq!(how(summed(None), summed(Some("held"))), ["the most size can be"]);
        assert!(matches!(one(item(3, &[("tag", true)])), Finding::Impossible { .. }));
    }

    #[test]
    fn another_format_is_refused_and_nothing_else_is_said() {
        let mut h = inventory(item(1, &[]), 5);
        h.formats.log -= 1;
        let mut json = serde_json::to_value(&h).unwrap();
        // However that version describes its models.
        json["models"] = serde_json::json!([{"unheard": "of"}]);
        let h = Inventory::parse(&json.to_string()).unwrap();
        let found = judged(&h, &item(1, &[]), Reads::default());
        let log = Formats::OURS.log;
        assert_eq!(found, [Finding::Format { what: "the log", held: log - 1, ours: log }]);
        assert_eq!(verdict(&found), Verdict::Refuse);
        // The format before can be read, but not by a cluster that is upgraded node by node.
        assert!(found[0].to_string().contains("stop every node, install this on each"), "{}", found[0]);
        let older = Finding::Format { what: "the log", held: u64::from(OLDEST_FORMAT) - 1, ours: log };
        assert!(older.to_string().ends_with("can't read"), "{older}");
        assert!(Inventory::parse("{}").is_err());
    }

    #[test]
    fn what_a_node_says_reads_back() {
        let h = inventory(item(1, &[("tag", true)]), 5);
        assert_eq!(Inventory::parse(&serde_json::to_string(&h).unwrap()), Ok(h));
    }

    #[test]
    fn a_check_turned_on_is_mentioned() {
        let plain = item(1, &[("owner", false)]).model(2, "Owner", 1, &[]);
        let checked = item(2, &[("owner", false)]).model(2, "Owner", 1, &[]).reference(ITEM, "owner", 2, OnDelete::Restrict);
        let found = judged(&inventory(plain, 3), &checked, older());
        assert_eq!(found, [Finding::Migrate { name: "Item".into(), from: 1, to: 2, rows: 3, checks: vec!["owner".into()] }]);
        assert!(found[0].to_string().contains("each row's owner names a row"), "{}", found[0]);
    }
}
