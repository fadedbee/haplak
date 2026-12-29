//! Exports a haplak-db database as MariaDB SQL, PostgreSQL SQL or JSON Lines: a consistent
//! snapshot, the changes since a slot, or a live stream of them; and imports JSON backups into
//! a new cluster.
//!
//! ```ignore
//! // A snapshot, from a running database.
//! let opts = ExportOptions::new(Format::Postgres);
//! let done = haplak_export::snapshot(&db, &opts, &mut std::fs::File::create("dump.sql")?)?;
//! // Later, the changes since then (to apply to the copy that dump made).
//! haplak_export::changes(&db, done.next, &opts, &mut std::fs::File::create("changes.sql")?)?;
//! ```
//!
//! Every row is written in the exporting code's current version (rows not yet migrated are
//! converted through the upgrade functions registered with `Models::upgrade`). A change export
//! never alters a copy's tables: when an exported model gets a new version with different
//! fields, it stops ([`Error::SchemaChanged`]), and a fresh snapshot starts the copy again. A
//! version that only changes secondary indexes carries on.
//!
//! Features: `json` (the default), `mariadb` and `postgres`, of which at least one must be on,
//! `cli` (subcommands for an app's command line) and `view` (an admin download route).

#[cfg(not(any(feature = "json", feature = "mariadb", feature = "postgres")))]
compile_error!("haplak-export needs a format to export: turn on its feature `json` (the default), `mariadb` or `postgres`");

pub mod pure;
mod export;
#[cfg(feature = "json")]
mod import;
mod private;
mod source;
mod stream;

#[cfg(feature = "cli")]
pub mod cli;
#[cfg(feature = "view")]
pub mod web;

pub use crate::pure::stop::Stop;
pub use export::Summary;
#[cfg(feature = "json")]
pub use import::Imported;
pub use source::{Items, Source};
pub use stream::{ExportStream, StreamItem};

use haplak_db::Database;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

/// An export's format. Each is behind its feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// JSON Lines: a header, a line per row or change, and a trailer with a SHA-256.
    #[cfg(feature = "json")]
    Json,
    /// MariaDB 10.11 or later, for the `mariadb` client.
    #[cfg(feature = "mariadb")]
    Mariadb,
    /// PostgreSQL 14 or later, for `psql` (snapshots use `COPY`).
    #[cfg(feature = "postgres")]
    Postgres,
}

impl Format {
    /// A file extension for it.
    pub fn extension(self) -> &'static str {
        match self {
            #[cfg(feature = "json")]
            Format::Json => "jsonl",
            #[cfg(feature = "mariadb")]
            Format::Mariadb => "sql",
            #[cfg(feature = "postgres")]
            Format::Postgres => "sql",
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            #[cfg(feature = "json")]
            Format::Json => "application/x-ndjson",
            #[cfg(feature = "mariadb")]
            Format::Mariadb => "application/sql",
            #[cfg(feature = "postgres")]
            Format::Postgres => "application/sql",
        }
    }
}

/// The default format: JSON if built in, else PostgreSQL, else MariaDB.
pub fn cli_default_format() -> Format {
    #[cfg(feature = "json")]
    return Format::Json;
    #[cfg(all(not(feature = "json"), feature = "postgres"))]
    return Format::Postgres;
    #[cfg(all(not(feature = "json"), not(feature = "postgres"), feature = "mariadb"))]
    return Format::Mariadb;
}

/// What to export, and how.
#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub format: Format,
    /// Models by name (`Account`) or table (`account`); empty: every model the code knows.
    pub models: Vec<String>,
    /// A backup, for `import` to restore: fields marked `#[export(skip)]` or `#[secret]`
    /// are included, and blobs are copied into `blobs_dir`. Without it, those fields are left
    /// out (and models whose keys they are), and a blob field is its commitment.
    pub backup: bool,
    /// Where blobs are copied, for a backup.
    pub blobs_dir: Option<PathBuf>,
}

impl ExportOptions {
    pub fn new(format: Format) -> ExportOptions {
        ExportOptions { format, models: Vec::new(), backup: false, blobs_dir: None }
    }
}

#[derive(Debug)]
pub enum Error {
    Db(haplak_db::Error),
    Io(io::Error),
    /// redb failed.
    Storage(String),
    /// The export can't be made as asked (an unknown model, code of another version, a range
    /// this node can't export).
    Refused(String),
    /// An exported model changed shape: the copy needs a fresh snapshot.
    SchemaChanged(Stop),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Db(e) => write!(f, "{e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Storage(e) => write!(f, "storage: {e}"),
            Error::Refused(e) => write!(f, "{e}"),
            Error::SchemaChanged(s) => write!(f, "{s}; take a fresh snapshot (with code that has the new version), then export changes from its slot"),
        }
    }
}

impl std::error::Error for Error {}

impl From<haplak_db::Error> for Error {
    fn from(e: haplak_db::Error) -> Self {
        Error::Db(e)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// A consistent snapshot of a running database, as this node has applied it now.
pub fn snapshot(db: &Database, opts: &ExportOptions, w: &mut dyn io::Write) -> Result<Summary, Error> {
    let mut source = Source::online(db)?;
    if let Some(dir) = &opts.blobs_dir {
        source = source.with_blobs(dir.clone());
    }
    export::snapshot(&mut source, db.models(), opts, w)
}

/// The changes from slot `since` to what this node has applied now, to apply to a copy at
/// slot `since` (a snapshot's [`Summary::next`], or the last change export's).
pub fn changes(db: &Database, since: u64, opts: &ExportOptions, w: &mut dyn io::Write) -> Result<Summary, Error> {
    let mut source = Source::online(db)?;
    if let Some(dir) = &opts.blobs_dir {
        source = source.with_blobs(dir.clone());
    }
    let log = source::LogFrom::Online(db, None);
    export::changes(&mut source, &log, db.models(), since, opts, w)
}

/// Every change from slot `from` on, as it is applied: the slots already applied, then each new
/// one. Ends at a change of shape ([`StreamItem::SchemaChanged`]).
pub fn stream(db: Arc<Database>, from: u64, opts: ExportOptions) -> Result<ExportStream, Error> {
    stream::start(db, from, opts)
}

/// Imports a JSON snapshot export into an empty database (a new cluster): see [`Imported`].
#[cfg(feature = "json")]
pub fn import_json(db: &Database, path: &std::path::Path) -> Result<Imported, Error> {
    import::import(db, path)
}

/// Exports from a stopped node's files (its database file, and its haplak-consensus data directory),
/// without changing them: a snapshot, or with `since` the changes from that slot.
pub fn export_offline(
    models: &haplak_db::Models,
    db_path: &std::path::Path,
    data_dir: &std::path::Path,
    cluster: &str,
    since: Option<u64>,
    opts: &ExportOptions,
    w: &mut dyn io::Write,
) -> Result<Summary, Error> {
    let mut source = Source::offline(db_path, data_dir, cluster)?;
    if let Some(dir) = &opts.blobs_dir {
        source = source.with_blobs(dir.clone());
    }
    match since {
        None => export::snapshot(&mut source, models, opts, w),
        Some(since) => {
            let from = source::LogFrom::offline(haplak_consensus::storage::read_log(data_dir)?, &source.snap, since)?;
            export::changes(&mut source, &from, models, since, opts, w)
        }
    }
}
