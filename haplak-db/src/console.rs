//! A read-only way to look at the data, as the `mysql` and `psql` prompts are: it lists the
//! tables, counts and shows rows by key or by an index, follows references, shows sums, and
//! (`log`) shows the transactions in the node's log. It needs no
//! Rust written for the question: a [`Console`] works from [`Models`], so it knows every
//! model's fields, indexes and references, and [`crate::pure::console`] has its commands.
//!
//! An app's binary has it (`shop console --config n0.json`), for a stopped node's file
//! ([`File`]); haplak's admin page shows the same of a running one, from
//! [`crate::Database::snapshot`].
//!
//! A field marked `#[export(skip)]` is hidden unless asked for, and one marked `#[secret]` is
//! never shown; nor is a sum of one, or a sum grouped by an index over one.

use crate::pure::amount::Amount;
use crate::pure::console::{key_bytes, key_range, key_text, may_look_up, one, rows_text, shape_text, shown, table, withheld, Command, List, Shown, HELP};
use crate::pure::envelope::{KeyRange, TableId};
use crate::pure::fields::{IndexInfo, Shape};
use crate::pure::key::{decode_key, Key};
use crate::pure::schema::{ModelDef, Schema, SumDef};
use crate::pure::store::{Row, Snapshot};
use crate::model::{summed_field, ModelCodec, Models, ViewCodec};
use crate::pure::upgrade::{Formats, Held, Inventory};
use crate::store_redb::{RedbSnapshot, DB_FORMAT, FORMAT_KEY, LOG_FORMAT_KEY};
use std::path::Path;

mod log;
mod select;
pub use select::underlined;

/// A stopped node's database file, open to be read.
pub struct File {
    snapshot: RedbSnapshot,
    // Dropped after the snapshot, which reads from it.
    _db: redb::ReadOnlyDatabase,
}

impl File {
    /// Opens the file without changing it. Its node must be stopped, as one process may have
    /// the file open at a time.
    pub fn open(path: &Path) -> Result<File, String> {
        if !path.exists() {
            return Err(format!("{}: no such file", path.display()));
        }
        let failed = |e: String| format!("{}: {e}", path.display());
        let db = redb::ReadOnlyDatabase::open(path).map_err(|e| {
            let hint = match e {
                redb::DatabaseError::DatabaseAlreadyOpen => " (is its node still running? Stop it first, or use the app's data page)",
                _ => "",
            };
            failed(format!("{e}{hint}"))
        })?;
        let snapshot = RedbSnapshot::new(&db).map_err(failed)?;
        match snapshot.meta(FORMAT_KEY).map_err(failed)? {
            DB_FORMAT => Ok(File { snapshot, _db: db }),
            v if v < DB_FORMAT => Err(failed(crate::STARTS_AFRESH.into())),
            v => Err(failed(format!("the database file is format {v}, newer than this code's ({DB_FORMAT})"))),
        }
    }

    pub fn snapshot(&self) -> &RedbSnapshot {
        &self.snapshot
    }
}

/// What a database holds, for other code to judge: its formats, and its models' definitions
/// and numbers of rows.
pub(crate) fn inventory(snapshot: &RedbSnapshot, program: Option<&Schema>) -> Result<Inventory, String> {
    let known = |id: &TableId| program.and_then(|p| p.models.get(id)).map(|m| m.version);
    let models = snapshot.schema().models.into_iter().map(|(id, definition)| (id, Held { rows: snapshot.row_count(id), known: known(&id), definition })).collect();
    snapshot.error().map_or(Ok(Inventory { formats: Formats::OURS, models }), Err)
}

