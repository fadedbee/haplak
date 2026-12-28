//! The console's `log`: slots of a stopped node's log, their transactions decoded. Models are
//! named, keys are shown as they are typed (`Product 1`), rows as JSON objects, and a field
//! that the console wouldn't show isn't shown here either.
//!
//! ```text
//! shop> log 2
//! slot 2, proposed by n0 at 2026-12-06T10:42:24.954Z
//! command 2
//!   reads:
//!     count Product: 0
//!     get Product 1: absent
//!   writes:
//!     put Product 1, version 1
//!       {"id":1,"code":"brown-betty-4",...}
//!       index code "brown-betty-4", index price_pence 2400
//! ```

use super::{summed_field, Console};
use crate::pure::console::{may_look_up, table, withheld, LogAsk, ShownValue, LOG_LATEST};
use crate::pure::envelope::{DecodeError, End, Envelope, IndexKey, KeyRange, Read, TableId, Value, Write};
use crate::pure::fields::Shape;
use crate::pure::key::{decode_key, Key};
use crate::pure::store::Snapshot;
use crate::model::ModelCodec;
use haplak_consensus::pure::types::Command as Cmd;
use haplak_consensus::{Entry, Log};
use serde_json::{json, Map, Value as J};

/// A key, as text and as JSON.
struct ShownKey {
    text: String,
    json: J,
}

