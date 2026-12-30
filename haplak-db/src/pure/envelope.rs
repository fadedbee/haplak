//! The transaction envelope: what one haplak-consensus command carries.
//!
//! An envelope lists the reads a transaction made (with what it saw) and the writes it
//! wants, as data. Every node validates the reads against its own state at the command's
//! log position and applies the writes or aborts, so no application code runs during apply.
//!
//! It is JSON, so haplak-consensus's log (`log/*.jsonl`) stays readable:
//!
//! ```json
//! {"format":8,"until":1764000005000,
//!  "reads":[{"get":{"model":1,"key":"0000002a","version":17}}],
//!  "writes":[{"put":{"model":1,"key":"0000002a","value":{"json":{"n":3}},
//!                    "indexes":[{"index":"tag","key":"07"}]}}]}
//! ```
//!
//! A value travels as its exact bytes (a JSON model's as the JSON itself, a postcard model's
//! as base64), and is stored as it came: parsing and serialising it again could give
//! different bytes on nodes with different serde_json versions or features, so a JSON value
//! is read back as the text it was written as ([`serde_json::value::RawValue`]).
//!
//! The one exception is a time that is only known once the transaction is decided (an
//! [`crate::AgreedTime`]): a write says where in its value and keys those are ([`Stamps`]),
//! and every node replaces them with its slot's time (`pure/stamp.rs`).
//!
//! `until` is a read of the clock: the transaction counts only if it's decided by then, by the
//! cluster's time ([`Envelope::until`]).
//!
//! Pure: no IO, clocks or threads.

use crate::pure::amount::Amount;
use super::key::Key;
use super::schema::ModelDef;
use base64::Engine;
use std::collections::BTreeMap;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The envelope format this code writes. The rules for validating and applying are a
/// protocol: a node meeting a format it doesn't know stops rather than guess, so every node
/// must run code that knows this one before any writes it.
pub const FORMAT: u32 = 8;
/// The newest format this code applies: 9 is 8 with an `at_most` in a model's definition. Only a
/// transaction with one is written as it, so that code which would take it for a malformed one,
/// and go on without it, stops, and every other transaction is one that code applies.
pub const NEWEST_FORMAT: u32 = 9;
/// The oldest format this code still applies: 7 is 8 without `until`. (Formats before it
/// were earlier versions': see [`crate::STARTS_AFRESH`].)
pub const OLDEST_FORMAT: u32 = 7;

/// The most entries an [`Read::Edge`] records: a longer limited scan is recorded as a
/// [`Read::Scan`], as is every whole one.
pub const EDGE_LIMIT: usize = 100;

/// A model's id: unique within a database.
pub type TableId = u32;

/// A row's value, as the bytes its model's encoding produced.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Value {
    /// A JSON model's value: the JSON text, exactly as serialised. In the envelope, it is
    /// that JSON (`{"json":{"n":3}}`), read back as exactly this text.
    Json(String),
    /// A postcard model's value, base64 in the envelope.
    Postcard(Vec<u8>),
}

/// A [`Value`] as the envelope writes it.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum WireOut<'a> {
    Json(&'a serde_json::value::RawValue),
    Postcard(#[serde(with = "b64")] &'a [u8]),
}

/// A [`Value`] as the envelope reads it.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum WireIn {
    Json(Box<serde_json::value::RawValue>),
    Postcard(#[serde(with = "b64")] Vec<u8>),
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Value::Json(text) => {
                let raw = serde_json::from_str(text).map_err(|e| serde::ser::Error::custom(format!("a JSON value that isn't JSON ({e}): {text}")))?;
                WireOut::Json(raw).serialize(s)
            }
            Value::Postcard(bytes) => WireOut::Postcard(bytes).serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Value, D::Error> {
        Ok(match WireIn::deserialize(d)? {
            WireIn::Json(raw) => Value::Json(Box::<str>::from(raw).into_string()),
            WireIn::Postcard(bytes) => Value::Postcard(bytes),
        })
    }
}

impl Value {
    pub fn bytes(&self) -> &[u8] {
        match self {
            Value::Json(s) => s.as_bytes(),
            Value::Postcard(b) => b,
        }
    }
}

mod b64 {
    use super::*;

    pub fn serialize<S: Serializer, B: AsRef<[u8]>>(bytes: &B, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes.as_ref()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        STANDARD.decode(s).map_err(serde::de::Error::custom)
    }
}

/// A half-open range of keys, `from` (inclusive) to `to` (exclusive); `None` is unbounded.
/// Keys are prefix-free, so the range up to and including `k` ends at `k` followed by `00`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Key>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Key>,
}

