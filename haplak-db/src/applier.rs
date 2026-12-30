//! The applier: one thread per database, the only writer to it. It follows haplak-consensus's
//! decided log (`NodeHandle::subscribe`) and applies every command by the pure rules,
//! in order.
//!
//! - **Batches.** It takes every slot already waiting (up to [`MAX_BATCH`]) into one redb
//!   write transaction, so it commits once per slot under light load and far less often
//!   while catching up or replaying. Each commit also records `next_slot` and `next_index`,
//!   so the data and the position it reflects always change together.
//! - **Durability.** Commits are `Durability::None` (kept by this process, not yet
//!   synced), except one every `durable_every`, and a last one on shutdown, which are
//!   `Durability::Immediate` and make everything before them durable. Those also save
//!   redb's allocator state (*quick-repair*), so after a crash redb reopens at once instead
//!   of walking every B-tree (on a large file, far longer than a start may take). After a crash, redb
//!   reopens at its last durable commit, and the applier resumes from the `next_slot` that
//!   commit recorded: nothing is applied twice or skipped.
//! - **Outcomes.** A command submitted with a key (every command haplak-db submits has
//!   one) has its outcome kept, in redb for the last [`OUTCOMES_KEPT`] and in memory for
//!   waiting callers, so a caller, or a retry after a restart, can learn it.
//! - **Halting.** A command in a format this code does not know, a gap in the log, or a
//!   storage error stops the applier (the transaction it was building is abandoned), and
//!   every waiting caller is told why. It never skips or guesses.
//! - **Compaction.** After a
//!   durable commit, once `compact_every_slots` slots have been applied since the last
//!   compaction (or the log on disk has grown by `compact_every_bytes`, or
//!   `compact_every_minutes` have passed), it lets haplak-consensus
//!   drop the log below the highest slot that is both durable
//!   here and agreed by a quorum's digests. A node whose subscription starts below the
//!   log's base (`Feed::Compacted`) asks for a snapshot; one that arrives
//!   (`Feed::Snapshot`) is imported into a new file, which replaces the database file, and
//!   the applier carries on from the snapshot's slot. Watchers are told they lagged, and
//!   waiting writers find their outcomes in the imported `outcomes` table.

use crate::pure::apply::{apply_command_with, skip, Change, Outcome};
use crate::pure::digest::{self, DIGEST_EVERY};
use crate::store_redb::{RedbStore, ABORTED, LAST_TIME, NEXT_INDEX, NEXT_SLOT, OUTCOMES, OUTCOME_ORDER};
use haplak_consensus::{Feed, LogEvent};
use redb::{Durability, ReadableDatabase, ReadableTable, ReadableTableMetadata};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Most slots applied in one redb write transaction.
pub const MAX_BATCH: usize = 256;
/// Outcomes kept in redb, by command key: as many keys as haplak-consensus remembers
/// (`KEY_LIMIT`), so a retry haplak-consensus still recognises can always learn its outcome.
pub const OUTCOMES_KEPT: u64 = 100_000;
/// Outcomes kept in memory for callers waiting on this node.
const RECENT_KEPT: usize = 10_000;

/// How long the applier waits, with nothing to apply, before publishing its digest at a
/// slot count digests are not usually published at (see `Applier::idle_digest`).
const IDLE_DIGEST_AFTER: Duration = Duration::from_secs(1);

/// A decided command's outcome, and where it landed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    pub slot: u64,
    /// Its global command index: the version of every row it wrote.
    pub index: u64,
    /// The slot's effective time, in ms since the Unix epoch: the same on every node.
    pub time: u64,
    pub outcome: Outcome,
}

#[derive(Default)]
pub(crate) struct State {
    pub next_slot: u64,
    pub next_index: u64,
    recent: HashMap<String, Applied>,
    order: VecDeque<String>,
    /// Why the applier stopped, if it stopped on its own.
    pub halted: Option<String>,
    pub stopped: bool,
    /// The log was compacted past this database: it waits for a snapshot.
    pub needs_snapshot: bool,
    /// A snapshot is being imported.
    pub installing: bool,
    /// Snapshots installed since this database was opened.
    pub installed: u64,
    /// The latest agreed time (ms since 1970) whose every write has been applied here: no
    /// write applied later has an earlier one.
    pub agreed_ms: u64,
}

impl State {
    pub fn outcome(&self, key: &str) -> Option<Applied> {
        self.recent.get(key).cloned()
    }

