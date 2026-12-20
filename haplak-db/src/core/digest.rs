//! Two hashes that show whether nodes' databases are the same.
//!
//! - **The rolling digest** ([`roll`]): after each slot, the SHA-256 of the previous digest,
//!   the slot and its agreed time, and each command's global index and outcome (with, for a committed one, the
//!   hash of the transaction it applied). The applier publishes its first 8 bytes through
//!   haplak-consensus's state digests every [`DIGEST_EVERY`] slots; every frame carries them, so a
//!   node whose applying diverged is outvoted by a quorum, and stops.
//! - **The full-state hash** ([`state_hash`]): the SHA-256 of everything a snapshot holds
//!   (the schema, the applied position, every row and every index entry, in key order).
//!   `haplak-db verify` prints it: two databases at the same position must agree. It catches
//!   what the rolling digest cannot, such as a damaged file.
//!
//! Pure: no IO, clocks or threads.

use super::apply::Outcome;
use super::envelope::KeyRange;
use super::rowcodec;
use super::store::Snapshot;
use haplak_consensus::core::mac::sha256;

/// Publish the rolling digest every this many slots.
pub const DIGEST_EVERY: u64 = 16;

/// What became of one command, for the rolling digest.
pub enum Applied<'a> {
    /// haplak-consensus flagged it a repeat: not applied.
    Duplicate,
    /// Applied, with this outcome, from this command text.
    Done(&'a Outcome, &'a str),
}

/// The rolling digest after `slot`, agreed at `time` (which rows hold), whose commands (from global index `index`) went as
/// `commands` says.
pub fn roll(prev: &[u8; 32], slot: u64, time: u64, index: u64, commands: &[Applied]) -> [u8; 32] {
    let mut bytes = Vec::with_capacity(64 + commands.len() * 48);
    bytes.extend_from_slice(prev);
    bytes.extend_from_slice(&slot.to_be_bytes());
    bytes.extend_from_slice(&time.to_be_bytes());
    for (k, c) in commands.iter().enumerate() {
        bytes.extend_from_slice(&(index + k as u64).to_be_bytes());
        match c {
            Applied::Duplicate => bytes.push(0),
            Applied::Done(outcome, text) => {
                bytes.push(1);
                bytes.extend_from_slice(&sha256(serde_json::to_string(outcome).expect("an outcome serialises").as_bytes()));
                if **outcome == Outcome::Committed {
                    bytes.extend_from_slice(&sha256(text.as_bytes()));
                }
            }
        }
    }
    sha256(&bytes)
}

/// The first 8 bytes of a digest, as haplak-consensus's state digests carry it.
pub fn short(d: &[u8; 32]) -> u64 {
    u64::from_be_bytes(d[..8].try_into().expect("8 bytes"))
}

/// The SHA-256 of everything `s` holds, in a fixed order.
pub fn state_hash<S: Snapshot>(s: &S) -> [u8; 32] {
    let mut bytes = Vec::new();
    let mut field = |b: &[u8]| {
        bytes.extend_from_slice(&(b.len() as u64).to_be_bytes());
        bytes.extend_from_slice(b);
    };
    let schema = s.schema();
    field(serde_json::to_string(&schema).expect("a schema serialises").as_bytes());
    field(&s.applied_index().to_be_bytes());
    for (model, def) in &schema.models {
        field(&model.to_be_bytes());
        for (k, row) in s.scan(*model, &KeyRange::all()) {
            field(k.as_bytes());
            field(&rowcodec::encode(&row));
        }
        for index in def.indexes.keys() {
            field(index.as_bytes());
            for (sk, pk) in s.index_scan(*model, index, &KeyRange::all()) {
                field(sk.as_bytes());
                field(pk.as_bytes());
            }
        }
    }
    sha256(&bytes)
}

/// A digest as lower-case hex.
pub fn hex(d: &[u8; 32]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::apply::apply;
    use crate::core::envelope::{Envelope, Value, Write};
    use crate::core::key::ToKey;
    use crate::core::memstore::MemStore;
    use crate::core::schema::Schema;

    fn put(k: u32, v: &str) -> Envelope {
        Envelope::new(vec![], vec![Write::Put { model: 1, key: k.to_key(), value: Value::Json(v.into()), indexes: vec![], model_version: 0, items: vec![], stamps: Default::default(), sums: Default::default() }])
    }

    #[test]
    fn the_state_hash_sees_every_difference() {
        let sc = Schema::new().model(1, "Item", 1, &[]);
        let (mut a, mut b) = (MemStore::with_schema(&sc), MemStore::with_schema(&sc));
        assert_eq!(state_hash(&a), state_hash(&b));
        apply(&mut a, 0, 0, &put(1, "1"));
        apply(&mut b, 0, 0, &put(1, "1"));
        assert_eq!(state_hash(&a), state_hash(&b));
        apply(&mut b, 1, 0, &put(1, "2"));
        assert_ne!(state_hash(&a), state_hash(&b), "a value");
        apply(&mut a, 1, 0, &put(1, "2"));
        assert_eq!(state_hash(&a), state_hash(&b));
        let mut c = a.clone();
        crate::core::apply::skip(&mut c, 2);
        assert_ne!(state_hash(&a), state_hash(&c), "the position");
    }

    #[test]
    fn the_rolling_digest_follows_outcomes_and_transactions() {
        let z = [0u8; 32];
        let ok = Outcome::Committed;
        let d1 = roll(&z, 0, 5, 0, &[Applied::Done(&ok, "a")]);
        assert_eq!(d1, roll(&z, 0, 5, 0, &[Applied::Done(&ok, "a")]));
        assert_ne!(d1, roll(&z, 0, 5, 0, &[Applied::Done(&ok, "b")]), "another transaction");
        let invalid = Outcome::Invalid { reason: "x".into() };
        assert_ne!(d1, roll(&z, 0, 5, 0, &[Applied::Done(&invalid, "a")]), "another outcome");
        assert_ne!(d1, roll(&z, 0, 5, 0, &[Applied::Duplicate]));
        assert_ne!(d1, roll(&z, 1, 5, 0, &[Applied::Done(&ok, "a")]), "another slot");
        assert_ne!(d1, roll(&z, 0, 7, 0, &[Applied::Done(&ok, "a")]), "another time");
        assert_ne!(roll(&d1, 1, 5, 1, &[]), roll(&z, 1, 5, 1, &[]), "it chains");
    }
}
