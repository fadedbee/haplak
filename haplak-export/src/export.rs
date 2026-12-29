//! Snapshots and change exports, in every format: which models, their tables, and the text
//! each format writes. Change files and the live stream share [`ChangeRun`], which renders one
//! slot at a time.

#[cfg(any(feature = "mariadb", feature = "postgres"))]
use crate::pure::columns::Cell;
use crate::pure::columns::{self, Blobs, From as Col, Table};
use crate::pure::jsonl;
use crate::pure::stop::{self, Effect, Held, Stop};
use crate::pure::timefmt::{self, Instant};
use crate::source::{Items, LogFrom, SlotEvent, Source};
use crate::{Error, ExportOptions, Format};
use base64::Engine;
use haplak_db::pure::schema::ModelDef;
use haplak_db::{Encoding, Envelope, Key, ModelCodec, TableId, Models, Schema, Value, Write as DbWrite};
#[cfg(any(feature = "mariadb", feature = "postgres"))]
use haplak_db::Model as _;
use serde_json::Value as J;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io;

#[cfg(any(feature = "mariadb", feature = "postgres"))]
use crate::pure::sql::{self, Dialect};

/// One exported model.
#[derive(Clone)]
pub(crate) struct Selected {
    pub table: Table,
    pub codec: ModelCodec,
}

/// The models an export covers, as tables: those named (all the code knows, if none are),
/// each recorded in the database in the code's version, with the same fields.
pub(crate) fn select(models: &Models, recorded: &Schema, opts: &ExportOptions) -> Result<Vec<Selected>, Error> {
    for name in &opts.models {
        if !models.codecs().any(|c| c.name == name || columns::snake_case(c.name) == *name) {
            let known: Vec<&str> = models.codecs().map(|c| c.name).collect();
            return Err(Error::Refused(format!("no model {name:?} (this code knows {})", known.join(", "))));
        }
    }
    let mut out = Vec::new();
    for codec in models.codecs() {
        // SQL keeps serial keys' counters in identity columns, not a table of them.
        #[cfg(any(feature = "mariadb", feature = "postgres"))]
        if codec.id == haplak_db::Sequence::TABLE_ID && dialect(opts.format).is_some() {
            continue;
        }
        let named = opts.models.is_empty() || opts.models.iter().any(|n| n == codec.name || *n == columns::snake_case(codec.name));
        if !named {
            continue;
        }
        if !has_exported_key(codec, opts) {
            if opts.models.is_empty() {
                continue; // see `left_out`
            }
            return Err(Error::Refused(format!("{}'s primary key is marked #[secret] or #[export(skip)], so only a backup (--backup) can hold its rows", codec.name)));
        }
        let Some(def) = recorded.models.get(&codec.id) else {
            if opts.models.is_empty() {
                continue; // not in this database yet
            }
            return Err(Error::Refused(format!("{} isn't in this database yet", codec.name)));
        };
        let fp = codec.fields.fingerprint();
        if def.version != codec.version || (def.fields_hash.is_some() && def.fields_hash != fp) {
            return Err(Error::Refused(format!(
                "{}: the database has version {} and this code version {}: export with code that has the database's version",
                codec.name, def.version, codec.version
            )));
        }
        if def.fields_hash.is_none() {
            return Err(Error::Refused(format!("{}: its definition was recorded before fingerprints existed: open the database once with this code, then export", codec.name)));
        }
        let key_fields = |model: &str| models.codecs().find(|c| c.name == model).map(|c| c.fields.primaries().iter().map(|f| f.name.clone()).collect());
        let table = columns::table(codec.id, &codec.fields, &codec.indexes, def, opts.backup, &key_fields).map_err(Error::Refused)?;
        out.push(Selected { table, codec: codec.clone() });
    }
    // A reference to a serial table holds a key PostgreSQL keeps as BIGINT (an identity
    // column), not NUMERIC as other u64s: so the reference's column is BIGINT too, and its
    // foreign key joins columns of one type.
    let serial: BTreeSet<String> = out.iter().filter(|s| s.table.serial).map(|s| s.codec.name.to_string()).collect();
    for s in &mut out {
        for c in &mut s.table.columns {
            if let Col::Field(shape) | Col::Part { shape, .. } = &c.from
                && c.postgres_type.is_none()
                && refers_to_serial(shape, &serial)
            {
                c.postgres_type = Some("BIGINT".into());
            }
        }
    }
    Ok(out)
}

