//! The database handle: a redb file kept in step with haplak-consensus's log by the applier, and the
//! typed API on it (`read`, `write`, `Freshness`).

use crate::applier::{stored_outcome, Applied, Applier, DumpSource, Shared};
use crate::pure::apply::Outcome;
use crate::pure::envelope::{Envelope, KeyRange, TableId, Read, Write, OLDEST_FORMAT};
use crate::pure::key::Key;
use crate::pure::schema::{ModelDef, OnDelete, Schema};
use crate::pure::store::Snapshot;
use crate::pure::time::{AgreedTime, ClusterTime};
use crate::pure::upgrade::{rows_to_upgrade, Formats, Inventory};
use crate::model::Models;
use crate::store_redb::{RedbSnapshot, RedbStore, ABORTED_FROM, DB_FORMAT, FORMAT_KEY, LAST_TIME, LOG_FORMAT_KEY, NEXT_INDEX, NEXT_SLOT};
use crate::pure::key::ToKey;
use crate::model::{IndexOn, Model};
use crate::blob::Blob;
use crate::deadline::Deadlines;
use crate::tx::Tx;
use crate::watch::{Filter, Watch};
use haplak_message::Message;
use haplak_consensus::NodeHandle;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long [`Database::open_blob`] waits for a blob a row names that this node is still
/// fetching.
pub const BLOB_WAIT: Duration = Duration::from_secs(2);

/// The largest command haplak-consensus accepts (`MAX_COMMAND_BYTES`: text and key together).
pub const MAX_COMMAND_BYTES: usize = 1 << 20;

/// How to open a database: JSON in an app's config file, and the same struct as clap
/// arguments (with the `cli` feature).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(default, deny_unknown_fields)]
pub struct DbConfig {
    /// The database file.
    #[cfg_attr(feature = "cli", arg(long = "db-path", default_value = "db.redb"))]
    pub path: PathBuf,
    /// At most this long, in ms, between durable redb commits. Commits in between are
    /// cheaper, and after a crash are replayed from haplak-consensus's log.
    #[cfg_attr(feature = "cli", arg(long = "db-durable-every-ms", default_value_t = 1_000))]
    pub durable_every_ms: u64,
    /// How long, in ms, a write may take (including its retries). It isn't saved if it's
    /// decided later, and if no answer has come by then its outcome is reported as unknown.
    #[cfg_attr(feature = "cli", arg(long = "db-write-timeout-ms", default_value_t = 5_000))]
    pub write_timeout_ms: u64,
    /// How many times a write is run again after a conflict before it gives up.
    #[cfg_attr(feature = "cli", arg(long = "db-max-retries", default_value_t = 5))]
    pub max_retries: u32,
    /// How long, in ms, opening may wait to catch up and to record the schema (which needs
    /// a quorum). While catching up, it limits the time without progress: a snapshot that
    /// keeps arriving, however large, never runs out of time.
    #[cfg_attr(feature = "cli", arg(long = "db-open-timeout-ms", default_value_t = 30_000))]
    pub open_timeout_ms: u64,
    /// Lets haplak-consensus drop the log before the database's state after this many slots (once
    /// that state is durable and a quorum of nodes agree on it), keeping the tail that
    /// haplak-consensus's `compaction` configuration sets; 0 compacts by bytes only (and with
    /// `compact_every_bytes` 0 too, never). A node that falls further behind is sent a
    /// snapshot of a peer's database instead.
    #[cfg_attr(feature = "cli", arg(long = "db-compact-every-slots", default_value_t = 100_000))]
    pub compact_every_slots: u64,
    /// Also compacts once the log on disk has grown by this many bytes since the last
    /// compaction (whichever comes first), so large commands (a bulk load) never build up
    /// a huge log; 0 never compacts by bytes.
    #[cfg_attr(feature = "cli", arg(long = "db-compact-every-bytes", default_value_t = DEFAULT_COMPACT_EVERY_BYTES))]
    pub compact_every_bytes: u64,
    /// And at least this often, in minutes, even when little has changed: with
    /// haplak-consensus's `keep_max_minutes`, so a value deleted (written over, or its row
    /// removed) leaves every node's log within a known time; 0 never compacts by time.
    #[cfg_attr(feature = "cli", arg(long = "db-compact-every-minutes", default_value_t = DEFAULT_COMPACT_EVERY_MINUTES))]
    pub compact_every_minutes: u64,
    /// redb's page cache, in bytes. The default (1 GiB, redb's own) suits development and
    /// small databases; a large one wants most of the machine's memory (150 GB of 256, say),
    /// so the upper levels of every B-tree stay cached.
    #[cfg_attr(feature = "cli", arg(long = "db-cache-bytes", default_value_t = DEFAULT_CACHE_BYTES))]
    pub cache_bytes: u64,
}

/// [`DbConfig::compact_every_bytes`]'s default: 4 GiB.
pub const DEFAULT_COMPACT_EVERY_BYTES: u64 = 4 << 30;
/// [`DbConfig::compact_every_minutes`]'s default: an hour.
pub const DEFAULT_COMPACT_EVERY_MINUTES: u64 = 60;
/// [`DbConfig::cache_bytes`]'s default: 1 GiB, as redb's.
pub const DEFAULT_CACHE_BYTES: u64 = 1 << 30;