impl<S: Snapshot> Console<'_, S> {
    /// Answers `log`.
    pub(super) fn log(&self, ask: &LogAsk) -> Result<String, String> {
        let dir = self.log_dir.ok_or("there's no log to read here: the console of a stopped node reads its log")?;
        let log = haplak_consensus::storage::read_log(dir).map_err(|e| format!("{}: {e}", dir.join("log").display()))?;
        let (first, end) = (log.first(), log.len());
        let Some((from, to)) = ask.slots else { return Ok(self.latest(&log, ask.json)) };
        let (from, to) = (from.unwrap_or(first).max(first), to.unwrap_or(end).min(end));
        if from >= to {
            return Err(match end {
                0 => "the log is empty".into(),
                _ if first == end => format!("the log holds no slots: it was compacted to slot {first}"),
                _ => format!("the log holds slots {first} to {}", end - 1),
            });
        }
        let slots = (from..to).filter_map(|slot| Some((slot, log.get(slot)?)));
        Ok(match ask.json {
            true => slots.map(|(slot, e)| self.slot_json(&log, slot, e).to_string()).collect::<Vec<_>>().join("\n"),
            false => slots.map(|(slot, e)| self.slot_text(&log, slot, e)).collect::<Vec<_>>().join("\n\n"),
        })
    }

    /// The latest slots, a line each.
    fn latest(&self, log: &Log, json: bool) -> String {
        let (first, end) = (log.first(), log.len());
        let from = end.saturating_sub(LOG_LATEST as u64).max(first);
        let slots: Vec<(u64, &Entry)> = (from..end).filter_map(|slot| Some((slot, log.get(slot)?))).collect();
        if json {
            let line = |(slot, e): &(u64, &Entry)| json!({"slot": slot, "by": e.by, "at": at(Self::time(log, *slot, e)), "summary": self.summary(log, *slot, e)}).to_string();
            return slots.iter().map(line).collect::<Vec<_>>().join("\n");
        }
        if slots.is_empty() {
            return "the log is empty".into();
        }
        // A table whose last column is never cut short.
        let line = |(slot, e): &(u64, &Entry)| vec![slot.to_string(), format!("n{}", e.by), at(Self::time(log, *slot, e))];
        let rows: Vec<Vec<String>> = slots.iter().map(line).collect();
        let lines = table(&["slot".into(), "by".into(), "at".into()], &rows);
        let width = lines.lines().map(|l| l.chars().count()).max().unwrap_or(0);
        let pad = |l: &str| format!("{l}{}", " ".repeat(width - l.chars().count()));
        let last = ["commands".to_string(), "-".repeat(slots.iter().map(|(slot, e)| self.summary(log, *slot, e).chars().count()).max().unwrap_or(0).max(8))];
        let last = last.into_iter().chain(slots.iter().map(|(slot, e)| self.summary(log, *slot, e)));
        let body = lines.lines().zip(last).map(|(l, c)| format!("{}  {c}", pad(l))).collect::<Vec<_>>().join("\n");
        let earlier = match from - first {
            0 => String::new(),
            n => format!("\n\nand {n} earlier (log {first}..{from})"),
        };
        format!("{body}{earlier}\n\nlog SLOT shows one in full: log {}", end - 1)
    }

    /// What a slot's commands do, in a few words.
    fn summary(&self, log: &Log, slot: u64, e: &Entry) -> String {
        let time = Self::time(log, slot, e);
        let one = |c: &Cmd| match Envelope::decode(&c.text) {
            Err(DecodeError::UnknownFormat(n)) => format!("format {n}"),
            Err(DecodeError::Malformed(_)) => "not a transaction".to_string(),
            Ok(env) if env.expired(time) => "expired".into(),
            Ok(env) if !env.define.is_empty() => format!("define {}", env.define.values().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ")),
            Ok(env) if !env.finish.is_empty() => format!("finish {}", env.finish.iter().map(|m| self.model_name(*m)).collect::<Vec<_>>().join(", ")),
            Ok(env) if env.writes.is_empty() => "no writes".into(),
            Ok(env) => {
                let mut counts: Vec<(TableId, usize)> = Vec::new();
                for w in &env.writes {
                    match counts.iter_mut().find(|(m, _)| *m == w.model()) {
                        Some((_, n)) => *n += 1,
                        None => counts.push((w.model(), 1)),
                    }
                }
                let each = |(m, n): &(TableId, usize)| if *n == 1 { self.model_name(*m) } else { format!("{} ({n})", self.model_name(*m)) };
                format!("writes {}", counts.iter().map(each).collect::<Vec<_>>().join(", "))
            }
        };
        e.cmds.iter().map(one).collect::<Vec<_>>().join("; ")
    }

    fn codec(&self, model: TableId) -> Option<&ModelCodec> {
        self.models.codec(model)
    }

    /// A model's name: recorded, or its id if it has none.
    fn model_name(&self, model: TableId) -> String {
        self.recorded.models.get(&model).map_or_else(|| format!("model {model}"), |d| d.name.clone())
    }

    /// The commands of slot `slot`, each with its index (what a row's version names) and
    /// whether it was a repeat.
    fn commands<'e>(&self, log: &Log, slot: u64, e: &'e Entry) -> Vec<(Option<u64>, bool, &'e Cmd)> {
        let (start, repeats) = (log.index_of(slot), log.flags(slot));
        e.cmds.iter().enumerate().map(|(k, c)| (start.map(|s| s + k as u64), repeats.get(k).copied().unwrap_or(false), c)).collect()
    }

    /// A slot's time: what its agreed times are, and what the database recorded it as.
    fn time(log: &Log, slot: u64, e: &Entry) -> u64 {
        log.time_of(slot).unwrap_or(e.at)
    }

    /// A command's transaction, its agreed times filled in with the slot's, or why it has none.
    fn envelope(c: &Cmd, time: u64) -> Result<Envelope, String> {
        match Envelope::decode(&c.text) {
            Ok(env) => Ok(env.clone().stamped(time).unwrap_or(env)),
            Err(DecodeError::UnknownFormat(n)) => Err(format!("a transaction of format {n}, which this code doesn't read")),
            Err(DecodeError::Malformed(_)) => Err(format!("not a transaction: {}", c.text)),
        }
    }

    fn slot_text(&self, log: &Log, slot: u64, e: &Entry) -> String {
        let time = Self::time(log, slot, e);
        let mut out = format!("slot {slot}, proposed by n{} at {}", e.by, at(time));
        for (index, repeat, c) in self.commands(log, slot, e) {
            out += &match index {
                Some(i) => format!("\ncommand {i}"),
                None => "\ncommand".into(),
            };
            if repeat {
                out += " (a repeat of an earlier one, so not applied)";
            }
            out += &self.command_text(c, time);
        }
        out
    }

    fn command_text(&self, c: &Cmd, time: u64) -> String {
        let env = match Self::envelope(c, time) {
            Ok(env) => env,
            Err(why) => return format!("\n  {why}"),
        };
        let mut out = String::new();
        if let Some(until) = env.until.filter(|_| env.expired(time)) {
            out += &format!("\n  expired, so not applied: it counted until {}", at(until));
        }
        for (id, def) in &env.define {
            out += &format!("\n  define {} (table {id}, version {})", def.name, def.version);
        }
        for m in &env.finish {
            out += &format!("\n  finish {}'s migration", self.model_name(*m));
        }
        if !env.reads.is_empty() {
            out += "\n  reads:";
            for r in &env.reads {
                out += &format!("\n    {}", self.read(r).0);
            }
        }
        if !env.writes.is_empty() {
            out += "\n  writes:";
            for w in &env.writes {
                for line in self.write(w).0.lines() {
                    out += &format!("\n    {line}");
                }
            }
        }
        out
    }

    fn slot_json(&self, log: &Log, slot: u64, e: &Entry) -> J {
        let time = Self::time(log, slot, e);
        let command = |(index, repeat, c): (Option<u64>, bool, &Cmd)| {
            let mut o = Map::new();
            o.insert("index".into(), json!(index));
            if let Some(key) = &c.key {
                o.insert("key".into(), json!(key));
            }
            if repeat {
                o.insert("repeat".into(), json!(true));
            }
            match Self::envelope(c, time) {
                Err(why) => {
                    o.insert("error".into(), json!(why));
                    o.insert("text".into(), json!(c.text));
                }
                Ok(env) => {
                    o.insert("format".into(), json!(env.format));
                    if let Some(until) = env.until {
                        o.insert("until".into(), json!(at(until)));
                    }
                    if env.expired(time) {
                        o.insert("expired".into(), json!(true));
                    }
                    if !env.define.is_empty() {
                        o.insert("define".into(), env.define.iter().map(|(id, d)| json!({"table": id, "model": d.name, "version": d.version})).collect());
                    }
                    if !env.finish.is_empty() {
                        o.insert("finish".into(), env.finish.iter().map(|m| json!(self.model_name(*m))).collect());
                    }
                    if !env.reads.is_empty() {
                        o.insert("reads".into(), env.reads.iter().map(|r| self.read(r).1).collect());
                    }
                    if !env.writes.is_empty() {
                        o.insert("writes".into(), env.writes.iter().map(|w| self.write(w).1).collect());
                    }
                }
            }
            J::Object(o)
        };
        json!({"slot": slot, "by": e.by, "at": at(time), "commands": self.commands(log, slot, e).into_iter().map(command).collect::<Vec<_>>()})
    }

    /// A model's primary key, as it is typed: withheld if the console wouldn't look rows up by
    /// it.
    fn primary_key(&self, model: TableId, key: &Key) -> ShownKey {
        let Some(codec) = self.codec(model) else { return raw(key) };
        if self.may_look_up_key(codec).is_err() {
            return withheld_key();
        }
        self.decoded(&self.primary(codec), key)
    }

    /// A key of one of a model's indexes, as it is typed.
    fn index_key(&self, model: TableId, index: &str, key: &Key) -> ShownKey {
        let Some(codec) = self.codec(model) else { return raw(key) };
        if let Some(info) = codec.indexes.iter().find(|i| i.name == index) {
            return match may_look_up(&codec.fields, info, self.show_hidden) {
                true => self.decoded(&self.resolved(&info.key, 0), key),
                false => withheld_key(),
            };
        }
        // A reference inside a field (`lines.product`): a key of the model it names.
        let root = index.split('.').next().unwrap_or_default();
        if codec.fields.fields.iter().any(|f| f.name == root && withheld(f, self.show_hidden).is_some()) {
            return withheld_key();
        }
        let target = self.recorded.index(model, index).and_then(|i| i.references).and_then(|r| self.codec(r.model));
        match target {
            Some(target) => self.decoded(&self.primary(target), key),
            None => raw(key),
        }
    }

    /// `key`, decoded as keys of `shape` are: its bytes, if it doesn't decode as one.
    fn decoded(&self, shape: &Shape, key: &Key) -> ShownKey {
        match decode_key(key, shape) {
            Ok(json) => ShownKey { text: self.typed(shape, key), json },
            Err(_) => raw(key),
        }
    }

    /// A range of keys, as it is typed, the keys shown by `show`.
    fn range(&self, range: &KeyRange, show: impl Fn(&Key) -> ShownKey) -> ShownKey {
        // Keys are prefix-free, so a range ending at a key and a zero byte ends just past it.
        let through = |to: &Key| to.as_bytes().split_last().filter(|(last, _)| **last == 0).map(|(_, k)| Key(k.to_vec()));
        let (from, to) = (range.from.as_ref().map(&show), range.to.as_ref());
        let (to, through) = match to.and_then(through) {
            Some(k) => (Some(show(&k)), true),
            None => (to.map(&show), false),
        };
        let only = matches!((&range.from, &range.to), (Some(f), Some(t)) if through && t.as_bytes()[..t.as_bytes().len() - 1] == *f.as_bytes());
        if only {
            return to.map_or_else(withheld_key, |k| ShownKey { text: format!(" {}", k.text), json: k.json });
        }
        if from.is_none() && to.is_none() {
            return ShownKey { text: String::new(), json: J::Null };
        }
        let text = |k: &Option<ShownKey>| k.as_ref().map_or(String::new(), |k| k.text.clone());
        let json = |k: Option<ShownKey>| k.map_or(J::Null, |k| k.json);
        let dots = if through { "..=" } else { ".." };
        let shown = format!(" {}{dots}{}", text(&from), text(&to));
        let mut o = Map::new();
        o.insert("from".into(), json(from));
        o.insert(if through { "through" } else { "to" }.into(), json(to));
        ShownKey { text: shown, json: J::Object(o) }
    }

    /// A read, as a line and as JSON (with no index, range or key where it has none).
    fn read(&self, r: &Read) -> (String, J) {
        let (text, mut json) = self.read_shown(r);
        for o in json.as_object_mut().into_iter().flat_map(|o| o.values_mut()).filter_map(J::as_object_mut) {
            o.retain(|k, v| !(v.is_null() && ["index", "range", "key"].contains(&k.as_str())));
        }
        (text, json)
    }

    fn read_shown(&self, r: &Read) -> (String, J) {
        match r {
            Read::Get { model, key, version } => {
                let (name, key) = (self.model_name(*model), self.primary_key(*model, key));
                let saw = version.map_or("absent".into(), |v| format!("written by command {v}"));
                (format!("get {name} {}: {saw}", key.text), json!({"get": {"model": name, "key": key.json, "version": version}}))
            }
            Read::Count { model, of, seen } => {
                let name = self.model_name(*model);
                let Some(IndexKey { index, key }) = of else {
                    return (format!("count {name}: {seen}"), json!({"count": {"model": name, "seen": seen}}));
                };
                let key = self.index_key(*model, index, key);
                (format!("count {name} {index} {}: {seen}", key.text), json!({"count": {"model": name, "index": index, "key": key.json, "seen": seen}}))
            }
            Read::Scan { model, index, range, since } => {
                let name = self.model_name(*model);
                let shown = match index {
                    Some(i) => self.range(range, |k| self.index_key(*model, i, k)),
                    None => self.range(range, |k| self.primary_key(*model, k)),
                };
                let on = index.as_ref().map_or(String::new(), |i| format!(" {i}"));
                let text = format!("scan {name}{on}{}: nothing written since command {since}", shown.text);
                (text, json!({"scan": {"model": name, "index": index, "range": shown.json, "since": since}}))
            }
            Read::Edge { model, index, range, end, limit, seen, keys, .. } => {
                let name = self.model_name(*model);
                let shown = match index {
                    Some(i) => self.range(range, |k| self.index_key(*model, i, k)),
                    None => self.range(range, |k| self.primary_key(*model, k)),
                };
                let which = match end {
                    End::First => "first",
                    End::Last => "last",
                };
                let rows: Vec<ShownKey> = seen.iter().map(|k| self.primary_key(*model, k)).collect();
                let on = index.as_ref().map_or(String::new(), |i| format!(" {i}"));
                let list = if rows.is_empty() { "none".into() } else { rows.iter().map(|k| k.text.clone()).collect::<Vec<_>>().join(", ") };
                let text = format!("{which} {limit} {name}{on}{}: {list}", shown.text);
                let mut o = json!({"model": name, "index": index, "range": shown.json, "limit": limit, "seen": rows.into_iter().map(|k| k.json).collect::<Vec<_>>()});
                if let Some(i) = index.as_ref().filter(|_| !keys.is_empty()) {
                    o["keys"] = keys.iter().map(|k| self.index_key(*model, i, k).json).collect();
                }
                (text, json!({ which: o }))
            }
            Read::Sum { model, sum, of, seen } => {
                let name = self.model_name(*model);
                let by = self.recorded.models.get(model).and_then(|d| d.sums.get(sum)).and_then(|d| d.by.clone());
                let key = match (of, &by) {
                    (Some(k), Some(by)) => Some(self.index_key(*model, by, k)),
                    (Some(k), None) => Some(raw(k)),
                    (None, _) => None,
                };
                let seen = self.sum_shown(*model, sum).map_or_else(|| seen.clone(), |w| w.to_string());
                let text = match &key {
                    Some(k) => format!("sum_by {name} {sum} {}: {seen}", k.text),
                    None => format!("sum {name} {sum}: {seen}"),
                };
                (text, json!({"sum": {"model": name, "sum": sum, "key": key.map(|k| k.json), "seen": seen}}))
            }
        }
    }

    /// Why a model's sum isn't shown, if it isn't: it adds up a field that isn't.
    fn sum_shown(&self, model: TableId, sum: &str) -> Option<ShownValue> {
        let (codec, def) = (self.codec(model)?, self.recorded.models.get(&model)?.sums.get(sum)?);
        let field = summed_field(sum, def).and_then(|f| codec.fields.fields.iter().find(|d| d.name == f))?;
        withheld(field, self.show_hidden)
    }

    /// A write, as lines and as JSON.
    fn write(&self, w: &Write) -> (String, J) {
        match w {
            Write::Remove { model, key } => {
                let (name, key) = (self.model_name(*model), self.primary_key(*model, key));
                (format!("remove {name} {}", key.text), json!({"remove": {"model": name, "key": key.json}}))
            }
            Write::Put { model, key, value, indexes, model_version, items, sums, .. } => {
                let (name, key) = (self.model_name(*model), self.primary_key(*model, key));
                let (row_text, row) = self.row_value(*model, *model_version, value);
                let mut text = format!("put {name} {}", key.text);
                if *model_version != 0 {
                    text += &format!(" (model version {model_version})");
                }
                text += &format!("\n  {row_text}");
                let shown: Vec<(String, ShownKey)> = indexes.iter().map(|ik| (ik.index.clone(), self.index_key(*model, &ik.index, &ik.key))).collect();
                if !shown.is_empty() {
                    text += &format!("\n  {}", shown.iter().map(|(i, k)| format!("index {i} {}", k.text)).collect::<Vec<_>>().join(", "));
                }
                let sums: Vec<(&String, String)> = sums.iter().map(|(s, a)| (s, self.sum_shown(*model, s).map_or_else(|| a.to_string(), |w| w.to_string()))).collect();
                if !sums.is_empty() {
                    text += &format!("\n  {}", sums.iter().map(|(s, a)| format!("sum {s} {a}")).collect::<Vec<_>>().join(", "));
                }
                if !items.is_empty() {
                    text += &format!("\n  holds {} blob{}", items.len(), if items.len() == 1 { "" } else { "s" });
                }
                let mut o = json!({"model": name, "key": key.json, "value": row});
                if *model_version != 0 {
                    o["model_version"] = json!(model_version);
                }
                if !shown.is_empty() {
                    o["indexes"] = J::Object(shown.into_iter().map(|(i, k)| (i, k.json)).collect());
                }
                if !sums.is_empty() {
                    o["sums"] = J::Object(sums.into_iter().map(|(s, a)| (s.clone(), json!(a))).collect());
                }
                if !items.is_empty() {
                    o["items"] = json!(items);
                }
                (text, json!({"put": o}))
            }
        }
    }

    /// A row's value, its fields in the order they were written (a JSON model's) or in the
    /// model's order (a postcard model's, read by this code), with the fields the console
    /// wouldn't show withheld: as JSON text, and as JSON.
    fn row_value(&self, model: TableId, version: u32, value: &Value) -> (String, J) {
        let codec = self.codec(model);
        let fields: Option<Vec<(String, String)>> = match value {
            Value::Json(text) => serde_json::from_str::<Ordered>(text).ok().map(|o| o.0),
            Value::Postcard(_) => match self.models.row_json(model, version, value) {
                Ok(J::Object(mut map)) => {
                    let mut out = Vec::new();
                    for f in codec.iter().flat_map(|c| &c.fields.fields) {
                        if let Some(v) = map.remove(&f.name) {
                            out.push((f.name.clone(), v.to_string()));
                        }
                    }
                    out.extend(map.into_iter().map(|(k, v)| (k, v.to_string())));
                    Some(out)
                }
                Ok(other) => return (other.to_string(), other),
                Err(_) => None,
            },
        };
        let Some(mut fields) = fields else {
            // A value that isn't an object, or that this code can't read.
            return match value {
                Value::Json(text) => (text.clone(), serde_json::from_str(text).unwrap_or(J::Null)),
                Value::Postcard(b) => {
                    let text = format!("({} bytes this code can't read)", b.len());
                    (json!(text).to_string(), json!(text))
                }
            };
        };
        if let Some(codec) = codec {
            let own = |n: &str| codec.fields.fields.iter().find(|f| !f.flatten && f.name == n);
            // A flattened field's own fields are beside the others: if one such field is
            // withheld, they all are.
            let flat = codec.fields.fields.iter().filter(|f| f.flatten).find_map(|f| withheld(f, self.show_hidden));
            for (name, v) in &mut fields {
                let w = match own(name) {
                    Some(f) => withheld(f, self.show_hidden),
                    None => flat.clone(),
                };
                if let Some(w) = w {
                    *v = json!(w.to_string()).to_string();
                }
            }
        }
        let text = format!("{{{}}}", fields.iter().map(|(k, v)| format!("{}:{v}", json!(k))).collect::<Vec<_>>().join(","));
        let json = serde_json::from_str(&text).unwrap_or(J::Null);
        (text, json)
    }
}

/// A JSON object's fields, in order, each value as its text.
struct Ordered(Vec<(String, String)>);

impl<'de> serde::Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Ordered, D::Error> {
        struct Fields;
        impl<'de> serde::de::Visitor<'de> for Fields {
            type Value = Ordered;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Ordered, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, Box<serde_json::value::RawValue>>()? {
                    out.push((k, v.get().to_string()));
                }
                Ok(Ordered(out))
            }
        }
        d.deserialize_map(Fields)
    }
}

/// A key's bytes, for one this code can't decode.
fn raw(key: &Key) -> ShownKey {
    let text = format!("0x{}", key.to_hex());
    ShownKey { json: json!(text), text }
}

fn withheld_key() -> ShownKey {
    ShownKey { text: "(hidden)".into(), json: json!("(hidden)") }
}

/// A slot's time (ms since 1970), as RFC 3339.
fn at(ms: u64) -> String {
    match i64::try_from(ms).ok().and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok()) {
        Some(t) => t.to_string(),
        None => format!("{ms} ms after 1970"),
    }
}