    fn remember(&mut self, key: String, applied: Applied) {
        if self.recent.insert(key.clone(), applied).is_none() {
            self.order.push_back(key);
            while self.order.len() > RECENT_KEPT {
                if let Some(old) = self.order.pop_front() {
                    self.recent.remove(&old);
                }
            }
        }
    }
}

pub(crate) struct Shared {
    pub state: Mutex<State>,
    pub changed: Condvar,
    /// Who is watching which rows (see [`crate::watch`]).
    pub watchers: Arc<Mutex<crate::watch::Watchers>>,
    /// What a test runs once, between a batch's start and its commit.
    #[cfg(feature = "testing")]
    pub before_commit: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The database file, replaced when a snapshot is installed (a reader that began
    /// before keeps the old file's view until it finishes).
    db: RwLock<Arc<redb::Database>>,
}

impl Shared {
    pub fn new(db: Arc<redb::Database>, next_slot: u64, next_index: u64, agreed_ms: u64) -> Shared {
        let state = State { next_slot, next_index, agreed_ms, ..State::default() };
        Shared {
            state: Mutex::new(state),
            changed: Condvar::new(),
            watchers: Arc::default(),
            #[cfg(feature = "testing")]
            before_commit: Mutex::default(),
            db: RwLock::new(db),
        }
    }

    /// The database file as it is now.
    pub fn db(&self) -> Arc<redb::Database> {
        self.db.read().unwrap().clone()
    }
}

pub(crate) struct Applier {
    /// Where the database file is (a snapshot replaces it).
    pub path: PathBuf,
    pub feed: Receiver<Feed>,
    pub shared: Arc<Shared>,
    pub durable_every: Duration,
    /// Compact after this many slots (0: not by slots).
    pub compact_every_slots: u64,
    /// Or once the log on disk has grown by this many bytes (0: not by bytes).
    pub compact_every_bytes: u64,
    /// And at least this often (0: not by time).
    pub compact_every: Duration,
    /// The digest after the last slot applied, if that slot count isn't one digests are
    /// published at: published once the applier has been idle a while, so that the cluster
    /// can agree on (and compact) the last slots before a quiet spell.
    pub idle_digest: std::cell::Cell<Option<(u64, u64)>>,
    /// redb's page cache, for a file installed from a snapshot.
    pub cache_bytes: u64,
    /// Where the log began when the database opened (its base).
    pub log_base: u64,
    pub stop: Arc<AtomicBool>,
    /// Where to publish the rolling digest and read what the cluster's digests say, and
    /// how to compact the log and install snapshots.
    pub digests: Option<haplak_consensus::DigestHandle>,
}

impl Applier {
    pub fn run(self) {
        let mut last_durable = Instant::now();
        // Whether a non-durable commit has been made since the last durable one.
        let mut dirty = false;
        // The slot the log was last compacted to (or, at first, its base), and its bytes on
        // disk just after.
        let mut compacted_to = self.log_base;
        let mut bytes_at = self.digests.as_ref().map_or(0, |d| d.log_bytes());
        let mut compacted_at = Instant::now();
        let mut last_applied = Instant::now();
        let reason = loop {
            // Asked to stop, it takes one more batch, of what's already waiting: while other nodes
            // write, there's always more to come.
            let stopping = self.stop.load(Ordering::Relaxed);
            let first = match self.feed.recv_timeout(if stopping { Duration::ZERO } else { Duration::from_millis(50) }) {
                Ok(f) => f,
                Err(RecvTimeoutError::Timeout) if !stopping => {
                    // Idle: don't leave the last commits non-durable for long.
                    if dirty && last_durable.elapsed() >= self.durable_every {
                        if let Err(e) = self.commit_durable() {
                            break Some(format!("storage: {e}"));
                        }
                        (dirty, last_durable) = (false, Instant::now());
                    }
                    if !dirty {
                        if last_applied.elapsed() >= IDLE_DIGEST_AFTER
                            && let (Some(d), Some((slots, digest))) = (&self.digests, self.idle_digest.take())
                        {
                            d.publish(slots, digest);
                        }
                        if let Err(e) = self.maybe_compact(&mut compacted_to, &mut bytes_at, &mut compacted_at) {
                            break Some(e);
                        }
                    }
                    continue;
                }
                // Asked to stop, or the node stopped.
                Err(_) => break None,
            };
            let mut slots: Vec<LogEvent> = Vec::new();
            let mut next = Some(first);
            let mut compacted = None;
            let mut snapshot = None;
            let mut agreed = None;
            while let Some(f) = next {
                match f {
                    Feed::Slot(ev) => slots.push(ev),
                    Feed::Compacted { base } => compacted = Some(base),
                    Feed::Snapshot { slot, file } => snapshot = Some((slot, file)),
                    Feed::AgreedTime { time, .. } => agreed = Some(time),
                }
                let more = slots.len() < MAX_BATCH && compacted.is_none() && snapshot.is_none();
                next = if more { self.feed.try_recv().ok() } else { None };
            }
            if !slots.is_empty() {
                last_applied = Instant::now();
                let durable = last_durable.elapsed() >= self.durable_every;
                match self.apply_batch(&slots, durable) {
                    Ok(()) if durable => {
                        (dirty, last_durable) = (false, Instant::now());
                        if let Err(e) = self.maybe_compact(&mut compacted_to, &mut bytes_at, &mut compacted_at) {
                            break Some(e);
                        }
                    }
                    Ok(()) => dirty = true,
                    Err(e) => break Some(e),
                }
            }
            if let Some(time) = agreed {
                // Every slot it follows has been applied just above.
                let mut st = self.shared.state.lock().unwrap();
                st.agreed_ms = st.agreed_ms.max(time);
                self.shared.changed.notify_all();
            }
            if let Some(base) = compacted {
                let Some(d) = &self.digests else {
                    break Some(format!("the log has been compacted past this database (to slot {base}), and it can't ask for a snapshot"));
                };
                self.shared.state.lock().unwrap().needs_snapshot = true;
                self.shared.changed.notify_all();
                d.request_snapshot();
            }
            if let Some((slot, file)) = snapshot {
                // Everything applied before is replaced, so needn't be made durable.
                match self.install(slot, &file) {
                    Ok(()) => (dirty, last_durable, compacted_to) = (false, Instant::now(), slot),
                    Err(e) => break Some(e),
                }
            }
            if stopping {
                break None;
            }
        };
        // Make everything applied so far durable.
        let reason = reason.or_else(|| self.commit_durable().err());
        let mut st = self.shared.state.lock().unwrap();
        st.halted = reason;
        st.stopped = true;
        self.shared.changed.notify_all();
        drop(st);
        self.shared.watchers.lock().unwrap().stop();
    }

