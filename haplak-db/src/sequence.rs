//! Serial keys' counters: one [`Sequence`] row per serial model, read and bumped in the
//! transaction that numbers a new row (see [`crate::Tx::insert_serial`]).
//!
//! A counter, not PostgreSQL's `nextval()`: a transaction runs against a snapshot, so
//! nothing can hand out a number cluster-wide outside the log. Two inserts into one table
//! at once read the same counter, so one conflicts and runs again; in return the numbers
//! have no gaps (only a committed transaction's bump counts) and are never reused.

use serde::{Deserialize, Serialize};

/// The next id of one serial model. No row yet means "after the largest key".
#[crate::model(table_id = 65_500, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Sequence {
    /// The serial model's id.
    #[primary_key]
    pub model: u32,
    /// The id the next new row gets.
    pub next: u64,
}
