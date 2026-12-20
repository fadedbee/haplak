//! haplak-db: a clustered, Rust-native database. Transactions are optimistic: one runs on
//! one node against a local snapshot, its reads and writes go to haplak-consensus's replicated log as
//! data, and every node validates the reads and applies the writes, or aborts, in log
//! order. So a transaction commits on every node or on none, and every node holds the same
//! contents.
//!
//! ```ignore
//! #[haplak_db::model(table_id = 1, version = 1)]
//! #[derive(Serialize, Deserialize, Clone, Debug)]
//! struct Account {
//!     #[primary_key]
//!     id: u64,
//!     #[index(unique)]
//!     email: String,
//!     balance_pence: i64,
//! }
//!
//! let db = Database::open(node, Models::new().define::<Account>()?, DbConfig::default())?;
//! let done = db.write(|tx| {
//!     let mut a: Account = tx.get(&7)?.ok_or(haplak_db::refused("no-such-account"))?;
//!     if a.balance_pence < 500 {
//!         return Err(haplak_db::refused("insufficient-funds"));   // nothing is submitted
//!     }
//!     a.balance_pence -= 500;
//!     tx.update(a)?;
//!     Ok(())
//! })?;
//! let n = db.read(Freshness::AtLeast(done.slot), |tx| tx.count::<Account>())?;
//! ```
//!
//! It has a pure [`core`] (key encoding, the envelope, transactions, the apply rules and
//! schema transactions), a redb store, the [`applier`], the typed API ([`Database::write`],
//! [`Database::read`], [`Tx`], [`Model`]), watches,
//! migrations, and blob fields ([`Blob`]: files, kept beside the log).
//! A field naming another table's row is a [`Ref<M>`] (a foreign key): stored as the key,
//! never followed to the wrong table (the compiler refuses), and checked by every node,
//! wherever it is in the row (in a `Vec` of [`macro@embedded`] structs too): a transaction that
//! would leave it naming a row that doesn't exist is refused, so [`Tx::follow`] gives the row itself, and
//! [`Tx::belonging_to`] finds the rows naming one. An [`Id<M>`] is the unchecked kind, for keys
//! from outside and references that may outlive their rows.
//! Times are typed, and say whose clock they are by: an [`AgreedTime`] is when the write holding
//! it was agreed, filled in as it commits; a [`ClusterTime`] is by the cluster's clocks
//! ([`Database::now`]), for when something should happen; an [`ExternalTime`] is by someone
//! else's. (This node's own, [`LocalTime`], can't be stored, and neither can an integer named
//! like a time.) A `ClusterTime` field marked `#[deadline]` has its row handed to a function
//! once the time passes ([`Database::on_deadline`]).
//! Each model also describes its fields ([`Model::fields`], [`FieldsDef`]), and its recorded
//! definition carries a fingerprint of them, for tools such as haplak-export, which reach
//! rows without knowing their types through [`Models`] ([`ModelCodec`], [`Models::upgrade`]).

/// What a node says when it finds data an earlier, incompatible version wrote.
pub const STARTS_AFRESH: &str = "it was written by an earlier version of haplak, which this one can't read: stop every node, delete every node's data (its log and its database), and start again";

// So that `#[haplak_db::model]`'s `::haplak_db::` paths work inside this crate too.
extern crate self as haplak_db;

pub mod applier;
pub mod dump;
pub mod file;
pub mod console;
pub mod core;
mod database;
mod deadline;
mod id;
mod local_time;
mod reference;
mod model;
mod blob;
pub mod store_redb;
mod sequence;
mod tx;
pub mod verify;
pub mod watch;

pub use crate::applier::Applied;
pub use crate::core::apply::{apply, apply_command, skip, Halt, Outcome};
pub use crate::core::envelope::{EntryRange, Envelope, IndexKey, KeyRange, Stamps, TableId, Read, Value, Write};
pub use crate::core::key::{Key, ToKey};
pub use crate::core::amount::{Amount, IntType};
pub use crate::core::schema::{Encoding, OnDelete, Reference, Schema, SumDef};
pub use crate::core::txn::{RowView, RawTx, RawTxError};
pub use crate::database::{refused, Committed, Database, DbConfig, Error, Freshness, Migrated, DEFAULT_CACHE_BYTES, DEFAULT_COMPACT_EVERY_BYTES, MAX_COMMAND_BYTES, BLOB_WAIT};
pub use crate::deadline::{FailingDeadline, Held as DeadlinesHeld};
pub use crate::core::fields::{Describe, FieldDef, FieldsDef, IndexInfo, Shape, TimeSource};
pub use crate::core::time::{AgreedTime, ClusterTime, Date, ExternalTime, NotADate};
pub use crate::local_time::LocalTime;
pub use crate::id::Id;
pub use crate::reference::{probe as reference_probe, Follow, RefDef, RefTarget, References, Ref};
pub use crate::model::{decode, encode, Index, IndexOn, Model, ModelCodec, Models, Narrowed, Only, Sum};
pub use crate::blob::{Blob, BlobField};
pub use crate::store_redb::RedbSnapshot;
pub use crate::sequence::Sequence;
pub use crate::tx::Tx;
pub use crate::verify::{FileState, Verified, verify};
pub use crate::watch::{Event, Watch, WATCH_CAPACITY};
pub use haplak_db_macros::{embedded, model};
pub use haplak_message::Message;
/// haplak-consensus, for `#[haplak_db::model]`'s generated code (blobs) and for apps that
/// start their own nodes.
pub use haplak_consensus;

/// For tests (the `testing` feature).
#[cfg(feature = "testing")]
pub mod testing {
    pub use crate::core::time::agreed_time;
    pub use crate::deadline::run_deadlines;
}