impl Default for DbConfig {
    fn default() -> Self {
        DbConfig {
            path: "db.redb".into(),
            durable_every_ms: 1_000,
            write_timeout_ms: 5_000,
            max_retries: 5,
            open_timeout_ms: 30_000,
            compact_every_slots: 100_000,
            compact_every_bytes: DEFAULT_COMPACT_EVERY_BYTES,
            compact_every_minutes: DEFAULT_COMPACT_EVERY_MINUTES,
            cache_bytes: DEFAULT_CACHE_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The closure refused (see [`refused`]); nothing was submitted.
    Refused(Message),
    /// `insert` found a row with that key.
    AlreadyExists { model: String },
    /// `update` or `delete` found no row with that key.
    NotFound { model: String },
    /// A unique index was already taken, at the transaction's position in the log.
    UniqueViolation { model: String, index: String },
    /// A row of `model` would refer, through its checked reference `index`, to a row of
    /// `references` that doesn't exist.
    ForeignKeyViolation { model: String, index: String, references: String },
    /// A row of `model` can't be deleted: `count` rows of `by` refer to it, through a
    /// reference with `on_delete = "restrict"`.
    Referenced { model: String, by: String, count: usize },
    /// The transaction conflicted `max_retries + 1` times; `read` is the last read that
    /// failed. (PostgreSQL calls this a `serialization_failure`, SQLSTATE 40001.)
    Conflict { read: Box<Read> },
    /// Too few of the cluster's nodes can be reached, so the write couldn't be decided.
    /// **Nothing was saved,** nor will be: try again later.
    NoMajority,
    /// The write was sent, but no answer came in time, as when the majority is lost just then:
    /// **it may have been saved, or not,** and nobody can tell until the majority is back.
    /// Then what is there is what was saved: look, before trying again. It is settled by then,
    /// as a write is only saved if it's decided within its time ([`Database::write`]).
    ///
    /// It's the only error of `write` that leaves this open: any other means that nothing was
    /// saved. (`key` is the command's, for [`Database::outcome`]: most apps don't need it.)
    OutcomeUnknown { key: String },
    /// A model this database was not opened with.
    UnknownModel { model: String },
    /// Two models with one id.
    TableIdClash { id: TableId, names: (String, String) },
    /// A [`crate::Ref`] names a row that doesn't exist: only while its check is still being
    /// turned on (its index building), or through a bug.
    Unresolved { model: String, key: String },
    /// `tx.belonging_to::<B>(&row)` needs `B` to refer to the row's model through exactly one
    /// field: `fields` are those it found.
    AmbiguousReference { model: String, to: String, fields: Vec<String> },
    /// A model refers (an `Id<M>` field) to a model the database isn't opened with.
    UndefinedReference { model: String, references: String },
    /// The log records a different definition of this model, at the same version.
    SchemaMismatch { model: String },
    /// The database has rows of an older version of this model, and the code doesn't say how
    /// to read them ([`Models::upgrade`], [`Models::reads_older`]).
    NoUpgrade { model: String, from: u32, to: u32 },
    /// A write inside `read`.
    ReadOnly,
    /// A query on a secondary index that a migration is still building.
    IndexBuilding { model: String, index: String },
    /// A read of a sum that a migration is still building.
    SumBuilding { model: String, sum: String },
    /// A write would have taken a total of sum `sum` of `model` past what its type holds (a
    /// `u16` total of `u8`s, say, past 65,535): nothing was written.
    SumOverflow { model: String, sum: String },
    /// A write would have left a row of `model` with less `field` than its bound, sum `sum` of
    /// `by`, for it (`#[at_least(..)]`): a product's `stock` below what its basket lines hold,
    /// `short_by` too few. Nothing was written. Like a closure's refusal, it is looked at
    /// again on a fresh snapshot before it is returned.
    BelowSum { model: String, field: String, by: String, sum: String, short_by: String },
    /// A write would have left a row of `model` with more `field` than its bound, sum `sum` of
    /// `by`, for it (`#[at_most(..)]`): an order's `refunded` above what its payments add up to,
    /// `over_by` too many. Nothing was written. It is looked at again as `BelowSum` is.
    // (`over_by` isn't a `String`, so that an `Error` stays under the 128 bytes at which Clippy
    // warns about every function that returns one, in every app: see the test.)
    AboveSum { model: String, field: String, by: String, sum: String, over_by: Box<str> },
    Encode(String),
    Decode(String),
    /// The transaction was rejected as invalid (a bug, or a model unknown to the log).
    Invalid(String),
    /// redb failed.
    Storage(String),
    /// The database file is of another format.
    Format(u64),
    /// The log is in another format.
    LogFormat(u64),
    /// The haplak-consensus node refused the command, or has stopped.
    Node(String),
    /// The encoded transaction is larger than one haplak-consensus command allows.
    TooLarge(usize),
    /// The applier stopped, and why.
    Stopped(String),
    /// A blob a row names is not held by this node (it is still being fetched, or a crash
    /// lost it); its commitment, as hex.
    BlobMissing(String),
}

/// A refusal from a transaction's closure, with a catalogue key for the message a user sees:
/// `return Err(haplak_db::refused("insufficient-funds"))`.
pub fn refused(key: &'static str) -> Error {
    Error::Refused(Message::new(key))
}

impl Error {
    /// Whether this error is a refusal that a stale snapshot could have caused, so `write`
    /// checks it once more on a linearisable one before reporting it.
    fn is_refusal(&self) -> bool {
        matches!(self, Error::Refused(_) | Error::AlreadyExists { .. } | Error::NotFound { .. } | Error::ForeignKeyViolation { .. } | Error::Referenced { .. } | Error::BelowSum { .. } | Error::AboveSum { .. })
    }

    /// The message for a user, for the errors a user's action can cause: `haplak-db-foreign-key-violation`,
    /// `haplak-db-referenced`, `haplak-db-below-sum` and `haplak-db-above-sum`, in haplak's catalogue.
    pub fn message(&self) -> Option<Message> {
        match self {
            Error::Refused(m) => Some(m.clone()),
            Error::ForeignKeyViolation { references, .. } => Some(Message::new("haplak-db-foreign-key-violation").arg("model", references.clone())),
            Error::Referenced { by, count, .. } => Some(Message::new("haplak-db-referenced").arg("model", by.clone()).arg("count", *count as i64)),
            Error::BelowSum { short_by, .. } => Some(Message::new("haplak-db-below-sum").arg("short", short_by.parse::<i64>().unwrap_or(i64::MAX))),
            Error::AboveSum { over_by, .. } => Some(Message::new("haplak-db-above-sum").arg("over", over_by.parse::<i64>().unwrap_or(i64::MAX))),
            _ => None,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Refused(m) => write!(f, "refused: {m}"),
            Error::AlreadyExists { model } => write!(f, "{model}: a row with that key exists"),
            Error::NotFound { model } => write!(f, "{model}: no row with that key"),
            Error::UniqueViolation { model, index } => write!(f, "{model}: that {index} is taken"),
            Error::ForeignKeyViolation { model, index, references } => write!(f, "{model}'s {index} names a {references} that doesn't exist"),
            Error::Referenced { model, by, count } => write!(f, "{model}: {count} {by} rows refer to it"),
            Error::Conflict { read } => write!(f, "too many conflicts (last: {read:?})"),
            Error::NoMajority => write!(f, "too few of the cluster's nodes can be reached: nothing was saved"),
            Error::OutcomeUnknown { key } => write!(f, "no answer in time, so it isn't known whether this was saved ({key})"),
            Error::UnknownModel { model } => write!(f, "{model} is not one of this database's models"),
            Error::TableIdClash { id, names } => write!(f, "models {} and {} both have id {id}", names.0, names.1),
            Error::Unresolved { model, key } => write!(f, "a Ref names {model} {key}, which doesn't exist"),
            Error::AmbiguousReference { model, to, fields } if fields.is_empty() => write!(f, "{model} has no Ref to {to}"),
            Error::AmbiguousReference { model, to, fields } => write!(f, "{model} refers to {to} through {}: use all_by with the one you mean", fields.join(" and ")),
            Error::UndefinedReference { model, references } => write!(f, "{model} refers to {references}, which isn't one of this database's models"),
            Error::SchemaMismatch { model } => write!(f, "{model} is defined differently in the log, at the same version"),
            Error::NoUpgrade { model, from, to } => f.write_str(&crate::pure::upgrade::no_upgrade(model, *from, *to)),
            Error::ReadOnly => write!(f, "a read cannot write"),
            Error::IndexBuilding { model, index } => write!(f, "{model}'s index {index} is still being built: migrate {model}"),
            Error::SumBuilding { model, sum } => write!(f, "{model}'s sum {sum} is still being built: migrate {model}"),
            Error::SumOverflow { model, sum } => write!(f, "{model}'s sum {sum} would have a total its type can't hold"),
            Error::BelowSum { model, field, by, sum, short_by } => write!(f, "{model}'s {field} would be {short_by} below {by}'s {sum}"),
            Error::AboveSum { model, field, by, sum, over_by } => write!(f, "{model}'s {field} would be {over_by} above {by}'s {sum}"),
            Error::Encode(e) => write!(f, "encoding: {e}"),
            Error::Decode(e) => write!(f, "decoding: {e}"),
            Error::Invalid(e) => write!(f, "invalid transaction: {e}"),
            Error::Storage(e) => write!(f, "storage: {e}"),
            Error::Format(v) if *v < DB_FORMAT => write!(f, "the database file is format {v}: {}", crate::STARTS_AFRESH),
            Error::Format(v) => write!(f, "the database file is format {v}; this code reads format {DB_FORMAT}"),
            Error::LogFormat(v) if *v < Formats::OURS.log => write!(f, "the log is format {v}: {}", crate::STARTS_AFRESH),
            Error::LogFormat(v) => write!(f, "the log is format {v}; this code writes format {}", Formats::OURS.log),
            Error::Node(e) => write!(f, "haplak-consensus: {e}"),
            Error::TooLarge(n) => write!(f, "the transaction is {n} bytes; one command holds at most {MAX_COMMAND_BYTES}"),
            Error::Stopped(e) => write!(f, "the database has stopped: {e}"),
            Error::BlobMissing(c) => write!(f, "blob {c} is not held by this node"),
        }
    }
}

impl std::error::Error for Error {}

fn storage<E: std::fmt::Display>(e: E) -> Error {
    Error::Storage(e.to_string())
}

/// How fresh a read must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Whatever this node has applied: no waiting.
    Local,
    /// At least everything up to and including this slot (a [`Committed::slot`] token, kept
    /// in a session, so a user sees their own writes on any node).
    AtLeast(u64),
    /// Every write acknowledged anywhere before the read began (one haplak-consensus read index):
    /// a linearisable read.
    Latest,
}

/// Rows of a migrated model rewritten at most this many to a transaction (fewer if they are
/// too large for one).
const MIGRATION_BATCH: usize = 100;
/// Passes a migration makes before giving up on older rows still being written.
const MIGRATION_PASSES: u32 = 10;

/// What [`Database::migrate`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Migrated {
    /// Rows rewritten as the new version.
    pub rows: u64,
    /// Transactions they took.
    pub batches: u64,
    /// Passes over the table (more than one if older rows were written meanwhile).
    pub passes: u32,
}