impl KeyRange {
    /// Every key.
    pub fn all() -> KeyRange {
        KeyRange::default()
    }

    /// Exactly the key `k`.
    pub fn only(k: &Key) -> KeyRange {
        let mut end = k.0.clone();
        end.push(0);
        KeyRange { from: Some(k.clone()), to: Some(Key(end)) }
    }

    /// The keys that start with `prefix` and go on with one of this range: how the keys of an
    /// index over several fields are narrowed to those with a given first field.
    pub fn under(self, prefix: &[u8]) -> KeyRange {
        let join = |k: Key| Key([prefix, k.as_bytes()].concat());
        // Past every key with the prefix: the prefix, its last byte that can be made one larger
        // made so, and the rest dropped (all `ff`, or empty: nothing is past them).
        let past = || KeyRange::past(prefix);
        KeyRange { from: self.from.map(join).or_else(|| (!prefix.is_empty()).then(|| Key(prefix.to_vec()))), to: self.to.map(join).or_else(past) }
    }

    /// Past every key that starts with `prefix` (`None`: nothing is, as it is empty or all
    /// `ff`): the end of an index's keys whose first fields are fixed.
    pub fn past(prefix: &[u8]) -> Option<Key> {
        let last = prefix.iter().rposition(|&b| b != 0xff)?;
        let mut end = prefix[..=last].to_vec();
        end[last] += 1;
        Some(Key(end))
    }

    /// What is left of it after key `k`: where the next page of a scan in key order starts.
    pub fn after_key(&self, k: &Key) -> KeyRange {
        let mut next = k.0.clone();
        next.push(0);
        KeyRange { from: self.from.clone().max(Some(Key(next))), to: self.to.clone() }
    }

    /// What is left of it from key `k` on (`k` included).
    pub fn from_key(&self, k: &Key) -> KeyRange {
        KeyRange { from: self.from.clone().max(Some(k.clone())), to: self.to.clone() }
    }

    /// What is left of it up to key `k` (`k` included).
    pub fn through_key(&self, k: &Key) -> KeyRange {
        let mut end = k.0.clone();
        end.push(0);
        self.before_key(&Key(end))
    }

    /// What is left of it before key `k`: where the next page of a scan from the end starts.
    pub fn before_key(&self, k: &Key) -> KeyRange {
        let to = match &self.to {
            Some(to) => to.clone().min(k.clone()),
            None => k.clone(),
        };
        KeyRange { from: self.from.clone(), to: Some(to) }
    }

    /// Whether it ends before it starts, or as it does.
    pub fn is_empty(&self) -> bool {
        matches!((&self.from, &self.to), (Some(from), Some(to)) if from >= to)
    }

    pub fn contains(&self, k: &Key) -> bool {
        self.from.as_ref().is_none_or(|f| k >= f) && self.to.as_ref().is_none_or(|t| k < t)
    }
}

/// An index's entry: its key, and its row's primary key.
pub type Entry = (Key, Key);

/// The part of an index a scan covers. An index's entries are in order of their key, and, for
/// equal keys, of their rows' primary keys, so a scan may start or end at an entry: part of
/// the way through the rows that share a key.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct EntryRange {
    keys: KeyRange,
    from: Option<(Key, Key)>,
    to: Option<(Key, Key)>,
}

impl From<KeyRange> for EntryRange {
    fn from(keys: KeyRange) -> EntryRange {
        EntryRange { keys, from: None, to: None }
    }
}

impl EntryRange {
    /// The entries with keys in `keys`, from `from` (inclusive) to `to` (exclusive), each an
    /// index key and a primary key.
    pub fn new(mut keys: KeyRange, from: Option<(Key, Key)>, to: Option<(Key, Key)>) -> EntryRange {
        // No wider than the two entries need, so a store reads no more keys than it must.
        if let Some((key, _)) = &from {
            keys.from = keys.from.max(Some(key.clone()));
        }
        if let Some((key, _)) = &to {
            let end = KeyRange::only(key).to;
            keys.to = if keys.to.is_none() { end } else { keys.to.min(end) };
        }
        EntryRange { keys, from, to }
    }