/// Whether this export may hold the model's key: without it, its rows couldn't be told apart.
fn has_exported_key(codec: &ModelCodec, opts: &ExportOptions) -> bool {
    opts.backup || codec.fields.primaries().iter().all(|f| f.exported())
}

/// The recorded models that an export of every model leaves out, as their keys are withheld.
fn left_out(models: &Models, recorded: &Schema, opts: &ExportOptions) -> Vec<String> {
    let withheld = |c: &&ModelCodec| opts.models.is_empty() && recorded.models.contains_key(&c.id) && !has_exported_key(c, opts);
    models.codecs().filter(withheld).map(|c| c.name.to_string()).collect()
}

/// Whether a field's shape is a reference (or an optional one) to a serial model's key, or
/// to one of a model whose key is itself such a reference (a user's settings, keyed by the
/// user).
fn refers_to_serial(shape: &haplak_db::Shape, serial: &BTreeSet<String>) -> bool {
    match shape {
        haplak_db::Shape::Id { model, key } => (serial.contains(model) && **key == haplak_db::Shape::U64) || refers_to_serial(key, serial),
        haplak_db::Shape::Option(inner) => refers_to_serial(inner, serial),
        _ => false,
    }
}

/// Writes, hashing everything written (the JSON trailer's SHA-256).
pub(crate) struct Out<'w> {
    w: &'w mut dyn io::Write,
    hash: Sha256,
}

impl<'w> Out<'w> {
    pub fn new(w: &'w mut dyn io::Write) -> Self {
        Out { w, hash: Sha256::new() }
    }

    pub fn put(&mut self, s: &str) -> Result<(), Error> {
        self.hash.update(s.as_bytes());
        self.w.write_all(s.as_bytes())?;
        Ok(())
    }