/// A transaction that `write` finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Committed<T> {
    /// What the closure returned.
    pub value: T,
    /// The slot it landed in (or, if it wrote nothing, the last slot its snapshot had): a
    /// token for [`Freshness::AtLeast`].
    pub slot: u64,
    /// Its global command index, the version of every row it wrote; `None` if it wrote
    /// nothing (and so was not submitted).
    pub index: Option<u64>,
    /// When the cluster agreed it: what its rows' [`AgreedTime::on_commit`] fields hold, the
    /// same on every node. `None` if it wrote nothing.
    pub time: Option<AgreedTime>,
}

impl<T> Committed<T> {
    /// The same commit, with another value made from what the closure returned.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Committed<U> {
        Committed { value: f(self.value), slot: self.slot, index: self.index, time: self.time }
    }
}

pub struct Database {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    applier: std::sync::Mutex<Option<JoinHandle<()>>>,
    node: Option<NodeHandle>,
    config: DbConfig,
    schema: Schema,
    models: Models,
    /// The highest slot this handle's writes have landed in.
    last_committed: AtomicU64,
    deadlines: Deadlines,
}

/// A random id for a `write` call (its attempts' keys are `<id>.<n>`).
fn call_id(node: u16) -> String {
    let mut b = [0u8; 12];
    getrandom::fill(&mut b).expect("the operating system's randomness");
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{node}-{hex}")
}

impl Database {
    /// Opens (or creates) the database at `config.path`, kept in step with `node`'s log:
    /// catches up with the log as far as this node knows it, then records the models'
    /// definitions if the log lacks them. The database owns the node from now on: reach
    /// it with [`Database::node`], and [`Database::shutdown`] stops both. If opening fails,
    /// the node is shut down too.
    pub fn open(node: NodeHandle, models: impl Into<Models>, config: DbConfig) -> Result<Database, Error> {
        let models = models.into();
        if let Err(e) = models.check_references() {
            let _ = node.shutdown();
            return Err(e);
        }
        let db = match Database::start(node, models, config) {
            Ok(db) => db,
            Err(failed) => {
                let (e, node) = *failed;
                let _ = node.shutdown();
                return Err(e);
            }
        };
        let patience = Duration::from_millis(db.config.open_timeout_ms);
        let ready = db.catch_up_on_open(patience).and_then(|()| db.record_schema(Instant::now() + patience));
        match ready {
            Ok(()) => Ok(db),
            Err(e) => {
                let _ = db.shutdown();
                Err(e)
            }
        }
    }

    /// Opens the file and starts the applier; on failure, gives the node back.
    fn start(node: NodeHandle, models: Models, config: DbConfig) -> Result<Database, Box<(Error, NodeHandle)>> {
        let schema = models.schema().clone();
        let db = match crate::file::open(&config.path, config.cache_bytes).map(Arc::new).map_err(Error::Storage) {
            Ok(db) => db,
            Err(e) => return Err(Box::new((e, node))),
        };
        let (next_slot, next_index, agreed_ms) = match Database::position(&db) {
            Ok(p) => p,
            Err(e) => return Err(Box::new((e, node))),
        };
        let shared = Arc::new(Shared::new(db, next_slot, next_index, agreed_ms));
        let stop = Arc::new(AtomicBool::new(false));
        node.serve_snapshots(Arc::new(DumpSource { shared: Arc::downgrade(&shared) }));
        let applier = Applier {
            path: config.path.clone(),
            feed: node.subscribe(next_slot),
            shared: shared.clone(),
            durable_every: Duration::from_millis(config.durable_every_ms),
            compact_every_slots: config.compact_every_slots,
            compact_every_bytes: config.compact_every_bytes,
            compact_every: Duration::from_secs(config.compact_every_minutes.saturating_mul(60)),
            cache_bytes: config.cache_bytes,
            idle_digest: std::cell::Cell::new(None),
            log_base: node.status().snapshot().log_base,
            stop: stop.clone(),
            digests: node.digest_handle().ok(),
        };
        let thread = match std::thread::Builder::new().name("haplak-db applier".into()).spawn(move || applier.run()) {
            Ok(t) => t,
            Err(e) => return Err(Box::new((storage(e), node))),
        };
        Ok(Database { shared, stop, applier: std::sync::Mutex::new(Some(thread)), node: Some(node), config, schema, models, last_committed: AtomicU64::new(0), deadlines: Deadlines::default() })
    }

    /// Writes a dump of the database as this node has applied it (see
    /// [`crate::pure::dump`]), from one read transaction: applying carries on meanwhile.
    pub fn dump(&self, out: impl std::io::Write) -> Result<crate::dump::Dumped, Error> {
        crate::dump::write_dump(&*self.shared.db(), out).map_err(storage)
    }