    /// The keys it covers, some of them perhaps in part.
    pub fn keys(&self) -> &KeyRange {
        &self.keys
    }

    /// The one key it covers, if it covers every entry with that key and no others.
    pub fn whole_key(&self) -> Option<&Key> {
        let key = self.keys.from.as_ref()?;
        (self.from.is_none() && self.to.is_none() && self.keys == KeyRange::only(key)).then_some(key)
    }

    /// Whether the entry `(key, primary)` comes before it starts.
    pub fn starts_after(&self, key: &[u8], primary: &[u8]) -> bool {
        self.keys.from.as_ref().is_some_and(|f| key < f.as_bytes()) || self.from.as_ref().is_some_and(|(k, p)| (key, primary) < (k.as_bytes(), p.as_bytes()))
    }

    /// Whether the entry `(key, primary)` comes after it ends.
    pub fn ends_before(&self, key: &[u8], primary: &[u8]) -> bool {
        self.keys.to.as_ref().is_some_and(|t| key >= t.as_bytes()) || self.to.as_ref().is_some_and(|(k, p)| (key, primary) >= (k.as_bytes(), p.as_bytes()))
    }

    /// What is left of it after the entry `(key, primary)`: where the next page of a scan in
    /// the index's order starts.
    pub fn after_entry(&self, key: &Key, primary: &Key) -> EntryRange {
        let mut next = primary.0.clone();
        next.push(0);
        let from = self.from.clone().max(Some((key.clone(), Key(next))));
        EntryRange::new(self.keys.clone(), from, self.to.clone())
    }

    /// What is left of it from the entry `(key, primary)` on (that entry included).
    pub fn from_entry(&self, key: &Key, primary: &Key) -> EntryRange {
        let from = self.from.clone().max(Some((key.clone(), primary.clone())));
        EntryRange::new(self.keys.clone(), from, self.to.clone())
    }

    /// What is left of it up to the entry `(key, primary)` (that entry included).
    pub fn through_entry(&self, key: &Key, primary: &Key) -> EntryRange {
        let mut next = primary.0.clone();
        next.push(0);
        self.before_entry(key, &Key(next))
    }

    /// What is left of it before the entry `(key, primary)`: where the next page of a scan
    /// from the end starts.
    pub fn before_entry(&self, key: &Key, primary: &Key) -> EntryRange {
        let end = (key.clone(), primary.clone());
        let to = Some(match &self.to {
            Some(to) => to.clone().min(end),
            None => end,
        });
        EntryRange::new(self.keys.clone(), self.from.clone(), to)
    }

    pub fn contains(&self, key: &Key, primary: &Key) -> bool {
        !self.starts_after(key.as_bytes(), primary.as_bytes()) && !self.ends_before(key.as_bytes(), primary.as_bytes())
    }

    /// The entries it starts at (inclusive) and ends at (exclusive), if it starts or ends part of
    /// the way through a key's rows: with [`EntryRange::keys`], all it is.
    pub fn bounds(&self) -> (Option<&Entry>, Option<&Entry>) {
        (self.from.as_ref(), self.to.as_ref())
    }
}

/// Which end of a range a limited scan read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    First,
    Last,
}

/// One of a row's secondary keys.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexKey {
    pub index: String,
    pub key: Key,
}

/// A read the transaction made, and what it saw.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Read {
    /// A point read of one row: it holds if the row's version is still `version`
    /// (`None`: there was no row, and there still is none).
    Get { model: TableId, key: Key, version: Option<u64> },
    /// A scan of a model's rows (`index` is `None`) or of one of its secondary indexes,
    /// over `range`, on a snapshot that had applied `since` commands. It holds if nothing
    /// it covers has been written since (format 1: if nothing in the model, or the index,
    /// has been written since; `range` is recorded for later formats and for debugging).
    Scan {
        model: TableId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<String>,
        #[serde(default)]
        range: KeyRange,
        since: u64,
    },
    /// How many rows a model has, or (with `of`) how many have one key of one of its
    /// indexes: it holds if the number is still `seen`. So, unlike a scan, it doesn't mind
    /// rows being updated.
    Count {
        model: TableId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<IndexKey>,
        seen: u64,
    },
    /// A limited scan, from one `end` of a model's rows (`index` is `None`) or of one of its
    /// indexes, over `range` (and, for an index, from the entry `from` to the entry `to`, as
    /// [`EntryRange`] says): it holds if the first (or last) `limit` entries there are still
    /// `seen`, the primary keys, and `keys`, their index keys (none for a model's rows). Fewer
    /// than `limit` means there were no more. So, unlike a scan, it doesn't mind a write further
    /// in, or outside the range; the rows it returned are read as `Get`s beside it.
    Edge {
        model: TableId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<String>,
        #[serde(default)]
        range: KeyRange,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<(Key, Key)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<(Key, Key)>,
        end: End,
        limit: u32,
        seen: Vec<Key>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<Key>,
    },
    /// The total of one of a model's sums, for the whole table, or (with `of`) for the group
    /// with that key in the sum's `by` index: it holds if the total is still `seen`, written
    /// as a decimal string (JSON readers lose digits past 2^53). So, like a count, it doesn't
    /// mind writes that leave the total as it was.
    Sum {
        model: TableId,
        sum: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<Key>,
        seen: String,
    },
}

