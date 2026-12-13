//! The transaction envelope: what one haplak-consensus command carries.
//!
//! An envelope lists the reads a transaction made (with what it saw) and the writes it
//! wants, as data. Every node validates the reads against its own state at the command's
//! log position and applies the writes or aborts, so no application code runs during apply.
//!
//! It is JSON, so haplak-consensus's log (`log/*.jsonl`) stays readable:
//!
//! ```json
//! {"format":1,
//!  "reads":[{"get":{"model":1,"key":"0000002a","version":17}}],
//!  "writes":[{"put":{"model":1,"key":"0000002a","value":{"json":"{\"n\":3}"},
//!                    "indexes":[{"index":"tag","key":"07"}]}}]}
//! ```
//!
//! A value travels as its exact bytes (a JSON model's as a JSON *string*, a postcard
//! model's as base64), and is stored as it came: parsing and serialising it again could
//! give different bytes on nodes with different serde_json versions or features.
//!
//! Pure: no IO, clocks or threads.

use super::key::Key;
use super::schema::ModelDef;
use base64::Engine;
use std::collections::BTreeMap;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The envelope format this code writes and applies. The rules for validating and
/// applying are a protocol: a node meeting a newer format stops rather than guess.
/// Format 2 added each write's blobs ([`Write::Put`]'s `items`); format 1 is still
/// applied (its writes declare none).
pub const FORMAT: u32 = 2;

/// A model's id: unique within a database.
pub type TableId = u32;

/// A row's value, as the bytes its model's encoding produced.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
    /// A JSON model's value: the JSON text, exactly as serialised.
    Json(String),
    /// A postcard model's value, base64 in the envelope.
    Postcard(#[serde(with = "b64")] Vec<u8>),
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

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        STANDARD.decode(s).map_err(serde::de::Error::custom)
    }
}

/// A half-open range of keys, `from` (inclusive) to `to` (exclusive); `None` is unbounded.
/// Keys are prefix-free, so the range up to and including `k` ends at `k` followed by `00`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

    pub fn contains(&self, k: &Key) -> bool {
        self.from.as_ref().is_none_or(|f| k >= f) && self.to.as_ref().is_none_or(|t| k < t)
    }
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
        /// items rows still reference (format 2).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        items: Vec<String>,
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
    /// A format newer than this code: the node must stop, not guess.
    UnknownFormat(u32),
    /// Not an envelope this code would write: rejected, the same on every node.
    Malformed(String),
}

impl Envelope {
    pub fn new(reads: Vec<Read>, writes: Vec<Write>) -> Envelope {
        Envelope { format: FORMAT, define: BTreeMap::new(), finish: Vec::new(), reads, writes }
    }

    /// A schema transaction recording these model definitions.
    pub fn define(define: BTreeMap<TableId, ModelDef>) -> Envelope {
        Envelope { format: FORMAT, define, finish: Vec::new(), reads: Vec::new(), writes: Vec::new() }
    }

    /// A schema transaction finishing these models' migrations.
    pub fn finish(models: Vec<TableId>) -> Envelope {
        Envelope { format: FORMAT, define: BTreeMap::new(), finish: models, reads: Vec::new(), writes: Vec::new() }
    }

    /// Whether this is a schema transaction.
    pub fn is_schema(&self) -> bool {
        !self.define.is_empty() || !self.finish.is_empty()
    }