    /// How much of the database file is free: deleted rows leave free pages, which the file
    /// keeps until `haplak-db compact-file` rewrites it (on a stopped node; see
    /// [`crate::file`]).
    pub fn file_space(&self) -> Result<crate::pure::file::Space, Error> {
        crate::file::space(&self.shared.db(), &self.config.path).map_err(Error::Storage)
    }

    /// Checks the file's format (or records it), and reads where the database is.
    fn position(db: &redb::Database) -> Result<(u64, u64, u64), Error> {
        let mut txn = db.begin_write().map_err(storage)?;
        // Durable, so with quick-repair, as every durable commit (see `applier`).
        txn.set_quick_repair(true);
        let position = {
            let store = RedbStore::new(&txn);
            match store.meta(FORMAT_KEY) {
                None => {
                    store.set_meta(FORMAT_KEY, DB_FORMAT);
                    store.set_meta(LOG_FORMAT_KEY, Formats::OURS.log);
                }
                Some(DB_FORMAT) => {}
                Some(other) => return Err(Error::Format(other)),
            }
            // The nodes this one would write to the log with must read what it writes: code too
            // old to would stop. (So an upgrade that raises the format is of every node together.)
            match store.meta(LOG_FORMAT_KEY) {
                // This code reads it, and writes its own from now on.
                Some(v) if (u64::from(OLDEST_FORMAT)..Formats::OURS.log).contains(&v) => store.set_meta(LOG_FORMAT_KEY, Formats::OURS.log),
                Some(v) if v != Formats::OURS.log => return Err(Error::LogFormat(v)),
                _ => {}
            }
            let position = (store.meta(NEXT_SLOT).unwrap_or(0), store.meta(NEXT_INDEX).unwrap_or(0), store.meta(LAST_TIME).unwrap_or(0));
            // Aborted commands are recorded from the first slot this code applies.
            if store.meta(ABORTED_FROM).is_none() {
                store.set_meta(ABORTED_FROM, position.0);
            }
            if let Some(e) = store.error() {
                return Err(Error::Storage(e));
            }
            position
        };
        txn.commit().map_err(storage)?;
        Ok(position)
    }

    /// Records the definitions the log lacks (or has at an older version). A definition the
    /// log has at the same version but differently is an error: two releases disagree.
    fn record_schema(&self, deadline: Instant) -> Result<(), Error> {
        let snap = self.snapshot()?;
        let recorded = snap.schema();
        let code = self.models.code();
        let name = |id: &TableId| self.schema.models[id].name.clone();
        let mut needed: BTreeMap<TableId, ModelDef> = BTreeMap::new();
        for (id, def) in &self.schema.models {
            // Rows this code can't read: refused before anything is recorded.
            if let Some(old) = recorded.models.get(id)
                && let Some(from) = rows_to_upgrade(old, snap.row_count(*id), def)
                && code.reads.get(id).is_some_and(|r| !r.can_read(from))
            {
                return Err(Error::NoUpgrade { model: name(id), from, to: def.version });
            }
            match recorded.models.get(id) {
                None => {
                    needed.insert(*id, def.clone());
                }
                Some(old) if old.version == def.version && !old.same_as(def) => return Err(Error::SchemaMismatch { model: name(id) }),
                // Recorded before fingerprints existed: record this version's.
                Some(old) if old.version == def.version && old.fills_fingerprint(def) => {
                    needed.insert(*id, def.clone());
                }
                Some(old) if old.version < def.version => {
                    needed.insert(*id, def.clone());
                }
                Some(_) => {}
            }
        }
        drop(snap);
        if needed.is_empty() {
            return Ok(());
        }
        let key = format!("schema.{}", call_id(self.node().id()));
        let applied = self.submit_until(&Envelope::define(needed), &key, Vec::new(), deadline)?;
        match applied.outcome {
            Outcome::Committed => Ok(()),
            Outcome::SchemaMismatch { model } => Err(Error::SchemaMismatch { model: name(&model) }),
            Outcome::Dangling { model, index, key } => {
                let target = self.schema.index(model, &index).and_then(|i| i.references).map_or_else(String::new, |r| name(&r.model));
                Err(Error::Invalid(format!(
                    "{}'s {index} would become a checked reference, but some of its rows name a {target} that doesn't exist (the first: key {}): clear or remove them with code whose {} doesn't check {index}, then open again",
                    name(&model),
                    key.to_hex(),
                    name(&model)
                )))
            }
            Outcome::Invalid { reason } => Err(Error::Invalid(reason)),
            other => Err(Error::Invalid(format!("schema transaction: {other:?}"))),
        }
    }

    pub(crate) fn deadlines(&self) -> &Deadlines {
        &self.deadlines
    }

    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    pub fn node(&self) -> &NodeHandle {
        self.node.as_ref().expect("the node is held until shutdown")
    }

    /// The time now, as most of the cluster's clocks have it: this node's clock, corrected by
    /// the median of how far its peers' are from it, so one wrong clock can't upset it. Read
    /// it before a transaction, and pass it in: a closure may run again after a conflict, and
    /// a function that is given the time can be tested with any.
    ///
    /// It never fails, nor waits. While a quorum can't be heard it keeps the last correction,
    /// and before the first it is this node's own clock. It may step back a little as
    /// corrections change ([`ClusterTime::since`] allows for that).
    ///
    /// For when something happened, store an [`AgreedTime`] instead.
    pub fn now(&self) -> ClusterTime {
        ClusterTime::from_unix_ms(self.node().status().cluster_ms())
    }

    /// What this node holds, for other code to judge ([`crate::pure::upgrade`]): the formats,
    /// and each model's recorded definition and number of rows. Nothing from any row.
    #[doc(alias = "holds")]
    pub fn inventory(&self) -> Result<Inventory, Error> {
        crate::console::inventory(&self.snapshot()?, Some(&self.schema)).map_err(Error::Storage)
    }

    /// The models this database was opened with.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The models this database was opened with, with how to read their rows (for tools).
    pub fn models(&self) -> &Models {
        &self.models
    }

    /// `(next_slot, next_index)`: how many slots, and commands, have been applied here.
    pub fn applied(&self) -> (u64, u64) {
        let st = self.shared.state.lock().unwrap();
        (st.next_slot, st.next_index)
    }

    /// The highest slot this handle's writes have landed in: a token for
    /// [`Freshness::AtLeast`].
    pub fn last_committed(&self) -> u64 {
        self.last_committed.load(Ordering::Relaxed)
    }

    /// Migrates model `M`: rewrites every row written as an older version, as `M` (each read
    /// as `M`, which must accept the older rows: with `#[serde(default)]` on new fields, say),
    /// then finishes the migration, so indexes added by `M`'s version are ready. See
    /// [`Database::migrate_from`].
    pub fn migrate<M: Model>(&self) -> Result<Migrated, Error> {
        self.migrate_from::<M, M>(|m| m)
    }