    fn commit_durable(&self) -> Result<(), String> {
        let mut txn = self.shared.db().begin_write().map_err(|e| e.to_string())?;
        txn.set_quick_repair(true);
        txn.commit().map_err(|e| e.to_string())
    }

    /// With everything durable: compacts the log once `compact_every_slots` slots have been
    /// applied since the last compaction, or the log on disk has grown by
    /// `compact_every_bytes`, or `compact_every` has passed, up to the highest slot that is
    /// durable here and that a quorum's digests (this node's included) agree on. A node that
    /// hasn't heard a quorum agree, or was outvoted, doesn't compact. By time, it compacts
    /// even with nothing new applied: the tail haplak-consensus keeps is bounded by time too.
    fn maybe_compact(&self, compacted_to: &mut u64, bytes_at: &mut u64, compacted_at: &mut Instant) -> Result<(), String> {
        let Some(d) = &self.digests else { return Ok(()) };
        let durable = self.shared.state.lock().unwrap().next_slot;
        let by_slots = self.compact_every_slots > 0 && durable >= compacted_to.saturating_add(self.compact_every_slots);
        let by_bytes = self.compact_every_bytes > 0 && d.log_bytes().saturating_sub(*bytes_at) >= self.compact_every_bytes;
        let by_time = !self.compact_every.is_zero() && compacted_at.elapsed() >= self.compact_every;
        if !by_slots && !by_bytes && !by_time {
            return Ok(());
        }
        *compacted_at = Instant::now();
        let Some(agreed) = d.agreed_through() else { return Ok(()) };
        let upto = durable.min(agreed);
        if upto <= *compacted_to && !by_time {
            return Ok(());
        }
        d.compact_log(upto).map_err(|e| format!("compacting the log: {e}"))?;
        *compacted_to = upto.max(*compacted_to);
        *bytes_at = d.log_bytes();
        Ok(())
    }