    pub fn sha256(&self) -> String {
        self.hash.clone().finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// What an export wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// The next slot: the export reflects every slot below it (pass it as the next `since`).
    pub next: u64,
    /// Rows (a snapshot) or changes (a change export).
    pub rows: u64,
    pub models: Vec<String>,
    /// Models left out, as their primary keys are marked `#[secret]` or `#[export(skip)]`: only
    /// a backup holds them.
    pub left_out: Vec<String>,
}

pub(crate) fn rfc3339(ms: u64) -> String {
    timefmt::format_rfc3339(Instant { secs: (ms / 1000) as i64, nanos: (ms % 1000) as u32 * 1_000_000 })
}

#[allow(clippy::too_many_arguments)]
fn header(kind: jsonl::Kind, cluster: &str, since: Option<u64>, next: u64, time_ms: u64, opts: &ExportOptions, sel: &[Selected], from: &BTreeMap<TableId, Held>) -> jsonl::Header {
    let models = sel
        .iter()
        .map(|s| {
            let h = jsonl::ModelHeader {
                id: s.codec.id,
                table: s.table.name.clone(),
                version: s.table.version,
                encoding: s.codec.encoding,
                fields_hash: s.table.fingerprint.clone(),
                fields: s.codec.fields.clone(),
                indexes: s.table.indexes.iter().map(|i| (i.name.clone(), i.unique)).collect(),
                references: s
                    .table
                    .indexes
                    .iter()
                    .filter_map(|i| {
                        let r = i.references?;
                        let target = sel.iter().find(|t| t.codec.id == r.model)?;
                        Some((i.name.clone(), jsonl::ReferenceHeader { model: target.codec.name.to_string(), on_delete: r.on_delete }))
                    })
                    .collect(),
            };
            (s.codec.name.to_string(), h)
        })
        .collect();
    let from_versions = sel.iter().filter_map(|s| from.get(&s.codec.id).filter(|h| h.version != s.table.version).map(|h| (s.codec.name.to_string(), h.version))).collect();
    jsonl::Header {
        haplak_export: jsonl::FORMAT,
        kind,
        cluster: cluster.into(),
        since,
        slot: next,
        time: rfc3339(time_ms),
        backup: opts.backup,
        from_versions,
        models,
    }
}

/// A row's value as a JSON export writes it: without the fields marked `#[export(skip)]`
/// or `#[secret]`, but for a backup, whose blobs are copied beside it.
fn for_json(s: &Selected, mut value: J, items: &mut Items, backup: bool) -> Result<J, String> {
    if !backup && let J::Object(o) = &mut value {
        for f in s.codec.fields.fields.iter().filter(|f| !f.exported()) {
            o.remove(&f.name);
        }
    }
    for c in s.table.columns.iter().filter(|c| c.from == Col::Blob) {
        if let Some(hex) = value.get(&c.field).and_then(columns::commitment) {
            items.copy(&hex)?;
        }
    }
    Ok(value)
}

#[cfg(any(feature = "mariadb", feature = "postgres"))]
fn dialect(f: Format) -> Option<Dialect> {
    match f {
        #[cfg(feature = "mariadb")]
        Format::Mariadb => Some(Dialect::MariaDb),
        #[cfg(feature = "postgres")]
        Format::Postgres => Some(Dialect::Postgres),
        #[allow(unreachable_patterns)]
        _ => None,
    }
}

#[cfg(any(feature = "mariadb", feature = "postgres"))]
fn bookkeeping_facts(cluster: &str, next: u64, time_ms: u64, d: Dialect, tables: &[&Table]) -> Vec<(String, String)> {
    let mut facts = vec![
        ("cluster".to_string(), cluster.to_string()),
        ("next_slot".to_string(), next.to_string()),
        ("time".to_string(), rfc3339(time_ms)),
        ("format".to_string(), format!("haplak-export {} {}", jsonl::FORMAT, d.name())),
    ];
    facts.extend(tables.iter().map(|t| (sql::model_key(t), sql::model_value(t))));
    facts
}

/// A consistent snapshot of the chosen models.
/// Each serial table's next id: haplak-db's counter, or past its largest key, whichever is
/// larger (a table that became serial may have no counter yet).
#[cfg(any(feature = "mariadb", feature = "postgres"))]
fn counters<'t>(snap: &haplak_db::RedbSnapshot, models: &Models, tables: &[&'t Table]) -> Result<Vec<(&'t Table, u64)>, Error> {
    use haplak_db::pure::store::Snapshot;
    use haplak_db::ToKey;
    let mut out = Vec::new();
    for t in tables.iter().filter(|t| t.serial) {
        let held = match Snapshot::get(snap, haplak_db::Sequence::TABLE_ID, &t.model.to_key()) {
            Some(row) => models.row_json(haplak_db::Sequence::TABLE_ID, row.model_version, &row.value)?["next"].as_u64().unwrap_or(1),
            None => 1,
        };
        let largest = match Snapshot::scan_last(snap, t.model, &haplak_db::KeyRange::all(), 1).into_iter().next() {
            Some((_, row)) => models.row_json(t.model, row.model_version, &row.value)?[&t.primary[0]].as_u64().map_or(1, |k| k.saturating_add(1)),
            None => 1,
        };
        out.push((*t, held.max(largest)));
    }
    Ok(out)
}