impl Read {
    /// An [`Read::Edge`]'s entries, as the range it covers: `None` for any other read.
    pub fn edge_range(&self) -> Option<EntryRange> {
        match self {
            Read::Edge { range, from, to, .. } => Some(EntryRange::new(range.clone(), from.clone(), to.clone())),
            _ => None,
        }
    }
}

/// Where a write has times to fill in with its slot's, each a placeholder as wide as a
/// time: 13 digits in a JSON value, eight big-endian bytes in a postcard value or a key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stamps {
    /// Offsets in the value's bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value: Vec<u32>,
    /// `(entry, offset)`: which of the write's `indexes`, and the offset in its key's bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<(u32, u32)>,
}

impl Stamps {
    pub fn is_empty(&self) -> bool {
        self.value.is_empty() && self.keys.is_empty()
    }
}

/// A write the transaction wants.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Write {
    /// Store `value` under `key`, with these secondary keys (computed by the submitter, so
    /// applying needs no application types).
    Put {
        model: TableId,
        key: Key,
        value: Value,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        indexes: Vec<IndexKey>,
        /// The model version the value was written as (0: not given, by byte-level code).
        #[serde(default, skip_serializing_if = "is_zero")]
        model_version: u32,
        /// The blobs the value holds (commitments, as hex), so every node knows which
        /// items rows still reference.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        items: Vec<String>,
        /// Where its agreed times go.
        #[serde(default, skip_serializing_if = "Stamps::is_empty")]
        stamps: Stamps,
        /// The row's value for each of the model's sums (computed by the submitter, as its
        /// index keys are), which the applier adds to the totals: of the sum's type (`of`), which
        /// every node checks.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        sums: BTreeMap<String, Amount>,
    },
    /// Remove the row under `key`, if any.
    Remove { model: TableId, key: Key },
}

impl Write {
    pub fn model(&self) -> TableId {
        match self {
            Write::Put { model, .. } | Write::Remove { model, .. } => *model,
        }
    }

    pub fn key(&self) -> &Key {
        match self {
            Write::Put { key, .. } | Write::Remove { key, .. } => key,
        }
    }
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

/// One transaction, as written to the log: reads and writes, or (a schema transaction)
/// model definitions, or models whose migrations to finish, and nothing else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub format: u32,
    /// The latest time, in ms since 1970, of a slot in which the transaction still counts
    /// (`None`: any). In a later one it is [`super::apply::Outcome::Expired`], and changes
    /// nothing: so a write left waiting on a node that was cut off can't turn up long after
    /// its caller gave up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
    /// Model definitions to record (a schema transaction).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub define: BTreeMap<TableId, ModelDef>,
    /// Models whose migrations to finish (a schema transaction).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finish: Vec<TableId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<Read>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<Write>,
}

/// Why a command could not be decoded as an envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// Another format, newer or older: the node must stop, not guess.
    UnknownFormat(u32),
    /// Not an envelope this code would write: rejected, the same on every node.
    Malformed(String),
}

/// Whether any of these definitions has a sum with an upper bound.
fn has_at_most(define: &BTreeMap<TableId, ModelDef>) -> bool {
    define.values().any(|d| d.sums.values().any(|s| s.at_most.is_some()))
}

impl Envelope {
    pub fn new(reads: Vec<Read>, writes: Vec<Write>) -> Envelope {
        Envelope { format: FORMAT, until: None, define: BTreeMap::new(), finish: Vec::new(), reads, writes }
    }