    /// Migrates model `M`, reading each older row as `Old` (the previous version's type, with
    /// the same id) and turning it into an `M` with `upgrade`.
    ///
    /// It runs on this thread, in passes: each finds older rows on this node's snapshot, a
    /// batch at a time, and rewrites them in an ordinary transaction that reads each row by
    /// key (so only writes to the same rows conflict, and are retried). When a pass finds none
    /// left, a schema transaction finishes the migration, which every node checks: if any
    /// older row has been written meanwhile (by a node still on older code), it is refused,
    /// and another pass follows. Every node must run code that knows `M` before this can
    /// finish; afterwards, older code can no longer write `M`.
    pub fn migrate_from<Old: Model, M: Model>(&self, upgrade: impl Fn(Old) -> M) -> Result<Migrated, Error> {
        use crate::pure::store::Snapshot;
        if Old::TABLE_ID != M::TABLE_ID {
            return Err(Error::Invalid(format!("{} and {} are not versions of one model", Old::NAME, M::NAME)));
        }
        self.known::<M>()?;
        let mut done = Migrated::default();
        let mut batch = MIGRATION_BATCH;
        for _ in 0..MIGRATION_PASSES {
            done.passes += 1;
            let mut from: Option<Key> = None;
            loop {
                // Older rows, after the last batch's, as this node has them.
                let stale: Vec<Key> = {
                    let snap = self.snapshot()?;
                    let range = KeyRange { from: from.clone(), to: None };
                    snap.scan(M::TABLE_ID, &range).into_iter().filter(|(_, r)| r.model_version < M::VERSION).map(|(k, _)| k).take(batch).collect()
                };
                let Some(last) = stale.last().cloned() else { break };
                let rewritten = self.write(|tx| {
                    let mut n = 0u64;
                    for key in &stale {
                        let Some(row) = tx.raw(M::TABLE_ID, key) else { continue };
                        if row.model_version >= M::VERSION {
                            continue;
                        }
                        let mut new = crate::model::upgraded(upgrade(crate::model::decode::<Old>(&row.value)?))?;
                        // A `"set_null"` reference to a row deleted before it was checked is
                        // cleared, as removing the row would have done.
                        for r in M::references() {
                            let gone = new.reference_keys().iter().any(|ik| ik.index == r.index && !tx.exists_unrecorded(r.model, &ik.key));
                            if r.on_delete == OnDelete::SetNull && gone {
                                new.clear_reference(&r.index);
                            }
                        }
                        if new.primary_key().to_key() != *key {
                            return Err(Error::Invalid(format!("migrating {} may not change a row's primary key", M::NAME)));
                        }
                        // The row was read above (so a write to it meanwhile conflicts), and is
                        // not decoded again as the new version, which it isn't yet.
                        tx.put(new)?;
                        n += 1;
                    }
                    Ok(n)
                });
                match rewritten {
                    Ok(c) => {
                        done.rows += c.value;
                        done.batches += 1;
                        let mut next = last.0;
                        next.push(0);
                        from = Some(Key(next));
                    }
                    // Too much for one transaction: smaller batches.
                    Err(Error::TooLarge(_)) if batch > 1 => batch /= 2,
                    Err(e) => return Err(e),
                }
            }
            // None left that this node can see: finish, if the log agrees.
            if !self.snapshot()?.schema().models.get(&M::TABLE_ID).is_some_and(|d| d.migrating()) {
                return Ok(done);
            }
            let deadline = Instant::now() + Duration::from_millis(self.config.write_timeout_ms);
            let key = format!("finish.{}", call_id(self.node().id()));
            match self.submit_until(&Envelope::finish(vec![M::TABLE_ID]), &key, Vec::new(), deadline)?.outcome {
                Outcome::Committed => return Ok(done),
                Outcome::Invalid { .. } => continue, // older rows were written meanwhile
                Outcome::Dangling { index, key, .. } => {
                    return Err(Error::Invalid(format!(
                        "{}'s {index} is a checked reference, but some rows name a row that doesn't exist (the first: key {}): clear or remove them, then migrate again",
                        M::NAME,
                        key.to_hex()
                    )));
                }
                other => return Err(Error::Invalid(format!("finishing the migration of {}: {other:?}", M::NAME))),
            }
        }
        Err(Error::Invalid(format!("{}: older rows kept being written; upgrade every node, then migrate again", M::NAME)))
    }

    /// Watches the rows of model `M` whose primary key is in `range` (`..` for all): every
    /// insert, update and removal, from the next slot applied on, in log order. Make the
    /// watch before reading what it shows, so nothing falls between them.
    ///
    /// This is for code that wants the rows that changed, and it must handle
    /// [`crate::Event::Lagged`]. A page, or anything else that then reads again, wants
    /// [`Database::stale`] (in an app, `ctx.watch`), which has nothing to handle.
    ///
    /// A view (`#[haplak_db::db_view]`) is watched the same way, by its model's keys, giving a
    /// [`crate::ViewWatch`]: an event with the keys of the rows that changed, or whose totals did.
    pub fn watch<W: crate::view::Watchable>(&self, range: impl std::ops::RangeBounds<W::Key>) -> Result<W::Watch, Error> {
        W::watch_in(self, crate::tx::key_range(&range))
    }

    /// `watch` of a model's rows, by encoded keys.
    pub(crate) fn watch_rows<M: Model>(&self, range: crate::pure::envelope::KeyRange) -> Result<Watch<M>, Error> {
        self.known::<M>()?;
        Ok(crate::watch::watch(&self.shared.watchers, Filter::Rows(range)))
    }

    /// `watch` of a view, by its model's encoded keys.
    pub(crate) fn watch_view<V: crate::view::View>(&self, range: crate::pure::envelope::KeyRange) -> Result<crate::ViewWatch<V>, Error> {
        self.known::<V::Of>()?;
        Ok(crate::watch::watch_view::<V>(&self.shared.watchers, range))
    }

    /// Watches the rows of model `M` whose secondary key `index` is in `range`, before or
    /// after a change (so a row leaving the range is seen too).
    pub fn watch_by<I: IndexOn>(&self, index: I, range: impl std::ops::RangeBounds<I::Key>) -> Result<Watch<I::Model>, Error> {
        self.known::<I::Model>()?;
        Ok(crate::watch::watch(&self.shared.watchers, Filter::Index(index.name().to_string(), index.entries(crate::tx::key_range(&range)))))
    }

    /// Watches the rows of `B` that refer to `to` (a row, a `Ref` or an `Id`), through `B`'s
    /// one reference to its model: the rows [`crate::Tx::belonging_to`] reads. A basket page
    /// watches its lines with `db.watch_belonging_to::<BasketLine>(&Id::<Basket>::new(id))`.
    pub fn watch_belonging_to<B: Model>(&self, to: &impl crate::reference::Owner) -> Result<Watch<B>, Error> {
        Ok(crate::watch::watch(&self.shared.watchers, self.belonging::<B>(to)?))
    }

    /// The rows of `B` that refer to `to`.
    pub(crate) fn belonging<B: Model>(&self, to: &impl crate::reference::Owner) -> Result<Filter, Error> {
        fn model_of<O: crate::reference::Owner>(_: &O) -> std::marker::PhantomData<O::Model> {
            std::marker::PhantomData
        }
        self.known::<B>()?;
        let index = crate::tx::referring_index_like::<B, _>(model_of(to))?;
        Ok(Filter::Index(index, crate::pure::envelope::KeyRange::only(&to.owner_key()).into()))
    }