pub fn snapshot(source: &mut Source, models: &Models, opts: &ExportOptions, w: &mut dyn io::Write) -> Result<Summary, Error> {
    let sel = select(models, &source.schema(), opts)?;
    let left_out = left_out(models, &source.schema(), opts);
    let next = source.next_slot();
    let time = source.snap.last_time().map_err(Error::Storage)?;
    let mut out = Out::new(w);
    let mut rows = 0u64;
    let Source { snap, items, cluster } = source;
    #[cfg(any(feature = "mariadb", feature = "postgres"))]
    if let Some(d) = dialect(opts.format) {
        out.put(&format!(
            "-- haplak-db export ({}): a snapshot of cluster {cluster:?}, every slot below {next} (to {}).\n-- Load it into an empty database{}.\n",
            d.name(),
            rfc3339(time),
            match d {
                #[cfg(feature = "mariadb")]
                Dialect::MariaDb => " with the mariadb client: mariadb DB < FILE",
                #[cfg(feature = "postgres")]
                Dialect::Postgres => " with psql: psql -d DB -f FILE",
            }
        ))?;
        out.put(d.preamble())?;
        #[cfg(feature = "postgres")]
        if d == Dialect::Postgres {
            out.put("BEGIN;\n")?;
        }
        out.put(&sql::bookkeeping_table(d))?;
        for s in &sel {
            let t = &s.table;
            out.put(&sql::create_table(d, t))?;
            #[allow(unused_mut, unused_variables)]
            let mut batch: Vec<String> = Vec::new();
            #[cfg(feature = "mariadb")]
            if d == Dialect::MariaDb {
                out.put(d.begin())?;
            }
            #[cfg(feature = "postgres")]
            if d == Dialect::Postgres {
                out.put(&sql::postgres::copy_begin(t))?;
            }
            let mut fail: Option<Error> = None;
            snap.for_each_row(t.model, |_, row| {
                let r = (|| -> Result<(), Error> {
                    let value = models.row_json(t.model, row.model_version, &row.value)?;
                    let cells = columns::row(t, &value, items).map_err(Error::Refused)?;
                    rows += 1;
                    match d {
                        #[cfg(feature = "mariadb")]
                        Dialect::MariaDb => {
                            batch.push(sql::values(d, t, &cells).map_err(Error::Refused)?);
                            if batch.len() >= sql::INSERT_BATCH {
                                out.put(&sql::insert(d, t, &batch))?;
                                batch.clear();
                            }
                        }
                        #[cfg(feature = "postgres")]
                        Dialect::Postgres => out.put(&sql::postgres::copy_row(t, &cells).map_err(Error::Refused)?)?,
                    }
                    Ok(())
                })();
                r.map_err(|e| {
                    let s = e.to_string();
                    fail = Some(e);
                    s
                })
            })
            .map_err(|e| fail.take().unwrap_or(Error::Storage(e)))?;
            match d {
                #[cfg(feature = "mariadb")]
                Dialect::MariaDb => {
                    if !batch.is_empty() {
                        out.put(&sql::insert(d, t, &batch))?;
                    }
                    out.put("COMMIT;\n")?;
                }
                #[cfg(feature = "postgres")]
                Dialect::Postgres => out.put(sql::postgres::COPY_END)?,
            }
            out.put(&sql::create_indexes(d, t))?;
        }
        let tables: Vec<&Table> = sel.iter().map(|s| &s.table).collect();
        out.put(&sql::foreign_keys(d, &tables).map_err(Error::Refused)?)?;
        for (t, next) in counters(snap, models, &tables)? {
            out.put(&sql::set_counter(d, t, next))?;
        }
        out.put(&sql::bookkeeping_set(d, &bookkeeping_facts(cluster, next, time, d, &tables)))?;
        #[cfg(feature = "postgres")]
        if d == Dialect::Postgres {
            out.put("COMMIT;\n")?;
        }
        return Ok(Summary { next, rows, models: sel.iter().map(|s| s.codec.name.to_string()).collect(), left_out });
    }
    // JSON Lines.
    out.put(&jsonl::line(&header(jsonl::Kind::Snapshot, cluster, None, next, time, opts, &sel, &BTreeMap::new())))?;
    for s in &sel {
        let t = &s.table;
        let mut fail: Option<Error> = None;
        snap.for_each_row(t.model, |_, row| {
            let r = (|| -> Result<(), Error> {
                let value = models.row_json(t.model, row.model_version, &row.value)?;
                let b64 = (s.codec.encoding == Encoding::Postcard && row.model_version == s.codec.version)
                    .then(|| base64::engine::general_purpose::STANDARD.encode(row.value.bytes()));
                let key = t.key_of(&value);
                let value = for_json(s, value, items, opts.backup).map_err(Error::Refused)?;
                out.put(&jsonl::line(&jsonl::Row { model: s.codec.name.to_string(), version: s.codec.version, key, value, b64 }))?;
                rows += 1;
                Ok(())
            })();
            r.map_err(|e| {
                let s = e.to_string();
                fail = Some(e);
                s
            })
        })
        .map_err(|e| fail.take().unwrap_or(Error::Storage(e)))?;
    }
    let sha256 = out.sha256();
    out.put(&jsonl::line(&jsonl::Trailer { end: true, rows, next, sha256 }))?;
    Ok(Summary { next, rows, models: sel.iter().map(|s| s.codec.name.to_string()).collect(), left_out })
}