    /// A schema transaction recording these model definitions.
    pub fn define(define: BTreeMap<TableId, ModelDef>) -> Envelope {
        let format = if has_at_most(&define) { NEWEST_FORMAT } else { FORMAT };
        Envelope { format, until: None, define, finish: Vec::new(), reads: Vec::new(), writes: Vec::new() }
    }

    /// A schema transaction finishing these models' migrations.
    pub fn finish(models: Vec<TableId>) -> Envelope {
        Envelope { format: FORMAT, until: None, define: BTreeMap::new(), finish: models, reads: Vec::new(), writes: Vec::new() }
    }

    /// The transaction, counting only in slots whose time is at most `ms` (since 1970).
    pub fn until(mut self, ms: u64) -> Envelope {
        self.until = Some(ms);
        self
    }

    /// Whether it no longer counts, in a slot whose time is `time`.
    pub fn expired(&self, time: u64) -> bool {
        self.until.is_some_and(|until| time > until)
    }

    /// The transaction as applied in a slot whose time is `time`, in ms since 1970: its
    /// agreed times filled in. An error (the transaction is then `Invalid` on every node) if
    /// it names a place that has none. For tools that read transactions from the log.
    pub fn stamped(mut self, time: u64) -> Result<Envelope, String> {
        super::stamp::stamp(&mut self.writes, time)?;
        Ok(self)
    }

    /// Whether it has agreed times to fill in.
    pub(crate) fn has_stamps(&self) -> bool {
        self.writes.iter().any(|w| matches!(w, Write::Put { stamps, .. } if !stamps.is_empty()))
    }

    /// Whether this is a schema transaction.
    pub fn is_schema(&self) -> bool {
        !self.define.is_empty() || !self.finish.is_empty()
    }

    /// The JSON text for one haplak-consensus command.
    ///
    /// # Panics
    ///
    /// If a JSON value isn't JSON, which a model's encoding never gives: see
    /// [`Envelope::try_encode`], for one that byte-level code made.
    pub fn encode(&self) -> String {
        self.try_encode().expect("an envelope's JSON values are JSON")
    }