    /// Installs the snapshot at `slot` in `file`: imports it into a new file beside the
    /// database's, renames that over it, and carries on from `slot`. A crash part-way leaves
    /// the old file (and haplak-consensus asks for a snapshot again) or the new one (already
    /// complete and durable).
    fn install(&self, slot: u64, file: &Path) -> Result<(), String> {
        let behind = self.shared.state.lock().unwrap().next_slot < slot;
        if behind {
            self.shared.state.lock().unwrap().installing = true;
            self.shared.changed.notify_all();
            let result = self.import(slot, file);
            let mut st = self.shared.state.lock().unwrap();
            st.installing = false;
            let (next_slot, next_index, time) = result?;
            (st.next_slot, st.next_index) = (next_slot, next_index);
            st.agreed_ms = st.agreed_ms.max(time);
            st.needs_snapshot = false;
            st.installed += 1;
        }
        // Watchers missed the slots the snapshot skipped: they read afresh.
        if behind {
            let next_slot = self.shared.state.lock().unwrap().next_slot;
            self.shared.watchers.lock().unwrap().reset(next_slot);
        }
        if let Some(d) = &self.digests {
            d.snapshot_installed(slot).map_err(|e| format!("installing the snapshot at slot {slot}: {e}"))?;
        }
        self.shared.changed.notify_all();
        Ok(())
    }

    /// Imports the dump at `file` into a new database file and puts it in place: returns
    /// where it is (`next_slot`, `next_index`, and the last slot's agreed time).
    fn import(&self, slot: u64, file: &Path) -> Result<(u64, u64, u64), String> {
        let fail = |e: std::io::Error| format!("installing the snapshot at slot {slot}: {e}");
        let mut new = self.path.clone().into_os_string();
        new.push(".new");
        let new = PathBuf::from(new);
        match std::fs::remove_file(&new) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(fail(e)),
            _ => {}
        }
        let dumped = crate::dump::import_dump(file, &new).map_err(fail)?;
        if dumped.header.slot != slot {
            let _ = std::fs::remove_file(&new);
            return Err(format!("the snapshot said slot {slot}, but its dump is at slot {}", dumped.header.slot));
        }
        std::fs::rename(&new, &self.path).map_err(fail)?;
        let dir = self.path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::File::open(dir).and_then(|d| d.sync_all()).map_err(fail)?;
        let db = Arc::new(crate::file::open(&self.path, self.cache_bytes).map_err(|e| fail(std::io::Error::other(e)))?);
        let position = {
            let txn = db.begin_read().map_err(|e| e.to_string())?;
            let meta = txn.open_table(crate::store_redb::META).map_err(|e| e.to_string())?;
            let get = |k: &str| meta.get(k).map(|v| v.map_or(0, |v| v.value())).map_err(|e| e.to_string());
            (get(NEXT_SLOT)?, get(NEXT_INDEX)?, get(LAST_TIME)?)
        };
        *self.shared.db.write().unwrap() = db;
        Ok(position)
    }