/// Renders the slots of a change export (a file, or the live stream) one at a time.
pub(crate) struct ChangeRun<'m> {
    pub models: &'m Models,
    pub sel: Vec<Selected>,
    left_out: Vec<String>,
    exported: BTreeSet<TableId>,
    pub held: BTreeMap<TableId, Held>,
    #[cfg_attr(not(any(feature = "mariadb", feature = "postgres")), allow(dead_code))]
    pub format: Format,
    backup: bool,
    /// Whether each slot is its own transaction (the stream), or the whole file is one.
    per_slot: bool,
    pub changes: u64,
}

/// Committed schema transactions, each with its slot, in order.
pub(crate) type Defines = Vec<(u64, BTreeMap<TableId, ModelDef>)>;

/// Committed schema transactions in a range, in order.
pub(crate) fn defines_in(log: &LogFrom, since: u64, end: Option<u64>) -> Result<Defines, Error> {
    let mut out = Vec::new();
    log.each(since, end, &mut |ev: SlotEvent| {
        for (text, ok) in &ev.cmds {
            if *ok && text.contains("\"define\"")
                && let Ok(e) = Envelope::decode(text)
                && !e.define.is_empty()
            {
                out.push((ev.slot, e.define));
            }
        }
        Ok(true)
    })?;
    Ok(out)
}