    /// The JSON text for one haplak-consensus command.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("an envelope always serialises")
    }

    pub fn decode(text: &str) -> Result<Envelope, DecodeError> {
        #[derive(Deserialize)]
        struct Probe {
            format: u32,
        }
        match serde_json::from_str::<Envelope>(text) {
            Ok(e) if e.format == FORMAT || e.format == 1 => Ok(e),
            Ok(e) if e.format > FORMAT => Err(DecodeError::UnknownFormat(e.format)),
            Ok(e) => Err(DecodeError::Malformed(format!("format {} is not used", e.format))),
            Err(err) => match serde_json::from_str::<Probe>(text) {
                Ok(p) if p.format > FORMAT => Err(DecodeError::UnknownFormat(p.format)),
                _ => Err(DecodeError::Malformed(err.to_string())),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::key::ToKey;

    fn sample() -> Envelope {
        Envelope::new(
            vec![
                Read::Get { model: 1, key: 42u32.to_key(), version: Some(17) },
                Read::Get { model: 2, key: "ann".to_key(), version: None },
                Read::Scan { model: 1, index: Some("tag".into()), range: KeyRange::only(&7u8.to_key()), since: 20 },
            ],
            vec![
                Write::Put {
                    model: 1,
                    key: 42u32.to_key(),
                    value: Value::Json(r#"{"n":3,"x":1.0}"#.into()),
                    indexes: vec![IndexKey { index: "tag".into(), key: 7u8.to_key() }],
                    model_version: 2,
                    items: vec!["ab".repeat(32)],
                },
                Write::Put { model: 3, key: 1u8.to_key(), value: Value::Postcard(vec![0, 1, 255]), indexes: vec![], model_version: 0, items: vec![] },
                Write::Remove { model: 2, key: "bob".to_key() },
            ],
        )
    }

    #[test]
    fn round_trips_and_keeps_value_bytes_exactly() {
        let e = sample();
        let text = e.encode();
        assert_eq!(Envelope::decode(&text), Ok(e));
        // `1.0` stays `1.0`: the value is a string, never re-serialised.
        assert!(text.contains(r#"{\"n\":3,\"x\":1.0}"#), "{text}");
        assert!(text.contains(r#""postcard":"AAH/""#), "{text}");
    }

    #[test]
    fn the_log_line_is_readable() {
        let e = Envelope::new(
            vec![Read::Get { model: 1, key: 42u32.to_key(), version: Some(17) }],
            vec![Write::Put { model: 1, key: 42u32.to_key(), value: Value::Json(r#"{"n":3}"#.into()), indexes: vec![], model_version: 0, items: vec![] }],
        );
        assert_eq!(
            e.encode(),
            r#"{"format":2,"reads":[{"get":{"model":1,"key":"0000002a","version":17}}],"writes":[{"put":{"model":1,"key":"0000002a","value":{"json":"{\"n\":3}"}}}]}"#
        );
        let schema = crate::core::schema::Schema::new().model(1, "Item", 2, &[("tag", false)]);
        assert_eq!(
            Envelope::define(schema.models).encode(),
            r#"{"format":2,"define":{"1":{"name":"Item","version":2,"encoding":"json","indexes":{"tag":{"unique":false}}}}}"#
        );
    }

    #[test]
    fn newer_formats_stop_the_node_and_anything_else_is_malformed() {
        assert_eq!(Envelope::decode(r#"{"format":3,"writes":[]}"#), Err(DecodeError::UnknownFormat(3)));
        assert_eq!(Envelope::decode(r#"{"format":2}"#), Ok(Envelope::new(vec![], vec![])), "an empty transaction");
        // Format 1 (writes declare no blobs) is still applied.
        assert_eq!(Envelope::decode(r#"{"format":1}"#).map(|e| e.format), Ok(1));
        // A newer format may have fields this code doesn't know: still "unknown", not "malformed".
        assert_eq!(Envelope::decode(r#"{"format":9,"writes":[],"new":true}"#), Err(DecodeError::UnknownFormat(9)));
        for bad in ["hello", "{}", r#"{"format":1,"writes":[],"extra":1}"#, r#"{"format":0,"writes":[]}"#,
                    r#"{"format":1,"writes":[{"put":{"model":1,"key":"zz","value":{"json":"1"}}}]}"#] {
            assert!(matches!(Envelope::decode(bad), Err(DecodeError::Malformed(_))), "{bad}");
        }
    }

    #[test]
    fn ranges() {
        let k = 5u32.to_key();
        let only = KeyRange::only(&k);
        assert!(only.contains(&k) && !only.contains(&4u32.to_key()) && !only.contains(&6u32.to_key()));
        assert!(KeyRange::all().contains(&k));
        let r = KeyRange { from: Some(3u32.to_key()), to: Some(5u32.to_key()) };
        assert!(r.contains(&3u32.to_key()) && r.contains(&4u32.to_key()) && !r.contains(&k));
    }
}