/// As [`crate::Database::inventory`], of a stopped node's file, which any version may have
/// written. (If its formats aren't this code's, they are all that can be read.) Its node must
/// be stopped, as for [`File::open`].
#[doc(alias = "file_holds")]
pub fn file_inventory(path: &Path) -> Result<Inventory, String> {
    let failed = |e: String| format!("{}: {e}", path.display());
    let db = redb::ReadOnlyDatabase::open(path).map_err(|e| failed(e.to_string()))?;
    let snapshot = RedbSnapshot::new(&db).map_err(failed)?;
    let meta = |key: &str| snapshot.meta(key).map_err(failed);
    let (database, log) = (meta(FORMAT_KEY)?, meta(LOG_FORMAT_KEY)?);
    // The others are in the log's directory, which its node checks. Files from before the log's
    // format was recorded are of an older database format too, which is enough to say.
    let formats = Formats { database, log: if log == 0 { Formats::OURS.log } else { log }, ..Formats::OURS };
    if formats != Formats::OURS {
        return Ok(Inventory { formats, models: Default::default() });
    }
    inventory(&snapshot, None).map_err(failed)
}

/// Answers questions about the data in a snapshot.
pub struct Console<'a, S: Snapshot = RedbSnapshot> {
    models: &'a Models,
    snapshot: &'a S,
    recorded: Schema,
    show_hidden: bool,
    /// The path the Rust it writes reads haplak-db by: `haplak_db`, or `haplak::db` in an app.
    krate: &'a str,
    /// The node's data directory, whose log `log` reads (`None`: it can't).
    log_dir: Option<&'a Path>,
}

/// A table, for a list of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableLine {
    pub name: String,
    /// The version recorded in the database.
    pub version: u32,
    pub rows: u64,
    /// Whether this code defines it, so its rows can be shown.
    pub known: bool,
    /// For a view, the model it is of.
    pub view_of: Option<String>,
}

/// One row: its key as it is typed, and its fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownRow {
    /// `None` if the key itself isn't shown.
    pub key: Option<String>,
    pub fields: Vec<Shown>,
    /// References inside its fields (a basket's `lines.product`): the path to each, the model
    /// it names, and its key.
    pub inside: Vec<(String, String, String)>,
}

/// One of a model's sums.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownSum {
    pub name: String,
    /// The index that groups it.
    pub by: Option<String>,
    /// Why its totals aren't shown: it adds up a field that isn't shown, is grouped by an index
    /// that isn't, or is still being built.
    pub withheld: Option<String>,
    /// The whole table's total, for a sum without `by`.
    pub total: Option<Amount>,
    /// For a grouped one, its first groups (their keys as they are typed) with their totals.
    pub groups: Vec<(String, Amount)>,
    /// Whether it has more groups than those.
    pub more: bool,
}

/// Some rows of one model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownRows {
    pub model: String,
    pub rows: Vec<ShownRow>,
    /// Whether the range has more than were asked for.
    pub more: bool,
}