    fn apply_batch(&self, slots: &[LogEvent], durable: bool) -> Result<(), String> {
        let db = self.shared.db();
        let mut txn = db.begin_write().map_err(|e| format!("storage: {e}"))?;
        if durable {
            txn.set_quick_repair(true);
        } else {
            txn.set_durability(Durability::None).map_err(|e| format!("storage: {e}"))?;
        }
        let mut done: Vec<(String, Applied)> = Vec::new();
        let mut publish: Vec<(u64, u64)> = Vec::new();
        // The rows each slot changed, for watchers. (Collected even if nobody watches yet: a page
        // may, and read what was there before, while this is being committed.)
        let mut changed: Vec<(u64, Vec<Change>)> = Vec::new();
        // The positions of commands that did not commit, by slot (for change exports).
        let mut aborted: Vec<(u64, Vec<u32>)> = Vec::new();
        let (next_slot, next_index) = {
            let mut store = RedbStore::new(&txn);
            let mut next_slot = store.meta(NEXT_SLOT).unwrap_or(0);
            let mut next_index = None;
            let mut rolling = store.digest();
            for ev in slots {
                if ev.slot < next_slot {
                    continue; // already applied: the subscription began before our position
                }
                if ev.slot > next_slot {
                    return Err(format!("the log skipped from slot {next_slot} to {}", ev.slot));
                }
                let mut outcomes: Vec<Option<Outcome>> = Vec::with_capacity(ev.entry.cmds.len());
                let mut slot_changes: Vec<Change> = Vec::new();
                for (i, cmd) in ev.entry.cmds.iter().enumerate() {
                    let index = ev.index + i as u64;
                    if ev.duplicates.get(i).copied().unwrap_or(false) {
                        skip(&mut store, index);
                        outcomes.push(None);
                        continue;
                    }
                    let outcome = match apply_command_with(&mut store, index, ev.time, &cmd.text, Some(&mut slot_changes)) {
                        Ok(o) => o,
                        Err(halt) => return Err(format!("slot {}: {halt}", ev.slot)),
                    };
                    if outcome != Outcome::Committed {
                        match aborted.last_mut() {
                            Some((s, positions)) if *s == ev.slot => positions.push(i as u32),
                            _ => aborted.push((ev.slot, vec![i as u32])),
                        }
                    }
                    if let Some(key) = &cmd.key {
                        done.push((key.clone(), Applied { slot: ev.slot, index, time: ev.time, outcome: outcome.clone() }));
                    }
                    outcomes.push(Some(outcome));
                }
                let applied: Vec<digest::Applied> = outcomes
                    .iter()
                    .zip(&ev.entry.cmds)
                    .map(|(o, c)| o.as_ref().map_or(digest::Applied::Duplicate, |o| digest::Applied::Done(o, &c.text)))
                    .collect();
                rolling = digest::roll(&rolling, ev.slot, ev.time, ev.index, &applied);
                if !slot_changes.is_empty() {
                    changed.push((ev.slot, slot_changes));
                }
                next_slot = ev.slot + 1;
                if next_slot.is_multiple_of(DIGEST_EVERY) {
                    publish.push((next_slot, digest::short(&rolling)));
                    self.idle_digest.set(None);
                } else {
                    self.idle_digest.set(Some((next_slot, digest::short(&rolling))));
                }
                next_index = Some(ev.index + ev.entry.cmds.len() as u64);
                store.set_meta(NEXT_SLOT, next_slot);
                store.set_meta(LAST_TIME, ev.time);
            }
            store.set_digest(&rolling);
            if let Some(e) = store.error() {
                return Err(format!("storage: {e}"));
            }
            (next_slot, next_index)
        };
        record_outcomes(&txn, &done).map_err(|e| format!("storage: {e}"))?;
        record_aborted(&txn, &aborted).map_err(|e| format!("storage: {e}"))?;
        #[cfg(feature = "testing")]
        if let Some(f) = self.shared.before_commit.lock().unwrap().take() {
            f();
        }
        txn.commit().map_err(|e| format!("storage: {e}"))?;
        if !changed.is_empty() {
            let mut watchers = self.shared.watchers.lock().unwrap();
            for (slot, changes) in changed {
                watchers.deliver(slot, changes);
            }
        }
        if let Some(d) = &self.digests {
            for (slots, digest) in publish {
                d.publish(slots, digest);
            }
            if let haplak_consensus::Verdict::Outvoted { slots, .. } = d.verdict() {
                return Err(format!(
                    "this database differs from a quorum's after slot {}: stop, delete its file, and start again to rebuild it (from a peer's snapshot, or the log)",
                    slots.saturating_sub(1)
                ));
            }
        }

        let mut st = self.shared.state.lock().unwrap();
        st.next_slot = next_slot;
        if let Some(ev) = slots.last() {
            st.agreed_ms = st.agreed_ms.max(ev.time);
        }
        if let Some(n) = next_index {
            st.next_index = n;
        }
        for (key, applied) in done {
            st.remember(key, applied);
        }
        self.shared.changed.notify_all();
        Ok(())
    }
}

/// Writes dumps of this database for peers that need a snapshot (haplak-consensus runs it in a
/// thread of its own; the applier carries on meanwhile). It holds the database weakly: the
/// node outlives it, and the file must close when the `Database` goes.
pub(crate) struct DumpSource {
    pub shared: std::sync::Weak<Shared>,
}

/// Dumps written by this process, to name them.
static DUMPS: AtomicU64 = AtomicU64::new(0);

impl haplak_consensus::SnapshotSource for DumpSource {
    fn tracks_items(&self) -> bool {
        true
    }