    /// Watches the rows query `q` gives, as [`Database::watch`] does a range: it watches the
    /// ranges the query reads, and checks its `WHERE` on each row, so a row that comes to
    /// match it arrives as [`crate::Event::Inserted`], one that stops as [`crate::Event::Deleted`], and a
    /// change to rows it matches neither before nor after isn't shown. Its `LIMIT` and order are
    /// ignored: any change it shows may move a row onto a page, or off one. It watches a query
    /// of one model's whole rows (no `JOIN`, no `SELECT` of fields).
    pub fn watch_query<M: Model>(&self, q: &crate::Query<M>) -> Result<Watch<M>, Error> {
        self.known::<M>()?;
        Ok(crate::watch::watch_query(&self.shared.watchers, q.watched()))
    }

    pub(crate) fn known<M: Model>(&self) -> Result<(), Error> {
        if self.schema.models.contains_key(&M::TABLE_ID) { Ok(()) } else { Err(Error::UnknownModel { model: M::NAME.to_string() }) }
    }

    /// A consistent snapshot of what this node has applied.
    pub fn snapshot(&self) -> Result<RedbSnapshot, Error> {
        RedbSnapshot::new(&*self.shared.db()).map_err(Error::Storage)
    }

    /// While opening: waits until this node has applied the log as far as it knew it to be
    /// decided when opening began, as long as there is progress (slots applied, or a
    /// snapshot arriving or being installed) at least every `patience`.
    fn catch_up_on_open(&self, patience: Duration) -> Result<(), Error> {
        let target = self.node().status().known_decided();
        // What counts as progress: (slots applied, installing, installed, snapshot bytes).
        let progress = |st: &crate::applier::State| {
            let received = self.node().status().snapshot().snapshot.receiving.map_or(0, |r| r.received);
            (st.next_slot, st.installing, st.installed, received)
        };
        let mut st = self.shared.state.lock().unwrap();
        let mut seen = progress(&st);
        let mut since = Instant::now();
        loop {
            if st.next_slot >= target {
                return Ok(());
            }
            if st.stopped {
                return Err(Error::Stopped(st.halted.clone().unwrap_or_else(|| "shut down".into())));
            }
            let now = progress(&st);
            if now != seen {
                (seen, since) = (now, Instant::now());
            } else if since.elapsed() >= patience {
                let why = match self.node().status().snapshot().snapshot {
                    s if st.needs_snapshot => match s.last_refusal {
                        Some(r) => format!("waiting for a snapshot (the last peer asked said: {r})"),
                        None => "waiting for a snapshot, which no peer has offered".into(),
                    },
                    _ => format!("slot {} not applied in time", target.saturating_sub(1)),
                };
                return Err(Error::Node(why));
            }
            st = self.shared.changed.wait_timeout(st, Duration::from_millis(100)).unwrap().0;
        }
    }

    /// Why this database has stopped applying the log, if it has (its node halted, or it was
    /// shut down): from then on, nothing it does changes.
    pub fn stopped(&self) -> Option<String> {
        let st = self.shared.state.lock().unwrap();
        st.stopped.then(|| st.halted.clone().unwrap_or_else(|| "shut down".into()))
    }

