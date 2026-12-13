//! Blobs: files kept beside haplak-consensus's log rather than in it, because they are larger
//! than a transaction.
//!
//! A field of type [`Blob`] (or an `Option` or `Vec` of them), marked `#[blob]` in a model,
//! names a haplak-consensus **blob**: the row, and the log, hold only its commitment (a SHA-256
//! naming it) and its length, and every node keeps the content in its `blobs/` directory.
//!
//! - `db.upload(reader)` sends a file to every node (a quorum must hold it before it
//!   returns), giving a `Blob` to write into a row.
//! - `db.open_blob(&blob)` opens it, to stream; `db.read_blob_async(blob)` reads it whole.
//! - A blob no row names any more is deleted by the background sweep, on every node, once it
//!   has been so for `blobs.orphan_grace_minutes`; an upload no transaction ever wrote, after
//!   `blobs.incoming_hours`.

use haplak_consensus::{Commitment, Item};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// An uploaded file (see `Database::upload`). Serialised in its row as its commitment and
/// length.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blob {
    #[serde(with = "commitment_hex")]
    c: Commitment,
    len: u64,
    /// Uploaded by this process and not yet written: the transaction writing it names it.
    #[serde(skip)]
    new: bool,
}

impl Blob {
    pub(crate) fn uploaded(c: Commitment, len: u64) -> Blob {
        Blob { c, len, new: true }
    }

    pub fn commitment(&self) -> Commitment {
        self.c
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl fmt::Debug for Blob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Blob({}, {} bytes)", &self.c.hex()[..12], self.len)
    }
}

mod commitment_hex {
    use super::*;

    pub fn serialize<S: Serializer>(c: &Commitment, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&c.hex())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Commitment, D::Error> {
        Commitment::from_hex(&String::deserialize(d)?).ok_or_else(|| D::Error::custom("not a commitment"))
    }
}

/// A field `#[blob]` may mark: `Blob`, and `Option`s and `Vec`s of it.
pub trait BlobField {
    /// The blobs a transaction writing this field must name: new uploads.
    fn new_items(&self, out: &mut Vec<Item>);
    /// Every commitment the field names.
    fn commitments(&self, out: &mut Vec<Commitment>);
}

impl BlobField for Blob {
    fn new_items(&self, out: &mut Vec<Item>) {
        if self.new {
            out.push(Item::new(self.c));
        }
    }

    fn commitments(&self, out: &mut Vec<Commitment>) {
        out.push(self.c);
    }
}

impl<B: BlobField> BlobField for Option<B> {
    fn new_items(&self, out: &mut Vec<Item>) {
        if let Some(b) = self {
            b.new_items(out);
        }
    }

    fn commitments(&self, out: &mut Vec<Commitment>) {
        if let Some(b) = self {
            b.commitments(out);
        }
    }
}

impl<B: BlobField> BlobField for Vec<B> {
    fn new_items(&self, out: &mut Vec<Item>) {
        self.iter().for_each(|b| b.new_items(out));
    }

    fn commitments(&self, out: &mut Vec<Commitment>) {
        self.iter().for_each(|b| b.commitments(out));
    }
}