    /// As [`Envelope::encode`], or why it can't be: a JSON value that isn't JSON.
    pub fn try_encode(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|e| e.to_string())
    }

    pub fn decode(text: &str) -> Result<Envelope, DecodeError> {
        #[derive(Deserialize)]
        struct Probe {
            format: u32,
        }
        let known = OLDEST_FORMAT..=NEWEST_FORMAT;
        match serde_json::from_str::<Envelope>(text) {
            // As code that knew only format 7 would say.
            Ok(e) if e.format == 7 && e.until.is_some() => Err(DecodeError::Malformed("format 7 has no `until`".into())),
            // As code that knew only format 8 would say.
            Ok(e) if e.format <= 8 && has_at_most(&e.define) => Err(DecodeError::Malformed(format!("format {} has no `at_most`", e.format))),
            Ok(e) if known.contains(&e.format) => Ok(e),
            Ok(e) if e.format > 0 => Err(DecodeError::UnknownFormat(e.format)),
            Ok(e) => Err(DecodeError::Malformed(format!("format {} is not used", e.format))),
            Err(err) => match serde_json::from_str::<Probe>(text) {
                Ok(p) if p.format > 0 && !known.contains(&p.format) => Err(DecodeError::UnknownFormat(p.format)),
                _ => Err(DecodeError::Malformed(err.to_string())),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::key::ToKey;

    fn sample() -> Envelope {
        Envelope::new(
            vec![
                Read::Get { model: 1, key: 42u32.to_key(), version: Some(17) },
                Read::Get { model: 2, key: "ann".to_key(), version: None },
                Read::Scan { model: 1, index: Some("tag".into()), range: KeyRange::only(&7u8.to_key()), since: 20 },
                Read::Count { model: 1, of: None, seen: 3 },
                Read::Count { model: 1, of: Some(IndexKey { index: "tag".into(), key: 7u8.to_key() }), seen: 0 },
                Read::Edge { model: 1, index: None, range: KeyRange::all(), from: None, to: None, end: End::First, limit: 2, seen: vec![1u8.to_key()], keys: vec![] },
                Read::Edge {
                    model: 1,
                    index: Some("tag".into()),
                    range: KeyRange::all(),
                    from: Some((7u8.to_key(), 1u8.to_key())),
                    to: None,
                    end: End::Last,
                    limit: 1,
                    seen: vec![2u8.to_key()],
                    keys: vec![9u8.to_key()],
                },
            ],
            vec![
                Write::Put {
                    model: 1,
                    key: 42u32.to_key(),
                    value: Value::Json(r#"{"n":3,"x":1.0}"#.into()),
                    indexes: vec![IndexKey { index: "tag".into(), key: 7u8.to_key() }],
                    model_version: 2,
                    items: vec!["ab".repeat(32)],
                    stamps: Stamps { value: vec![5], keys: vec![(0, 0)] },
                    sums: BTreeMap::from([("spent".to_string(), crate::pure::amount::Amount::from(-250))]),
                },
                Write::Put { model: 3, key: 1u8.to_key(), value: Value::Postcard(vec![0, 1, 255]), indexes: vec![], model_version: 0, items: vec![], stamps: Stamps::default(), sums: Default::default() },
                Write::Remove { model: 2, key: "bob".to_key() },
            ],
        )
    }

    #[test]
    fn round_trips_and_keeps_value_bytes_exactly() {
        let e = sample();
        let text = e.encode();
        assert_eq!(Envelope::decode(&text), Ok(e));
        // `1.0` stays `1.0`: the value is written as it came, never re-serialised.
        assert!(text.contains(r#""value":{"json":{"n":3,"x":1.0}}"#), "{text}");
        assert!(text.contains(r#""postcard":"AAH/""#), "{text}");
        // And is read back as the text it was written as: spaces, escapes, key order and all.
        for json in [r#"{ "b" : 1 ,"a":"\u00e9\n" }"#, r#""a string""#, "[1,2.50,null]", "-0", "1e3"] {
            let e = Envelope::new(vec![], vec![Write::Put { model: 1, key: 1u8.to_key(), value: Value::Json(json.into()), indexes: vec![], model_version: 1, items: vec![], stamps: Stamps::default(), sums: Default::default() }]);
            let back = Envelope::decode(&e.encode()).unwrap();
            assert!(matches!(&back.writes[0], Write::Put { value: Value::Json(v), .. } if v == json), "{json}");
        }
    }

    #[test]
    fn a_json_value_that_isnt_json_cant_be_encoded() {
        let e = Envelope::new(vec![], vec![Write::Put { model: 1, key: 1u8.to_key(), value: Value::Json("{nope".into()), indexes: vec![], model_version: 1, items: vec![], stamps: Stamps::default(), sums: Default::default() }]);
        assert!(e.try_encode().unwrap_err().contains("a JSON value that isn't JSON"));
    }

    #[test]
    fn the_log_line_is_readable() {
        let e = Envelope::new(
            vec![Read::Get { model: 1, key: 42u32.to_key(), version: Some(17) }],
            vec![Write::Put { model: 1, key: 42u32.to_key(), value: Value::Json(r#"{"n":3}"#.into()), indexes: vec![], model_version: 0, items: vec![], stamps: Stamps::default(), sums: Default::default() }],
        );
        assert_eq!(
            e.encode(),
            r#"{"format":8,"reads":[{"get":{"model":1,"key":"0000002a","version":17}}],"writes":[{"put":{"model":1,"key":"0000002a","value":{"json":{"n":3}}}}]}"#
        );
        let schema = crate::pure::schema::Schema::new().model(1, "Item", 2, &[("tag", false)]);
        assert_eq!(
            Envelope::define(schema.models).encode(),
            r#"{"format":8,"define":{"1":{"name":"Item","version":2,"encoding":"json","indexes":{"tag":{"unique":false}}}}}"#
        );
    }

    #[test]
    fn other_formats_stop_the_node_and_anything_else_is_malformed() {
        assert_eq!(Envelope::decode(r#"{"format":10,"writes":[]}"#), Err(DecodeError::UnknownFormat(10)));
        assert_eq!(Envelope::decode(r#"{"format":8}"#), Ok(Envelope::new(vec![], vec![])), "an empty transaction");
        // Earlier versions' formats are refused, whatever is in them: format 6's values were
        // JSON strings.
        let six = r#"{"format":6,"writes":[{"put":{"model":1,"key":"01","value":{"json":"{\"n\":3}"}}}]}"#;
        for old in [r#"{"format":1}"#, r#"{"format":2,"writes":[]}"#, r#"{"format":5,"writes":[]}"#, r#"{"format":1,"extra":1}"#, six] {
            assert!(matches!(Envelope::decode(old), Err(DecodeError::UnknownFormat(1..=6))), "{old}");
        }
        // A newer format may have fields this code doesn't know: still "unknown", not "malformed".
        assert_eq!(Envelope::decode(r#"{"format":10,"writes":[],"new":true}"#), Err(DecodeError::UnknownFormat(10)));
        for bad in ["hello", "{}", r#"{"format":7,"writes":[],"extra":1}"#, r#"{"format":7,"until":5}"#, r#"{"format":8,"writes":[],"extra":1}"#, r#"{"format":0,"writes":[]}"#,
                    r#"{"format":7,"writes":[{"put":{"model":1,"key":"zz","value":{"json":1}}}]}"#,
                    r#"{"format":7,"writes":[{"put":{"model":1,"key":"01","value":{"json":}}}]}"#] {
            assert!(matches!(Envelope::decode(bad), Err(DecodeError::Malformed(_))), "{bad}");
        }
    }

    /// Code that knows only format 8 would call an `at_most` malformed, and go on without the
    /// models: so a definition with one says it is format 9, and that code stops. Nothing else
    /// does, so a cluster that doesn't use it can still be upgraded a node at a time.
    #[test]
    fn only_a_definition_with_an_upper_bound_is_format_9() {
        use crate::pure::schema::{Schema, SumRef};
        let mut schema = Schema::new().model(1, "Order", 1, &[]).sum(1, "refunded", None);
        let plain = Envelope::define(schema.models.clone());
        assert_eq!((plain.format, sample().format, Envelope::finish(vec![1]).format), (8, 8, 8));
        assert!(!plain.encode().contains("at_most"), "{}", plain.encode());
        schema.models.get_mut(&1).unwrap().sums.get_mut("refunded").unwrap().at_most = Some(SumRef { model: 2, sum: "paid".into() });
        let bounded = Envelope::define(schema.models);
        assert_eq!(bounded.format, 9);
        let text = bounded.encode();
        assert_eq!(Envelope::decode(&text), Ok(bounded));
        let as_eight = text.replace(r#""format":9"#, r#""format":8"#);
        assert!(matches!(Envelope::decode(&as_eight), Err(DecodeError::Malformed(why)) if why.contains("no `at_most`")));
    }

    #[test]
    fn format_7_is_still_read_and_never_expires() {
        let seven = Envelope::decode(r#"{"format":7,"writes":[{"remove":{"model":1,"key":"01"}}]}"#).unwrap();
        assert_eq!((seven.format, seven.until, seven.writes.len()), (7, None, 1));
        assert!(!seven.expired(u64::MAX));
    }

    #[test]
    fn a_transaction_expires_after_its_time() {
        let e = Envelope::new(vec![], vec![]).until(1_000);
        assert!(!e.expired(0) && !e.expired(1_000) && e.expired(1_001));
        assert_eq!(e.encode(), r#"{"format":8,"until":1000}"#);
        assert_eq!(Envelope::decode(&e.encode()), Ok(e));
    }

    #[test]
    fn ranges() {
        let k = 5u32.to_key();
        let only = KeyRange::only(&k);
        assert!(only.contains(&k) && !only.contains(&4u32.to_key()) && !only.contains(&6u32.to_key()));
        assert!(KeyRange::all().contains(&k));
        let r = KeyRange { from: Some(3u32.to_key()), to: Some(5u32.to_key()) };
        assert!(r.contains(&3u32.to_key()) && r.contains(&4u32.to_key()) && !r.contains(&k));
        // Narrowed to the pairs that start with 7, then with 255 (whose bytes end in `ff`).
        for first in [7u8, 255] {
            let p = first.to_key().0;
            let all = KeyRange::all().under(&p);
            assert!(all.contains(&(first, 0u32).to_key()) && all.contains(&(first, u32::MAX).to_key()) && !all.contains(&(first - 1, u32::MAX).to_key()));
            assert!(first == 255 || !all.contains(&(first + 1, 0u32).to_key()));
            let some = r.clone().under(&p);
            assert!(some.contains(&(first, 3u32).to_key()) && !some.contains(&(first, 5u32).to_key()) && !some.contains(&(first, 2u32).to_key()));
        }
        assert_eq!(KeyRange::all().under(&[]), KeyRange::all());
    }
}