    /// Waits until this node has applied every slot before `next_slot`.
    pub fn wait_applied(&self, next_slot: u64, timeout: Duration) -> Result<(), Error> {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.state.lock().unwrap();
        loop {
            if st.next_slot >= next_slot {
                return Ok(());
            }
            if st.stopped {
                return Err(Error::Stopped(st.halted.clone().unwrap_or_else(|| "shut down".into())));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Node(format!("slot {} not applied in time", next_slot.saturating_sub(1))));
            }
            st = self.shared.changed.wait_timeout(st, left).unwrap().0;
        }
    }

    /// Waits until this node has caught up as far as `freshness` asks: a read at that freshness
    /// could then proceed.
    pub fn catch_up(&self, freshness: Freshness) -> Result<(), Error> {
        let timeout = Duration::from_millis(self.config.write_timeout_ms);
        match freshness {
            Freshness::Local => Ok(()),
            Freshness::AtLeast(slot) => self.wait_applied(slot + 1, timeout),
            Freshness::Latest => {
                let start = Instant::now();
                let index = self.node().read_index(timeout).map_err(Error::Node)?;
                self.wait_applied(index, timeout.saturating_sub(start.elapsed()))
            }
        }
    }

    /// Runs `f` on a snapshot at least as fresh as asked. Writes inside it fail with
    /// [`Error::ReadOnly`].
    pub fn read<T>(&self, freshness: Freshness, f: impl FnOnce(&mut Tx) -> Result<T, Error>) -> Result<T, Error> {
        self.catch_up(freshness)?;
        let snap = self.snapshot()?;
        let mut tx = Tx::new(&snap, &self.models, false, self.now());
        let value = f(&mut tx);
        match snap.error() {
            Some(e) => Err(Error::Storage(e)),
            None => value,
        }
    }

    /// As [`Database::read`], with what it read, and the slot it read at (every one before it was
    /// applied): for a [`crate::Stale`]. An error here means that nothing was read.
    pub(crate) fn read_watched<T>(&self, freshness: Freshness, f: impl FnOnce(&mut Tx) -> Result<T, Error>) -> Result<(Result<T, Error>, crate::pure::watched::Wants, u64), Error> {
        self.catch_up(freshness)?;
        let snap = self.snapshot()?;
        let mut tx = Tx::new(&snap, &self.models, false, self.now());
        tx.watching();
        let value = f(&mut tx);
        let wants = tx.take_watched();
        match snap.error() {
            Some(e) => Err(Error::Storage(e)),
            None => Ok((value, wants, snap.next_slot())),
        }
    }

    /// Runs `f` as a transaction, and returns once it has committed and been applied on this
    /// node (so a following read here sees it).
    ///
    /// `f` runs on a local snapshot and may run more than once: again after a conflict (up to
    /// `max_retries` times), and once more on a linearisable snapshot before a refusal is
    /// reported, so a lagging node never refuses on old data. So **`f` must have no side
    /// effects**: send the email after `write` returns. An `Err` from `f` submits nothing.
    ///
    /// **An error means that nothing was saved,** but for [`Error::OutcomeUnknown`]: then the
    /// majority was lost while the write was being decided, and it can't be known until it's
    /// back. While this node can't reach a majority, `write` fails at once with
    /// [`Error::NoMajority`], and sends nothing.
    ///
    /// **A write is only saved if it's decided within `write_timeout_ms`,** by the cluster's
    /// time. One left waiting on a node that was cut off changes nothing when the node returns.
    /// (One already being decided when the majority was lost keeps its time: it may be saved
    /// as soon as the majority is back, before anything newer.)
    pub fn write<T>(&self, mut f: impl FnMut(&mut Tx) -> Result<T, Error>) -> Result<Committed<T>, Error> {
        let call = call_id(self.node().id());
        self.write_attempts(&call, &mut f)
    }

    /// A model's name: from this code's models, else from those the log has recorded (a model
    /// only newer code defines), else its table id.
    fn model_name(&self, model: TableId) -> String {
        if let Some(def) = self.schema.models.get(&model) {
            return def.name.clone();
        }
        let recorded = self.snapshot().ok().map(|s| s.schema());
        recorded.and_then(|r| r.models.get(&model).map(|d| d.name.clone())).unwrap_or_else(|| model.to_string())
    }

    /// The error for an applier's `Dangling`: row `key`, named by `model`'s checked reference
    /// `index`, doesn't exist once the transaction is applied. If the transaction deleted it,
    /// that's a row still referred to (`Referenced`, as `Tx` reports it when it finds the
    /// rows first); otherwise a row written names a row that isn't there.
    fn dangling(&self, envelope: &Envelope, model: TableId, index: String, key: Key) -> Error {
        let snap = self.snapshot().ok();
        let recorded = snap.as_ref().map(|s| s.schema());
        let def = self.schema.index(model, &index).or_else(|| recorded.as_ref().and_then(|r| r.index(model, &index)));
        let Some(target) = def.and_then(|i| i.references).map(|r| r.model) else {
            return Error::ForeignKeyViolation { model: self.model_name(model), index, references: String::new() };
        };
        let deleted = envelope.writes.iter().any(|w| matches!(w, Write::Remove { model: m, key: k } if *m == target && *k == key));
        if deleted {
            let count = snap.map_or(0, |s| s.index_scan(model, &index, &KeyRange::only(&key)).len()).max(1);
            return Error::Referenced { model: self.model_name(target), by: self.model_name(model), count };
        }
        Error::ForeignKeyViolation { model: self.model_name(model), index, references: self.model_name(target) }
    }

    /// Whether a write could be decided now, as far as this node can tell: if not, it isn't
    /// sent, so that the caller knows it wasn't saved.
    fn may_write(&self, deadline: Instant) -> Result<(), Error> {
        loop {
            if let Some(why) = self.stopped() {
                return Err(Error::Stopped(why));
            }
            let status = self.node().status().snapshot();
            if status.quorum() {
                return Ok(());
            }
            // A node that has just started may not have heard from the others yet; but there's no
            // use waiting if too many of them have said that they were stopping.
            let hopeless = status.nodes.iter().filter(|n| !n.stopped).count() * 2 <= status.nodes.len();
            if hopeless || status.uptime_ms >= status.alive_ms || Instant::now() >= deadline {
                return Err(Error::NoMajority);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The cluster's time at `deadline`, in ms since 1970: until when a write counts. It's
    /// reckoned from the latest time agreed, if this node's clock is behind that.
    fn counts_until(&self, deadline: Instant) -> u64 {
        let agreed_ms = self.shared.state.lock().unwrap().agreed_ms;
        let left = deadline.saturating_duration_since(Instant::now()).as_millis();
        self.now().unix_ms().max(agreed_ms).saturating_add(u64::try_from(left).unwrap_or(u64::MAX))
    }

    fn write_attempts<T>(&self, call: &str, f: &mut impl FnMut(&mut Tx) -> Result<T, Error>) -> Result<Committed<T>, Error> {
        let deadline = Instant::now() + Duration::from_millis(self.config.write_timeout_ms);
        let (mut attempt, mut conflicts, mut fresh) = (0u32, 0u32, false);
        let began = self.now();
        loop {
            let snap = self.snapshot()?;
            let mut tx = Tx::new(&snap, &self.models, true, began);
            let result = f(&mut tx).and_then(|v| tx.check_references().and_then(|()| tx.check_bounds()).map(|()| v));
            if let Some(e) = snap.error() {
                return Err(Error::Storage(e));
            }
            let value = match result {
                Err(e) if e.is_refusal() && !fresh => {
                    // Perhaps the snapshot was old: look once more at a linearisable one.
                    drop(tx);
                    drop(snap);
                    self.may_write(deadline)?;
                    self.catch_up(Freshness::Latest)?;
                    fresh = true;
                    continue;
                }
                Err(e) => return Err(e),
                Ok(v) => v,
            };
            let (txn, items) = tx.into_parts();
            let Some(envelope) = txn.finish() else {
                return Ok(Committed { value, slot: snap.next_slot().saturating_sub(1), index: None, time: None });
            };
            drop(snap);
            self.may_write(deadline)?;
            let envelope = envelope.until(self.counts_until(deadline));
            attempt += 1;
            let applied = self.submit_until(&envelope, &format!("{call}.{attempt}"), items, deadline)?;
            let name = |m: TableId| self.model_name(m);
            match applied.outcome {
                Outcome::Committed => {
                    self.last_committed.fetch_max(applied.slot, Ordering::Relaxed);
                    return Ok(Committed { value, slot: applied.slot, index: Some(applied.index), time: Some(AgreedTime::agreed(applied.time)) });
                }
                Outcome::Conflict { read } => {
                    conflicts += 1;
                    if conflicts > self.config.max_retries || Instant::now() >= deadline {
                        return Err(Error::Conflict { read: Box::new(read) });
                    }
                }
                // Decided too late, so it changed nothing: again, if there's time.
                Outcome::Expired if Instant::now() < deadline => {}
                Outcome::Expired => return Err(Error::NoMajority),
                Outcome::UniqueViolation { model, index } => {
                    return Err(Error::UniqueViolation { model: name(model), index });
                }
                Outcome::Dangling { model, index, key } => {
                    return Err(self.dangling(&envelope, model, index, key));
                }
                Outcome::SchemaMismatch { model } => {
                    return Err(Error::SchemaMismatch { model: name(model) });
                }
                Outcome::SumOverflow { model, sum } => {
                    return Err(Error::SumOverflow { model: name(model), sum });
                }
                Outcome::BelowSum { model, sum, by, by_sum, short_by, .. } => {
                    let field = sum;
                    return Err(Error::BelowSum { model: name(model), field, by: name(by), sum: by_sum, short_by: short_by.to_string() });
                }
                Outcome::AboveSum { model, sum, by, by_sum, over_by, .. } => {
                    let field = sum;
                    return Err(Error::AboveSum { model: name(model), field, by: name(by), sum: by_sum, over_by: over_by.to_string().into() });
                }
                Outcome::Invalid { reason } => {
                    return Err(Error::Invalid(reason));
                }
            }
        }
    }

    /// [`Database::write`] on tokio's blocking pool, for async handlers (axum, haplak-view):
    /// the handler's worker thread is never blocked while the write waits for consensus.
    pub async fn write_async<T, F>(self: &Arc<Self>, f: F) -> Result<Committed<T>, Error>
    where
        F: FnMut(&mut Tx) -> Result<T, Error> + Send + 'static,
        T: Send + 'static,
    {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.write(f)).await.map_err(|e| Error::Stopped(format!("the write's task failed: {e}")))?
    }

    /// [`Database::read`] on tokio's blocking pool, for async handlers. A local read is fast,
    /// but `AtLeast` and `Latest` may wait.
    pub async fn read_async<T, F>(self: &Arc<Self>, freshness: Freshness, f: F) -> Result<T, Error>
    where
        F: FnOnce(&mut Tx) -> Result<T, Error> + Send + 'static,
        T: Send + 'static,
    {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.read(freshness, f)).await.map_err(|e| Error::Stopped(format!("the read's task failed: {e}")))?
    }

    /// [`Database::upload`] on tokio's blocking pool, for async handlers: it reads `from`
    /// and waits for a quorum to hold the file without blocking the handler's thread.
    pub async fn upload_async(self: &Arc<Self>, from: impl std::io::Read + Send + 'static) -> Result<Blob, Error> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.upload(from)).await.map_err(|e| Error::Stopped(format!("the upload's task failed: {e}")))?
    }

    /// A blob's bytes, read whole on tokio's blocking pool (for files that fit in memory,
    /// such as pictures). [`Database::open_blob`] streams one.
    pub async fn read_blob_async(self: &Arc<Self>, file: Blob) -> Result<Vec<u8>, Error> {
        let db = self.clone();
        let read = move || -> Result<Vec<u8>, Error> {
            let (len, mut f) = db.open_blob(&file)?;
            let mut bytes = Vec::with_capacity(len as usize);
            std::io::Read::read_to_end(&mut f, &mut bytes).map_err(|e| Error::Storage(e.to_string()))?;
            Ok(bytes)
        };
        tokio::task::spawn_blocking(read).await.map_err(|e| Error::Stopped(format!("the read's task failed: {e}")))?
    }

    /// Submits a transaction under `key` (unique to this attempt: haplak-consensus never applies a
    /// key twice), and waits until it is decided and applied here. Submitting the same key
    /// again, with the same envelope, learns the first copy's outcome.
    ///
    /// Unlike [`Database::write`], it's sent whether or not a majority can be reached, and it
    /// counts whenever it's decided, unless the envelope says until when ([`Envelope::until`]).
    pub fn submit(&self, envelope: &Envelope, key: &str) -> Result<Applied, Error> {
        self.submit_until(envelope, key, Vec::new(), Instant::now() + Duration::from_millis(self.config.write_timeout_ms))
    }

    /// As [`Database::submit`], resubmitting the same attempt until `deadline` if haplak-consensus
    /// times out (its outcome is then learnt from the first copy). Once it has been sent, every
    /// failure to learn its outcome is [`Error::OutcomeUnknown`], and before then none is.
    fn submit_until(&self, envelope: &Envelope, key: &str, items: Vec<haplak_consensus::Item>, deadline: Instant) -> Result<Applied, Error> {
        let text = envelope.try_encode().map_err(Error::Invalid)?;
        // As haplak-consensus counts a command: an allowance for each blob it names.
        let bytes = text.len() + key.len() + items.len() * 72;
        if bytes > MAX_COMMAND_BYTES {
            return Err(Error::TooLarge(bytes));
        }
        let unknown = || Error::OutcomeUnknown { key: key.to_string() };
        let mut sent = false;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(if sent { unknown() } else { Error::NoMajority });
            }
            let slot = match self.node().submit_wait_with_keyed(text.clone(), Some(key.to_string()), items.clone(), left) {
                Ok((slot, _id)) => slot,
                Err(e) if e.contains("timed out") => {
                    sent = true;
                    continue;
                }
                Err(e) if sent || e.contains("node has stopped") => return Err(unknown()),
                // Not queued, so not sent: it was refused.
                Err(e) => return Err(Error::Node(e)),
            };
            self.wait_applied(slot + 1, deadline.saturating_duration_since(Instant::now())).map_err(|_| unknown())?;
            return self.outcome(key).ok().flatten().ok_or_else(unknown);
        }
    }

    /// Sends a file to every node, returning once a quorum holds it, to write into a row's
    /// `#[blob]` [`Blob`] field. One that no committed row names is deleted after
    /// `blobs.incoming_hours`; one a row stops naming, by the sweep, after
    /// `blobs.orphan_grace_minutes`.
    pub fn upload(&self, mut from: impl std::io::Read) -> Result<Blob, Error> {
        let mut incoming = self.node().receive().map_err(|e| Error::Node(e.to_string()))?;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = from.read(&mut buf).map_err(|e| Error::Encode(format!("reading the file: {e}")))?;
            if n == 0 {
                break;
            }
            incoming.write(&buf[..n]).map_err(|e| Error::Node(e.to_string()))?;
        }
        let (c, len) = incoming.finish(Duration::from_millis(self.config.write_timeout_ms)).map_err(|e| Error::Node(e.to_string()))?;
        Ok(Blob::uploaded(c, len))
    }

    /// A blob, to stream, and its length. One this node does not hold yet is waited for, up
    /// to [`BLOB_WAIT`].
    pub fn open_blob(&self, file: &Blob) -> Result<(u64, std::fs::File), Error> {
        let c = file.commitment();
        let gone = Instant::now() + BLOB_WAIT;
        loop {
            if self.node().blobs().state(&c) == haplak_consensus::ItemState::Present
                && let Some(f) = self.node().blobs().open_file(&c).map_err(storage)?
            {
                return Ok(f);
            }
            if Instant::now() >= gone {
                return Err(Error::BlobMissing(c.hex()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The outcome of the command submitted under `key`, if it has been applied here (and
    /// is among the last [`crate::applier::OUTCOMES_KEPT`]). For tools, and for commands given
    /// to [`Database::submit`] with a key of their own.
    pub fn outcome(&self, key: &str) -> Result<Option<Applied>, Error> {
        if let Some(a) = self.shared.state.lock().unwrap().outcome(key) {
            return Ok(Some(a));
        }
        stored_outcome(&self.shared.db(), key).map_err(Error::Storage)
    }

    /// Stops the applier (after a last durable commit), and returns the node, still
    /// running.
    pub fn close(mut self) -> Result<NodeHandle, Error> {
        self.stop()?;
        Ok(self.node.take().expect("the node is held until shutdown"))
    }

    /// Stops the applier (after a last durable commit) and the node.
    pub fn shutdown(self) -> Result<(), Error> {
        self.close()?.shutdown().map_err(|e| Error::Node(e.to_string()))
    }

    /// Stops the deadlines and the applier, after a last durable commit, from a shared handle: for a server
    /// whose handlers still hold the database when it exits. Reads still work; writes wait
    /// for an applier that no longer runs, and fail. Stopping twice is harmless.
    pub fn stop(&self) -> Result<(), Error> {
        // Deadlines first: their transactions wait for the applier.
        self.deadlines.stop(&self.shared);
        self.stop.store(true, Ordering::Relaxed);
        let thread = self.applier.lock().unwrap().take();
        if let Some(t) = thread {
            t.join().map_err(|_| Error::Stopped("the applier panicked".into()))?;
        }
        match self.shared.state.lock().unwrap().halted.clone() {
            Some(e) => Err(Error::Stopped(e)),
            None => Ok(()),
        }
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        // Without `shutdown`, at least stop the applier cleanly. (Dropping a NodeHandle
        // does not stop the node.)
        let _ = self.stop();
    }
}