impl<'m> ChangeRun<'m> {
    /// Works out what the copy held at `since`, and refuses if the range (to `end`) crosses
    /// a change of shape.
    pub fn new(models: &'m Models, source: &Source, log: &LogFrom, since: u64, end: Option<u64>, opts: &ExportOptions, per_slot: bool) -> Result<ChangeRun<'m>, Error> {
        let now = source.schema();
        let sel = select(models, &now, opts)?;
        let exported: BTreeSet<TableId> = sel.iter().map(|s| s.codec.id).collect();
        let history = source.snap.schema_history().map_err(Error::Storage)?;
        let defines = defines_in(log, since, end)?;
        let held = stop::held_at_start(&now.models, &history, &exported, &defines);
        let mut check = held.clone();
        for (slot, d) in &defines {
            for effect in stop::on_define(&mut check, &exported, d, *slot) {
                if let Effect::Stop(s) = effect {
                    return Err(Error::SchemaChanged(s));
                }
            }
        }
        for s in &sel {
            if !held.contains_key(&s.codec.id) {
                return Err(Error::SchemaChanged(Stop { model: s.codec.name.to_string(), slot: since, from: None, to: s.codec.version }));
            }
        }
        let left_out = left_out(models, &now, opts);
        Ok(ChangeRun { models, sel, left_out, exported, held, format: opts.format, backup: opts.backup, per_slot, changes: 0 })
    }

    fn table(&self, model: TableId) -> Option<&Selected> {
        self.sel.iter().find(|s| s.codec.id == model)
    }

    /// One slot's changes, rendered; `Err(SchemaChanged)` at a change of shape (the live
    /// stream's end).
    pub fn slot(&mut self, ev: &SlotEvent, items: &mut Items) -> Result<String, Error> {
        let mut text = String::new();
        let time = rfc3339(ev.time);
        for (cmd, ok) in &ev.cmds {
            if !ok {
                continue;
            }
            // With agreed times filled in, as the applier did.
            let Some(env) = Envelope::decode(cmd).ok().and_then(|e| e.stamped(ev.time).ok()) else { continue };
            if !env.define.is_empty() {
                for effect in stop::on_define(&mut self.held, &self.exported, &env.define, ev.slot) {
                    match effect {
                        Effect::Stop(s) => return Err(Error::SchemaChanged(s)),
                        Effect::Index { model, version, create, drop } => {
                            text.push_str(&self.index(model, version, &create, &drop, ev.slot, &time));
                            self.changes += 1;
                        }
                    }
                }
            }
            if !env.writes.is_empty() {
                text.push_str(&self.writes(&env.writes, ev.slot, &time, items)?);
            }
        }
        if self.per_slot && !text.is_empty() {
            text = self.wrap_slot(text, ev);
        }
        Ok(text)
    }

    /// The live stream's slots each commit, and say where the copy now is.
    fn wrap_slot(&self, text: String, ev: &SlotEvent) -> String {
        #[cfg(any(feature = "mariadb", feature = "postgres"))]
        if let Some(d) = dialect(self.format) {
            let facts = vec![("next_slot".to_string(), (ev.slot + 1).to_string()), ("time".to_string(), rfc3339(ev.time))];
            return format!("{}{text}{}COMMIT;\n", d.begin(), sql::bookkeeping_set(d, &facts));
        }
        let _ = ev;
        text
    }

    fn index(&mut self, model: TableId, version: u32, create: &BTreeMap<String, bool>, drop: &[String], slot: u64, time: &str) -> String {
        let Some(s) = self.table(model) else { return String::new() };
        #[cfg(any(feature = "mariadb", feature = "postgres"))]
        if let Some(d) = dialect(self.format) {
            let t = &s.table;
            let mut out = String::new();
            #[cfg(feature = "mariadb")]
            let mariadb = d == Dialect::MariaDb && !self.per_slot;
            #[cfg(not(feature = "mariadb"))]
            let mariadb = false;
            if mariadb {
                out.push_str("COMMIT;\n"); // MariaDB commits DDL implicitly: end the transaction first
            }
            for name in drop {
                out.push_str(&sql::drop_index(d, t, name));
            }
            for (name, unique) in create {
                // One over what a function makes, or a column left out, isn't in the table's.
                if let Some(i) = t.indexes.iter().find(|i| i.name == *name) {
                    out.push_str(&sql::create_index(d, t, name, &i.columns, *unique));
                }
            }
            let mut t2 = t.clone();
            t2.version = version;
            out.push_str(&sql::bookkeeping_set(d, &[(sql::model_key(&t2), sql::model_value(&t2))]));
            if mariadb {
                out.push_str(d.begin());
            }
            return out;
        }
        jsonl::line(&jsonl::Change::Index { slot, time: time.into(), model: s.codec.name.into(), version, create: create.clone(), drop: drop.to_vec() })
    }

    fn writes(&mut self, writes: &[DbWrite], slot: u64, time: &str, items: &mut Items) -> Result<String, Error> {
        // The last write to each row, in the order rows were first written.
        let mut order: Vec<(TableId, Key)> = Vec::new();
        let mut last: BTreeMap<(TableId, Key), Option<(u32, &Value)>> = BTreeMap::new();
        #[allow(unused_mut)]
        let mut counters = String::new();
        for w in writes {
            let (model, key) = (w.model(), w.key().clone());
            #[cfg(any(feature = "mariadb", feature = "postgres"))]
            if let (Some(d), DbWrite::Put { value, model_version, .. }) = (dialect(self.format), w)
                && model == haplak_db::Sequence::TABLE_ID
            {
                // A counter moved: the copy's identity column follows it.
                let seq = self.models.row_json(model, *model_version, value)?;
                let target = seq["model"].as_u64().and_then(|m| self.table(m as TableId));
                if let (Some(s), Some(next)) = (target, seq["next"].as_u64())
                    && s.table.serial
                {
                    counters.push_str(&sql::set_counter(d, &s.table, next));
                }
                continue;
            }
            if self.table(model).is_none() {
                continue;
            }
            let put = match w {
                DbWrite::Put { value, model_version, .. } => Some((*model_version, value)),
                DbWrite::Remove { .. } => None,
            };
            if last.insert((model, key.clone()), put).is_none() {
                order.push((model, key));
            }
        }
        let mut out = String::new();
        let mut models_in_order: Vec<TableId> = Vec::new();
        for (m, _) in &order {
            if !models_in_order.contains(m) {
                models_in_order.push(*m);
            }
        }
        for model in models_in_order {
            let s = self.table(model).expect("only exported models are kept").clone();
            let t = &s.table;
            let keys: Vec<&Key> = order.iter().filter(|(m, _)| *m == model).map(|(_, k)| k).collect();
            let mut puts: Vec<(J, J)> = Vec::new(); // (key, value)
            let mut removes: Vec<&Key> = Vec::new();
            for k in &keys {
                match last[&(model, (*k).clone())] {
                    Some((version, value)) => {
                        let json = self.models.row_json(model, version, value)?;
                        let key = t.key_of(&json);
                        puts.push((key, json));
                    }
                    None => removes.push(k),
                }
            }
            self.changes += keys.len() as u64;
            #[cfg(any(feature = "mariadb", feature = "postgres"))]
            if let Some(d) = dialect(self.format) {
                // Every row written or removed is deleted, then the rows written inserted.
                let key_cells: Vec<Vec<Cell>> = keys.iter().map(|k| columns::key_cells(t, k)).collect::<Result<_, _>>().map_err(Error::Refused)?;
                out.push_str(&sql::delete(d, t, &key_cells).map_err(Error::Refused)?);
                let rows: Vec<String> = puts
                    .iter()
                    .map(|(_, json)| columns::row(t, json, items).and_then(|cells| sql::values(d, t, &cells)))
                    .collect::<Result<_, _>>()
                    .map_err(Error::Refused)?;
                for chunk in rows.chunks(sql::INSERT_BATCH) {
                    out.push_str(&sql::insert(d, t, chunk));
                }
                continue;
            }
            for k in removes {
                let key = columns::key_json(t, k).map_err(Error::Refused)?;
                out.push_str(&jsonl::line(&jsonl::Change::Delete { slot, time: time.into(), model: s.codec.name.into(), key }));
            }
            for (key, value) in puts {
                let value = for_json(&s, value, items, self.backup).map_err(Error::Refused)?;
                out.push_str(&jsonl::line(&jsonl::Change::Put { slot, time: time.into(), model: s.codec.name.into(), version: s.codec.version, key, value }));
            }
        }
        out.push_str(&counters);
        Ok(out)
    }

    /// The tables as the run ends, with the versions it moved them to.
    #[cfg(any(feature = "mariadb", feature = "postgres"))]
    fn tables_now(&self) -> Vec<Table> {
        self.sel
            .iter()
            .map(|s| {
                let mut t = s.table.clone();
                if let Some(h) = self.held.get(&s.codec.id) {
                    t.version = h.version;
                }
                t
            })
            .collect()
    }
}

/// The changes from slot `since` to what `source` has applied, as one file.
pub fn changes(source: &mut Source, log: &LogFrom, models: &Models, since: u64, opts: &ExportOptions, w: &mut dyn io::Write) -> Result<Summary, Error> {
    let end = source.next_slot();
    if since > end {
        return Err(Error::Refused(format!("slot {since} hasn't been applied here yet (this node has applied every slot below {end})")));
    }
    let mut run = ChangeRun::new(models, source, log, since, Some(end), opts, false)?;
    let time = source.snap.last_time().map_err(Error::Storage)?;
    let cluster = source.cluster.clone();
    let mut out = Out::new(w);
    #[cfg(any(feature = "mariadb", feature = "postgres"))]
    let start_tables: Vec<Table> = run
        .sel
        .iter()
        .map(|s| {
            let mut t = s.table.clone();
            t.version = run.held[&s.codec.id].version;
            t
        })
        .collect();
    #[cfg(any(feature = "mariadb", feature = "postgres"))]
    let d = dialect(opts.format);
    #[cfg(any(feature = "mariadb", feature = "postgres"))]
    if let Some(d) = d {
        out.put(&format!(
            "-- haplak-db export ({}): the changes of cluster {cluster:?} from slot {since} to slot {} (to {}).\n-- Apply it to a copy at slot {since} to {end}; next time, export with --since {end}.\n",
            d.name(),
            end.saturating_sub(1),
            rfc3339(time)
        ))?;
        out.put(d.preamble())?;
        #[cfg(feature = "postgres")]
        if d == Dialect::Postgres {
            out.put("BEGIN;\n")?;
        }
        let mut reqs = vec![sql::require_fact(d, "copy_must_be_of_this_cluster", "cluster", &cluster), sql::require_slot_between(d, since, end)];
        for t in &start_tables {
            reqs.push(sql::require_fact(d, &format!("copy_must_have_{}_v{}_with_these_fields", t.name, t.version), &sql::model_key(t), &sql::model_value(t)));
        }
        out.put(&sql::guard(d, &reqs))?;
        out.put(sql::changes_start(d))?;
        #[cfg(feature = "mariadb")]
        if d == Dialect::MariaDb {
            out.put(d.begin())?;
        }
    }
    #[cfg(any(feature = "mariadb", feature = "postgres"))]
    let json = d.is_none();
    #[cfg(not(any(feature = "mariadb", feature = "postgres")))]
    let json = true;
    if json {
        let held = run.held.clone();
        out.put(&jsonl::line(&header(jsonl::Kind::Changes, &cluster, Some(since), end, time, opts, &run.sel, &held)))?;
    }
    let Source { items, .. } = source;
    log.each(since, Some(end), &mut |ev: SlotEvent| {
        let text = run.slot(&ev, items)?;
        out.put(&text)?;
        Ok(true)
    })?;
    #[cfg(any(feature = "mariadb", feature = "postgres"))]
    if let Some(d) = d {
        let tables = run.tables_now();
        let refs: Vec<&Table> = tables.iter().collect();
        out.put(&sql::bookkeeping_set(d, &bookkeeping_facts(&cluster, end, time, d, &refs)))?;
        out.put("COMMIT;\n")?;
        out.put(sql::changes_end(d))?;
        return Ok(Summary { next: end, rows: run.changes, models: run.sel.iter().map(|s| s.codec.name.to_string()).collect(), left_out: run.left_out });
    }
    let sha256 = out.sha256();
    out.put(&jsonl::line(&jsonl::Trailer { end: true, rows: run.changes, next: end, sha256 }))?;
    Ok(Summary { next: end, rows: run.changes, models: run.sel.iter().map(|s| s.codec.name.to_string()).collect(), left_out: run.left_out })
}
