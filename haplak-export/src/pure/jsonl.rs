//! The JSON Lines format: a header line, then one line per row (a snapshot) or per change (a
//! change export), then a trailer whose SHA-256 covers every line before it.
//!
//! ```text
//! {"haplak_export":1,"kind":"snapshot","cluster":"c","slot":250000,"time":"2026-12-05T10:00:00.000000Z","models":{"Account":{..}}}
//! {"model":"Account","version":3,"key":7,"value":{"id":7,"email":"ann@example.org"}}
//! {"end":true,"rows":1,"next":250000,"sha256":".."}
//! ```
//!
//! A value is as serde writes it, but for `u128` and `i128`: they are strings of digits,
//! whatever their size, as many readers (JavaScript's `JSON.parse`, for one) round a large
//! number without saying so. An import reads either.
//!
//! Pure: no IO, clocks or threads.

use haplak_db::{Encoding, FieldsDef, OnDelete};
use serde::{Deserialize, Serialize};
use serde_json::Value as J;
use std::collections::BTreeMap;

/// The format's version.
pub const FORMAT: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Snapshot,
    Changes,
}

/// One exported model, as the export's header describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelHeader {
    pub id: u32,
    /// The SQL table's name.
    pub table: String,
    pub version: u32,
    pub encoding: Encoding,
    pub fields_hash: String,
    pub fields: FieldsDef,
    /// Secondary indexes: name to whether it is unique.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub indexes: BTreeMap<String, bool>,
    /// Checked references, by index name: `{"customer":{"model":"User","on_delete":"set_null"}}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub references: BTreeMap<String, ReferenceHeader>,
}

/// A checked reference, as the header describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceHeader {
    /// The model it refers to, by name.
    pub model: String,
    pub on_delete: OnDelete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub haplak_export: u32,
    pub kind: Kind,
    pub cluster: String,
    /// The first slot a change export covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// The export reflects every slot below this one.
    pub slot: u64,
    /// The effective time of slot `slot - 1` (RFC 3339, UTC).
    pub time: String,
    /// A backup (`--backup`): fields marked `#[export(skip)]` or `#[secret]` are
    /// included, and blobs are copied beside it, so `import` can restore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub backup: bool,
    /// For a change export: each model's version when it starts (it ends in `models`').
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub from_versions: BTreeMap<String, u32>,
    /// By model name.
    pub models: BTreeMap<String, ModelHeader>,
}

/// A row of a snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub model: String,
    pub version: u32,
    pub key: J,
    /// The value, in the current version, as serde writes it.
    pub value: J,
    /// A postcard row's stored bytes, base64 (when stored in the current version).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b64: Option<String>,
}

/// One change, in log order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    Put {
        slot: u64,
        time: String,
        model: String,
        version: u32,
        key: J,
        value: J,
    },
    Delete {
        slot: u64,
        time: String,
        model: String,
        key: J,
    },
    /// A new version that changes only secondary indexes.
    Index {
        slot: u64,
        time: String,
        model: String,
        version: u32,
        /// Index name to whether it is unique.
        create: BTreeMap<String, bool>,
        drop: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trailer {
    pub end: bool,
    /// Rows (a snapshot) or changes (a change export) written.
    pub rows: u64,
    /// The next slot to export changes from.
    pub next: u64,
    /// SHA-256 (hex) of every byte before this line.
    pub sha256: String,
}

/// One line of an export, as `import` reads it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Line {
    Header(Header),
    Trailer(Trailer),
    Row(Row),
}

/// A line's JSON, with its newline.
pub fn line<T: Serialize>(v: &T) -> String {
    let mut s = serde_json::to_string(v).expect("an export line always serialises");
    s.push('\n');
    s
}