    /// The blobs rows hold in `shard`, from `blob_refs`, as of the slot applied;
    /// none while the database isn't following the log.
    fn live_items(&self, shard: u8) -> std::io::Result<Option<(u64, Vec<haplak_consensus::Commitment>)>> {
        use crate::store_redb::{META, BLOB_REFS};
        let Some(shared) = self.shared.upgrade() else { return Ok(None) };
        {
            let st = shared.state.lock().unwrap();
            if st.halted.is_some() || st.needs_snapshot || st.installing {
                return Ok(None);
            }
        }
        let db = shared.db();
        drop(shared);
        let fail = |e: &dyn std::fmt::Display| std::io::Error::other(e.to_string());
        let txn = db.begin_read().map_err(|e| fail(&e))?;
        let slot = match txn.open_table(META) {
            Ok(t) => {
                let get = |k: &str| t.get(k).map(|v| v.map_or(0, |v| v.value())).map_err(|e| fail(&e));
                get(NEXT_SLOT)?
            }
            Err(redb::TableError::TableDoesNotExist(_)) => 0,
            Err(e) => return Err(fail(&e)),
        };
        let t = match txn.open_table(BLOB_REFS) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Some((slot, Vec::new()))),
            Err(e) => return Err(fail(&e)),
        };
        let from = [shard];
        let to = shard.checked_add(1).map(|n| [n]);
        use std::ops::Bound;
        let end = to.as_ref().map_or(Bound::Unbounded, |t| Bound::Excluded(t.as_slice()));
        let range = t.range((Bound::Included(from.as_slice()), end)).map_err(|e| fail(&e))?;
        let mut items = Vec::new();
        for entry in range {
            let (k, _) = entry.map_err(|e| fail(&e))?;
            if let Ok(c) = <[u8; 32]>::try_from(k.value()) {
                items.push(haplak_consensus::Commitment(c));
            }
        }
        Ok(Some((slot, items)))
    }

    fn write_dump(&self, dir: &Path) -> std::io::Result<(u64, PathBuf)> {
        let Some(shared) = self.shared.upgrade() else { return Err(std::io::Error::other("the database has closed")) };
        {
            let st = shared.state.lock().unwrap();
            if let Some(why) = &st.halted {
                return Err(std::io::Error::other(format!("the database has stopped: {why}")));
            }
            if st.needs_snapshot || st.installing {
                return Err(std::io::Error::other("the database is waiting for a snapshot itself"));
            }
        }
        let db = shared.db();
        drop(shared);
        let path = dir.join(format!("dump-{}.data", DUMPS.fetch_add(1, Ordering::Relaxed)));
        let written = std::fs::File::create(&path).and_then(|f| crate::dump::write_dump(&*db, f));
        match written {
            Ok(d) => Ok((d.header.slot, path)),
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                Err(e)
            }
        }
    }
}

fn record_aborted(txn: &redb::WriteTransaction, aborted: &[(u64, Vec<u32>)]) -> Result<(), redb::Error> {
    if aborted.is_empty() {
        return Ok(());
    }
    let mut t = txn.open_table(ABORTED)?;
    for (slot, positions) in aborted {
        let bytes: Vec<u8> = positions.iter().flat_map(|p| p.to_be_bytes()).collect();
        t.insert(*slot, bytes.as_slice())?;
    }
    Ok(())
}

fn record_outcomes(txn: &redb::WriteTransaction, done: &[(String, Applied)]) -> Result<(), redb::Error> {
    if done.is_empty() {
        return Ok(());
    }
    let mut outcomes = txn.open_table(OUTCOMES)?;
    let mut order = txn.open_table(OUTCOME_ORDER)?;
    for (key, applied) in done {
        let json = serde_json::to_vec(applied).expect("an outcome always serialises");
        outcomes.insert(key.as_str(), json.as_slice())?;
        order.insert(applied.index, key.as_str())?;
    }
    while order.len()? > OUTCOMES_KEPT {
        let Some((index, key)) = order.pop_first()? else { break };
        let (index, key) = (index.value(), key.value().to_string());
        // Forget the outcome only if it is still this command's (a key is never reused, but
        // be safe).
        let mine = outcomes.get(key.as_str())?.and_then(|v| serde_json::from_slice::<Applied>(v.value()).ok()).is_some_and(|a| a.index == index);
        if mine {
            outcomes.remove(key.as_str())?;
        }
    }
    Ok(())
}

/// An outcome kept in redb.
pub(crate) fn stored_outcome(db: &redb::Database, key: &str) -> Result<Option<Applied>, String> {
    use redb::ReadableDatabase;
    let txn = db.begin_read().map_err(|e| e.to_string())?;
    let t = match txn.open_table(OUTCOMES) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let Some(v) = t.get(key).map_err(|e| e.to_string())? else { return Ok(None) };
    serde_json::from_slice(v.value()).map(Some).map_err(|e| e.to_string())
}