impl<'a, S: Snapshot> Console<'a, S> {
    pub fn new(models: &'a Models, snapshot: &'a S) -> Console<'a, S> {
        Console { models, snapshot, recorded: snapshot.schema(), show_hidden: false, krate: "haplak_db", log_dir: None }
    }

    /// Shows the fields marked `#[export(skip)]` too (but never those marked `#[secret]`).
    pub fn show_hidden(mut self, on: bool) -> Console<'a, S> {
        self.show_hidden = on;
        self
    }

    /// The path by which the Rust that `rust` writes names haplak-db (`haplak_db` unless
    /// changed): `haplak::db` for an app that depends on haplak.
    pub fn crate_path(mut self, path: &'a str) -> Console<'a, S> {
        self.krate = path;
        self
    }

    /// Lets `log` read the log in this data directory: a stopped node's, as its database is.
    pub fn log_dir(mut self, dir: &'a Path) -> Console<'a, S> {
        self.log_dir = Some(dir);
        self
    }

    /// Every table in the database, and every view this code names, by name.
    pub fn tables(&self) -> Vec<TableLine> {
        let line = |(&id, def): (&TableId, &ModelDef)| TableLine { name: def.name.clone(), version: def.version, rows: self.snapshot.row_count(id), known: self.models.codec(id).is_some(), view_of: None };
        let mut all: Vec<TableLine> = self.recorded.models.iter().map(line).collect();
        all.extend(self.views().filter_map(|v| {
            let of = self.recorded.models.get(&v.codec.id)?;
            Some(TableLine { name: v.codec.name.to_string(), version: of.version, rows: self.snapshot.row_count(v.codec.id), known: true, view_of: Some(v.of.to_string()) })
        }));
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    fn views(&self) -> impl Iterator<Item = &'a ViewCodec> + use<'a, S> {
        self.models.view_codecs()
    }

    /// Row `key` of `codec` (a model's, or a view's), as serde writes it.
    fn json(&self, codec: &ModelCodec, key: &Key, row: &Row) -> Result<serde_json::Value, String> {
        let json = self.models.row_json(codec.id, row.model_version, &row.value).map_err(|e| e.to_string())?;
        let Some(view) = self.models.view_codec(codec.name) else { return Ok(json) };
        let mut totals = Vec::new();
        for s in &view.sums {
            if self.recorded.models.get(&s.model).and_then(|m| m.sums.get(s.sum)).is_none_or(|d| d.building) {
                return Err(format!("{}'s sum {} doesn't cover the table yet: its migration hasn't finished", s.model_name, s.sum));
            }
            totals.push(self.snapshot.sum_total(s.model, s.sum, key));
        }
        view.json(json, &totals).map_err(|e| e.to_string())
    }

    /// The model or view called `name` (whatever its case).
    fn model(&self, name: &str) -> Result<&'a ModelCodec, String> {
        let codecs = || self.models.codecs().chain(self.views().map(|v| &v.codec)).filter(|c| self.recorded.models.contains_key(&c.id));
        codecs().find(|c| c.name == name).or_else(|| codecs().find(|c| c.name.eq_ignore_ascii_case(name))).ok_or_else(|| {
            let names: Vec<&str> = codecs().map(|c| c.name).collect();
            format!("no table {name}: there are {}", names.join(", "))
        })
    }

    /// The name of the model called `name` (whatever its case), if there is one.
    pub fn named(&self, name: &str) -> Option<String> {
        self.model(name).ok().map(|c| c.name.to_string())
    }

    /// The indexes of `model` that rows may be looked up by.
    pub fn indexes(&self, model: &str) -> Result<Vec<&'a IndexInfo>, String> {
        let codec = self.model(model)?;
        Ok(codec.indexes.iter().filter(|i| may_look_up(&codec.fields, i, self.show_hidden)).collect())
    }

    /// The primary key's field (its fields, for a key of several: `basket, product`): none if
    /// one isn't shown, as rows then can't be looked up by it.
    pub fn key_field(&self, model: &str) -> Result<Option<String>, String> {
        let primaries = self.model(model)?.fields.primaries();
        if primaries.is_empty() || primaries.iter().any(|f| withheld(f, self.show_hidden).is_some()) {
            return Ok(None);
        }
        Ok(Some(primaries.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ")))
    }

    /// Refuses a look-up by a primary key that isn't shown: looking up every guess would show it.
    fn may_look_up_key(&self, codec: &ModelCodec) -> Result<(), String> {
        match codec.fields.primaries().into_iter().find(|f| withheld(f, self.show_hidden).is_some()) {
            Some(f) => Err(format!("{}'s {} isn't shown, so rows can't be looked up by it", codec.name, f.name)),
            None => Ok(()),
        }
    }

    fn index(&self, codec: &'a ModelCodec, name: &str) -> Result<&'a IndexInfo, String> {
        let Some(index) = codec.indexes.iter().find(|i| i.name == name) else {
            let names: Vec<&str> = codec.indexes.iter().map(|i| i.name.as_str()).collect();
            return Err(if names.is_empty() { format!("{} has no indexes", codec.name) } else { format!("{} has no index {name}: it has {}", codec.name, names.join(", ")) });
        };
        if !may_look_up(&codec.fields, index, self.show_hidden) {
            return Err(format!("{}'s index {name} is over a field that isn't shown, so rows can't be looked up by it", codec.name));
        }
        if self.recorded.index(codec.id, name).is_none_or(|i| i.building) {
            return Err(format!("{}'s index {name} doesn't cover the table yet: its migration hasn't finished", codec.name));
        }
        Ok(index)
    }

    /// The primary key's shape, with those of any references in it filled in.
    fn primary(&self, codec: &ModelCodec) -> Shape {
        codec.fields.key_shape().map_or(Shape::Json, |s| self.resolved(&s, 0))
    }

    /// `shape`, with the key of a nested reference (`lines.product`) taken from the model it
    /// names.
    fn resolved(&self, shape: &Shape, depth: usize) -> Shape {
        match shape {
            Shape::Id { model, key } if **key == Shape::Json && depth < 8 => {
                let primary = self.models.codecs().find(|c| c.name == *model).and_then(|c| c.fields.key_shape());
                Shape::Id { model: model.clone(), key: Box::new(primary.map_or(Shape::Json, |s| self.resolved(&s, depth + 1))) }
            }
            // A key of several fields, each perhaps a reference.
            Shape::Tuple(parts) if depth < 8 => Shape::Tuple(parts.iter().map(|p| self.resolved(p, depth)).collect()),
            other => other.clone(),
        }
    }

    /// A stored key as it is typed: its bytes, if its type is one of the app's own.
    fn typed(&self, shape: &Shape, key: &Key) -> String {
        let text = decode_key(key, shape).ok().map(|v| key_text(shape, &v));
        text.filter(|t| key_bytes(shape, t).as_deref() == Ok(key.as_bytes())).unwrap_or_else(|| format!("0x{}", key.to_hex()))
    }

    fn shown(&self, codec: &ModelCodec, key: &Key, row: &Row) -> Result<ShownRow, String> {
        let json = self.json(codec, key, row)?;
        let fields = shown(&codec.fields, &json, self.show_hidden);
        let def = self.recorded.models.get(&codec.id);
        let mut inside = Vec::new();
        // Those of whole fields are with the fields: these are the paths into them.
        for ik in row.indexes.iter().filter(|ik| ik.index.contains('.')) {
            let target = def.and_then(|d| d.indexes.get(&ik.index)).and_then(|i| i.references).and_then(|r| self.models.codec(r.model));
            let root = ik.index.split('.').next().unwrap_or_default();
            let withheld = codec.fields.fields.iter().any(|f| f.name == root && (f.secret || (f.export_skip && !self.show_hidden)));
            if let Some(target) = target.filter(|_| !withheld) {
                inside.push((ik.index.clone(), target.name.to_string(), self.typed(&self.primary(target), &ik.key)));
            }
        }
        let key = self.may_look_up_key(codec).is_ok().then(|| self.typed(&self.primary(codec), key));
        Ok(ShownRow { key, fields, inside })
    }

    /// How many rows `model` has, or how many have a key in an index.
    pub fn count(&self, model: &str, by: Option<(&str, &str)>) -> Result<u64, String> {
        let codec = self.model(model)?;
        let Some((index, key)) = by else { return Ok(self.snapshot.row_count(codec.id)) };
        let info = self.index(codec, index)?;
        // Not only of a whole key: of every one that starts so, or lies in a range.
        Ok(self.snapshot.index_scan(codec.id, index, &key_range(&self.resolved(&info.key, 0), key)?).len() as u64)
    }

    /// The row with primary key `key`, if there is one.
    pub fn get(&self, model: &str, key: &str) -> Result<Option<ShownRow>, String> {
        let codec = self.model(model)?;
        self.may_look_up_key(codec)?;
        let key = Key(key_bytes(&self.primary(codec), key)?);
        self.snapshot.get(codec.id, &key).map(|row| self.shown(codec, &key, &row)).transpose()
    }

    /// The rows `list` asks for.
    pub fn list(&self, list: &List) -> Result<ShownRows, String> {
        let codec = self.model(&list.model)?;
        // One more than asked for says whether there are more.
        let limit = list.limit.unwrap_or(usize::MAX);
        let ask = limit.saturating_add(1);
        let mut found: Vec<(Key, Row)> = match &list.index {
            None => {
                let range = key_range(&self.primary(codec), &list.range)?;
                if range != KeyRange::all() {
                    self.may_look_up_key(codec)?;
                }
                if list.last { self.snapshot.scan_last(codec.id, &range, ask) } else { self.snapshot.scan_first(codec.id, &range, ask) }
            }
            Some(name) => {
                let info = self.index(codec, name)?;
                let range = key_range(&self.resolved(&info.key, 0), &list.range)?.into();
                let entries = if list.last { self.snapshot.index_scan_last(codec.id, name, &range, ask) } else { self.snapshot.index_scan_first(codec.id, name, &range, ask) };
                entries.into_iter().filter_map(|(_, pk)| self.snapshot.get(codec.id, &pk).map(|r| (pk, r))).collect()
            }
        };
        let more = found.len() > limit;
        found.truncate(limit);
        let rows = found.iter().map(|(k, r)| self.shown(codec, k, r)).collect::<Result<_, _>>()?;
        Ok(ShownRows { model: codec.name.to_string(), rows, more })
    }

    /// The row that field `field` of row `key` of `model` names: its model, its key, and it
    /// (`None`: an `Id` whose row has gone).
    pub fn follow(&self, model: &str, key: &str, field: &str) -> Result<(String, String, Option<ShownRow>), String> {
        let row = self.get(model, key)?.ok_or_else(|| format!("no {model} {key}"))?;
        let whole = row.fields.iter().find(|f| f.name == field);
        let inside = || row.inside.iter().find(|(path, _, _)| path == field).map(|(_, m, k)| (m.clone(), k.clone()));
        let Some((to, to_key)) = whole.and_then(|f| f.names.clone()).or_else(inside) else {
            return Err(match whole {
                Some(f) => format!("{model} {key}'s {field} names no row: it is {}", f.value),
                None => format!("{model} has no field {field}"),
            });
        };
        let found = self.get(&to, &to_key)?;
        Ok((to, to_key, found))
    }

    /// The rows of `other` with a checked reference to row `key` of `model`: up to `limit`
    /// for each field that may name it.
    pub fn belonging_to(&self, model: &str, key: &str, other: &str, limit: usize) -> Result<Vec<(String, ShownRows)>, String> {
        let (codec, by) = (self.model(model)?, self.model(other)?);
        self.may_look_up_key(codec)?;
        let key = Key(key_bytes(&self.primary(codec), key)?);
        let refs: Vec<&str> = self.recorded.references_to(codec.id, false).into_iter().filter(|(m, _, _)| *m == by.id).map(|(_, i, _)| i).collect();
        if refs.is_empty() {
            return Err(format!("{} has no checked reference (a Ref) to {}", by.name, codec.name));
        }
        let rows = |index: &str| -> Result<ShownRows, String> {
            let mut pks: Vec<Key> = self.snapshot.index_scan_first(by.id, index, &KeyRange::only(&key).into(), limit.saturating_add(1)).into_iter().map(|(_, pk)| pk).collect();
            let more = pks.len() > limit;
            pks.truncate(limit);
            let rows = pks.iter().filter_map(|pk| self.snapshot.get(by.id, pk).map(|r| self.shown(by, pk, &r))).collect::<Result<_, _>>()?;
            Ok(ShownRows { model: by.name.to_string(), rows, more })
        };
        refs.into_iter().map(|i| Ok((i.to_string(), rows(i)?))).collect()
    }

    /// The recorded sum `name` of `codec`, and the index that groups it, if it may be read.
    fn sum_def(&self, codec: &'a ModelCodec, name: &str) -> Result<(&SumDef, Option<&'a IndexInfo>), String> {
        let sums = &self.recorded.models[&codec.id].sums;
        let Some(def) = sums.get(name) else {
            let names: Vec<&str> = sums.keys().map(String::as_str).collect();
            return Err(if names.is_empty() { format!("{} has no sums", codec.name) } else { format!("{} has no sum {name}: it has {}", codec.name, names.join(", ")) });
        };
        let field = summed_field(name, def).and_then(|f| codec.fields.fields.iter().find(|d| d.name == f));
        if field.is_some_and(|f| withheld(f, self.show_hidden).is_some()) {
            return Err(format!("{}'s sum {name} adds up a field that isn't shown", codec.name));
        }
        let by = match &def.by {
            Some(by) => Some(self.index(codec, by).map_err(|e| format!("{}'s sum {name} is grouped by its index {by}, which can't be used: {e}", codec.name))?),
            None => None,
        };
        if def.building {
            return Err(format!("{}'s sum {name} doesn't cover the table yet: its migration hasn't finished", codec.name));
        }
        Ok((def, by))
    }

    /// The total of sum `sum` of `model`: over the whole table, or, for a grouped sum, for the
    /// group `key` (or over the groups in a range).
    pub fn sum(&self, model: &str, sum: &str, key: Option<&str>) -> Result<Amount, String> {
        let codec = self.model(model)?;
        match (self.sum_def(codec, sum)?, key) {
            ((_, None), None) => Ok(self.snapshot.sum_total(codec.id, sum, &Key::default())),
            ((_, Some(by)), Some(key)) => {
                let range = key_range(&self.resolved(&by.key, 0), key)?;
                Ok(self.snapshot.sum_groups(codec.id, sum, &range, usize::MAX).iter().map(|(_, t)| t).sum())
            }
            ((_, None), Some(_)) => Err(format!("{}'s sum {sum} isn't grouped: sum {} {sum}", codec.name, codec.name)),
            ((_, Some(by)), None) => Err(format!("{}'s sum {sum} is grouped by {}: sum_by {} {sum} KEY, or sum_each {} {sum}", codec.name, by.name, codec.name, codec.name)),
        }
    }

    /// The first `limit` groups of grouped sum `sum` of `model` in `range`, their keys as they
    /// are typed, with their totals, and whether there are more.
    #[doc(alias = "sums_by")]
    pub fn sum_each(&self, model: &str, sum: &str, range: &str, limit: usize) -> Result<(Vec<(String, Amount)>, bool), String> {
        let codec = self.model(model)?;
        let (_, by) = self.sum_def(codec, sum)?;
        let by = by.ok_or_else(|| format!("{}'s sum {sum} isn't grouped: sum {} {sum}", codec.name, codec.name))?;
        let shape = self.resolved(&by.key, 0);
        let mut groups = self.snapshot.sum_groups(codec.id, sum, &key_range(&shape, range)?, limit.saturating_add(1));
        let more = groups.len() > limit;
        groups.truncate(limit);
        Ok((groups.into_iter().map(|(k, t)| (self.typed(&shape, &k), t)).collect(), more))
    }

    /// Every sum of `model`, with its total, or its first `limit` groups.
    pub fn sums(&self, model: &str, limit: usize) -> Result<Vec<ShownSum>, String> {
        let codec = self.model(model)?;
        let mut out = Vec::new();
        for (name, def) in &self.recorded.models[&codec.id].sums {
            let mut shown = ShownSum { name: name.clone(), by: def.by.clone(), withheld: None, total: None, groups: Vec::new(), more: false };
            match self.sum_def(codec, name) {
                Err(why) => shown.withheld = Some(why),
                Ok((_, None)) => shown.total = Some(self.sum(model, name, None)?),
                Ok((_, Some(_))) => (shown.groups, shown.more) = self.sum_each(model, name, "..", limit)?,
            }
            out.push(shown);
        }
        Ok(out)
    }

    /// The checked references to `model`: each one's model, and the index it is looked up by.
    pub fn referring(&self, model: &str) -> Result<Vec<(String, String)>, String> {
        let id = self.model(model)?.id;
        let to = self.recorded.references_to(id, false);
        Ok(to.into_iter().filter_map(|(m, index, _)| Some((self.models.codec(m)?.name.to_string(), index.to_string()))).collect())
    }

    fn describe(&self, model: &str) -> Result<String, String> {
        let codec = self.model(model)?;
        let recorded = &self.recorded.models[&codec.id];
        let view = self.models.view_codec(codec.name);
        let fields: Vec<Vec<String>> = codec
            .fields
            .fields
            .iter()
            .map(|f| {
                let mut notes = Vec::new();
                for (on, note) in [(f.primary && !f.serial, "primary key"), (f.serial, "primary key, serial"), (f.secret, "secret"), (f.export_skip, "left out of exports"), (f.flatten, "flattened")] {
                    if on {
                        notes.push(note);
                    }
                }
                if let Some((_, what)) = view.and_then(|v| v.own.iter().find(|(name, _)| *name == f.name)) {
                    notes.push(what);
                }
                vec![f.name.clone(), shape_text(&f.shape), notes.join(", ")]
            })
            .collect();
        let rows = rows_text(self.snapshot.row_count(codec.id));
        let mut out = match view {
            Some(v) => format!("{} (a view of {}), {rows}\n\n", codec.name, v.of),
            None => format!("{} (table {}, version {}), {rows}\n\n", codec.name, codec.id, recorded.version),
        };
        if recorded.version != codec.version {
            out += &format!("This code has version {}.\n\n", codec.version);
        }
        out += &table(&["field".into(), "type".into(), String::new()], &fields);
        if !codec.indexes.is_empty() {
            let line = |i: &IndexInfo| {
                let over = match (&i.by, i.fields.join(", ")) {
                    (Some(by), over) => format!("{by}({})", if over.is_empty() { "row" } else { &over }),
                    (None, over) if over.is_empty() => i.name.clone(),
                    (None, over) => over,
                };
                let def = recorded.indexes.get(&i.name);
                let mut notes = Vec::new();
                if i.unique {
                    notes.push("unique".to_string());
                }
                if let Some(r) = def.and_then(|d| d.references) {
                    let to = self.recorded.models.get(&r.model).map_or_else(|| r.model.to_string(), |m| m.name.clone());
                    let on_delete = match r.on_delete {
                        crate::OnDelete::Restrict => "restrict",
                        crate::OnDelete::SetNull => "set_null",
                        crate::OnDelete::Cascade => "cascade",
                    };
                    notes.push(format!("names a {to}, on_delete {on_delete}"));
                }
                if def.is_none_or(|d| d.building) {
                    notes.push("still being built".into());
                }
                vec![i.name.clone(), over, notes.join(", ")]
            };
            out += "\n\n";
            out += &table(&["index".into(), "over".into(), String::new()], &codec.indexes.iter().map(line).collect::<Vec<_>>());
        }
        if !recorded.sums.is_empty() && view.is_none() {
            let line = |(name, def): (&String, &SumDef)| {
                let adds = match summed_field(name, def) {
                    Some(field) => field.to_string(),
                    None => "a function of the row".to_string(),
                };
                let notes = if def.building { "still being built" } else { "" };
                vec![name.clone(), adds, def.by.clone().unwrap_or_else(|| "the whole table".into()), notes.to_string()]
            };
            out += "\n\n";
            out += &table(&["sum".into(), "adds up".into(), "by".into(), String::new()], &recorded.sums.iter().map(line).collect::<Vec<_>>());
        }
        Ok(out)
    }

    /// Rows as a table, and how many there are.
    fn listed(&self, rows: &ShownRows) -> String {
        let n = rows_text(rows.rows.len() as u64);
        let Some(first) = rows.rows.first() else { return "no rows".into() };
        // Rows with flattened fields may each have others: a column for every name.
        let mut heads: Vec<String> = first.fields.iter().map(|f| f.name.clone()).collect();
        for f in rows.rows.iter().flat_map(|r| &r.fields) {
            if !heads.contains(&f.name) {
                heads.push(f.name.clone());
            }
        }
        let line = |r: &ShownRow| heads.iter().map(|h| r.fields.iter().find(|f| f.name == *h).map_or(String::new(), |f| f.value.to_string())).collect();
        let body = table(&heads, &rows.rows.iter().map(line).collect::<Vec<Vec<String>>>());
        format!("{body}\n\n{n}{}", if rows.more { ", and more" } else { "" })
    }

    fn row(&self, model: &str, key: &str, row: Option<ShownRow>) -> String {
        let Some(row) = row else { return format!("no {model} {key}") };
        let mut out = one(&row.fields);
        for (path, to, key) in &row.inside {
            out += &format!("\n{path}  -> {to} {key}");
        }
        out
    }

    /// Answers a command (but for `Quit`, which is the caller's) as text.
    pub fn answer(&self, command: &Command) -> Result<String, String> {
        Ok(match command {
            Command::Help => HELP.to_string(),
            Command::Quit => String::new(),
            Command::Tables => {
                let line = |t: &TableLine| match &t.view_of {
                    Some(of) => vec![t.name.clone(), String::new(), t.rows.to_string(), format!("a view of {of}")],
                    None => vec![t.name.clone(), t.version.to_string(), t.rows.to_string(), if t.known { String::new() } else { "not in this code".into() }],
                };
                table(&["table".into(), "version".into(), "rows".into(), String::new()], &self.tables().iter().map(line).collect::<Vec<_>>())
            }
            Command::Describe { model } => self.describe(model)?,
            Command::Count { model, by } => rows_text(self.count(model, by.as_ref().map(|(i, k)| (i.as_str(), k.as_str())))?),
            Command::Get { model, key } => self.row(model, key, self.get(model, key)?),
            Command::List(list) => self.listed(&self.list(list)?),
            Command::Follow { model, key, field } => {
                let (to, to_key, row) = self.follow(model, key, field)?;
                format!("{to} {to_key}\n\n{}", self.row(&to, &to_key, row))
            }
            Command::BelongingTo { model, key, other } => {
                let all = self.belonging_to(model, key, other, usize::MAX)?;
                all.iter().map(|(index, rows)| format!("through {index}:\n\n{}", self.listed(rows))).collect::<Vec<_>>().join("\n\n")
            }
            Command::Sum { model, sum, key } => self.sum(model, sum, key.as_deref())?.to_string(),
            Command::SumEach { model, sum, range } => {
                let (groups, _) = self.sum_each(model, sum, range, usize::MAX)?;
                if groups.is_empty() {
                    return Ok("no groups".into());
                }
                let codec = self.model(model)?;
                let by = self.recorded.models[&codec.id].sums[sum.as_str()].by.clone().unwrap_or_default();
                let rows: Vec<Vec<String>> = groups.iter().map(|(k, t)| vec![k.clone(), t.to_string()]).collect();
                let n = groups.len();
                format!("{}\n\n{n} group{}", table(&[by, "total".into()], &rows), if n == 1 { "" } else { "s" })
            }
            Command::Select { query } => self.select(query)?,
            Command::Explain { query } => self.explain(query)?,
            Command::Rust { query } => self.rust(query)?,
            Command::Log(ask) => self.log(ask)?,
        })
    }
}
