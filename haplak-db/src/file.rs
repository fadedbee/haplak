//! Opening a database file, and compacting one (the compaction plan's step 5, offline
//! only as the billion-row plan decided): deleted rows free redb pages for reuse, but the
//! file doesn't shrink, and old values can linger in free pages until they are reused.
//! redb's `Database::compact` rewrites the file without them. It needs the file to itself,
//! and on a large file takes far longer than a start should, so a database never does it
//! as it opens: `haplak-db compact-file` does it to a stopped node's file, and
//! `Database::file_space` says when it is worth it. A file installed from a snapshot is
//! new, so compact already.

use crate::core::file::Space;
use redb::{CompactionMode, Database};
use std::path::Path;

/// Opens (or creates) the database file at `path`, with a page cache of `cache_bytes`.
pub fn open(path: &Path, cache_bytes: u64) -> Result<Database, String> {
    redb::Builder::new().set_cache_size(usize::try_from(cache_bytes).unwrap_or(usize::MAX)).create(path).map_err(|e| e.to_string())
}

/// How much of the file at `path`, open as `db`, is free. (It begins a write transaction,
/// so it waits for one in progress.)
pub fn space(db: &Database, path: &Path) -> Result<Space, String> {
    let txn = db.begin_write().map_err(|e| e.to_string())?;
    let stats = txn.stats().map_err(|e| e.to_string())?;
    txn.abort().map_err(|e| e.to_string())?;
    let file_bytes = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    Ok(Space { file_bytes, used_bytes: stats.allocated_pages() * stats.page_size() as u64 })
}

/// Compacts the file at `path`, open as `db` (nothing else may be using it): returns its
/// space before and after. `maximum` also packs partly filled pages (slower; inserts are
/// slower afterwards until pages split again).
pub fn compact_file(db: &mut Database, path: &Path, maximum: bool) -> Result<(Space, Space), String> {
    let before = space(db, path)?;
    let mode = if maximum { CompactionMode::Maximum } else { CompactionMode::Balanced };
    db.compact(mode).map_err(|e| format!("compacting {}: {e}", path.display()))?;
    Ok((before, space(db, path)?))
}
