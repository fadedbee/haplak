//! What an export reads: a consistent snapshot of the tables, the blobs, and (for changes)
//! the decided log with what committed. Either from a running [`Database`], or from a
//! stopped node's files, read without changing anything.

use crate::pure::columns::Blobs;
use crate::Error;
use haplak_db::pure::store::Snapshot;
use haplak_db::{Database, RedbSnapshot};
use haplak_consensus::Commitment;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

enum Store<'a> {
    Online(&'a haplak_consensus::Blobs),
    Offline(haplak_consensus::BlobReader),
}

/// The blobs, as the exporting node holds them.
pub struct Items<'a> {
    store: Store<'a>,
    /// Where blobs are copied, for a backup.
    copy_to: Option<PathBuf>,
}

/// A consistent view of a database to export from.
pub struct Source<'a> {
    pub(crate) snap: RedbSnapshot,
    pub(crate) items: Items<'a>,
    pub(crate) cluster: String,
}

impl<'a> Source<'a> {
    /// The database as this node has applied it now (one read transaction).
    pub fn online(db: &'a Database) -> Result<Source<'a>, Error> {
        Ok(Source { snap: db.snapshot()?, items: Items::online(db), cluster: db.node().status().snapshot().cluster })
    }

    /// A stopped node's database file and data directory (its node's `data_dir`).
    pub fn offline(db_path: &Path, data_dir: &Path, cluster: &str) -> Result<Source<'static>, Error> {
        let db = redb::ReadOnlyDatabase::open(db_path).map_err(|e| Error::Refused(format!("{}: {e} (is its node still running?)", db_path.display())))?;
        let snap = RedbSnapshot::new(&db).map_err(Error::Storage)?;
        Ok(Source { snap, items: Items { store: Store::Offline(haplak_consensus::BlobReader::open(data_dir)?), copy_to: None }, cluster: cluster.to_string() })
    }

    /// Copy the blobs rows name into `dir` (for a backup).
    pub fn with_blobs(mut self, dir: PathBuf) -> Self {
        self.items.copy_to = Some(dir);
        self
    }

    /// The slots applied: the export reflects every slot below this.
    pub fn next_slot(&self) -> u64 {
        self.snap.next_slot()
    }

    pub fn schema(&self) -> haplak_db::Schema {
        self.snap.schema()
    }
}

impl<'a> Items<'a> {
    /// A running database's blobs (without holding a read transaction, unlike a [`Source`]:
    /// for the live stream).
    pub fn online(db: &'a Database) -> Items<'a> {
        Items { store: Store::Online(db.node().blobs()), copy_to: None }
    }
}

impl Blobs for Items<'_> {
    fn copy(&mut self, hex: &str) -> Result<(), String> {
        let Some(dir) = &self.copy_to else { return Ok(()) };
        let c = Commitment::from_hex(hex).ok_or_else(|| format!("not a commitment: {hex:?}"))?;
        let opened = match &self.store {
            Store::Online(s) => s.open_file(&c),
            Store::Offline(r) => r.open_file(&c),
        }
        .map_err(|e| e.to_string())?;
        let Some((_, mut file)) = opened else {
            return Err(format!("blob {hex} isn't held on this node yet (it is being fetched): export again shortly"));
        };
        crate::private::directory(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let to = dir.join(hex);
        if !to.exists() {
            let tmp = dir.join(format!("{hex}.part"));
            let mut out = crate::private::file(&tmp).map_err(|e| e.to_string())?;
            std::io::copy(&mut file, &mut out).map_err(|e| e.to_string())?;
            std::fs::rename(&tmp, &to).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// One decided slot, with which of its commands committed.
pub(crate) struct SlotEvent {
    pub slot: u64,
    /// Effective time, ms since the Unix epoch.
    pub time: u64,
    /// Each command's text, and whether it committed (not a duplicate, not aborted).
    pub cmds: Vec<(String, bool)>,
}

/// Where the decided log comes from.
pub(crate) enum LogFrom<'a> {
    /// A running database: haplak-consensus's subscription, each slot once the applier has applied it;
    /// with a flag that ends a wait for new slots (the live stream).
    Online(&'a Database, Option<Arc<AtomicBool>>),
    /// A stopped node's log (`log/*.jsonl`), with what its database file recorded about which
    /// commands didn't commit (read up front: one process can open a database file once).
    Offline { log: Box<haplak_consensus::Log>, aborted: BTreeMap<u64, Vec<u32>>, aborted_from: u64, applied: u64 },
}

fn too_early(from: u64) -> Error {
    Error::Refused(format!("changes before slot {from} can't be exported (which commands committed wasn't recorded then): take a snapshot"))
}

fn compacted(base: u64) -> Error {
    Error::Refused(format!("changes before slot {base} have been compacted out of the log: take a snapshot"))
}

impl LogFrom<'_> {
    /// A stopped node's log, and the outcomes `snap` (its database file) recorded.
    pub fn offline(log: haplak_consensus::Log, snap: &RedbSnapshot, since: u64) -> Result<LogFrom<'static>, Error> {
        let aborted_from = snap.aborted_from().map_err(Error::Storage)?;
        let applied = snap.next_slot().min(log.len());
        let mut aborted = BTreeMap::new();
        for slot in since.max(aborted_from)..applied {
            let a = snap.aborted(slot).map_err(Error::Storage)?;
            if !a.is_empty() {
                aborted.insert(slot, a);
            }
        }
        Ok(LogFrom::Offline { log: Box::new(log), aborted, aborted_from, applied })
    }

    /// Calls `f` with each slot from `since` up to `end` (or for ever, with `None`), in
    /// order. `f` returns `false` to stop.
    pub fn each(&self, since: u64, end: Option<u64>, f: &mut dyn FnMut(SlotEvent) -> Result<bool, Error>) -> Result<(), Error> {
        match self {
            LogFrom::Offline { log, aborted, aborted_from, applied } => {
                if since < *aborted_from {
                    return Err(too_early(*aborted_from));
                }
                if since < log.first() {
                    return Err(compacted(log.first()));
                }
                let end = end.unwrap_or(*applied).min(*applied);
                for slot in since..end {
                    let entry = log.get(slot).expect("below the log's length");
                    let dups = log.flags(slot);
                    let none = Vec::new();
                    let aborted = aborted.get(&slot).unwrap_or(&none);
                    let cmds = entry.cmds.iter().enumerate().map(|(i, c)| (c.text.clone(), !dups.get(i).copied().unwrap_or(false) && !aborted.contains(&(i as u32)))).collect();
                    if !f(SlotEvent { slot, time: log.time_of(slot).unwrap_or(0), cmds })? {
                        break;
                    }
                }
                Ok(())
            }
            LogFrom::Online(db, stop) => {
                if end.is_some_and(|e| since >= e) {
                    return Ok(());
                }
                let feed = db.node().subscribe(since);
                let mut snap: Option<RedbSnapshot> = None;
                let mut checked = false;
                loop {
                    let ev = match feed.recv_timeout(Duration::from_millis(200)) {
                        Ok(haplak_consensus::Feed::Slot(ev)) => ev,
                        Ok(haplak_consensus::Feed::Compacted { base }) => return Err(compacted(base)),
                        Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            if stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) {
                                return Ok(());
                            }
                            continue;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(Error::Refused("the node stopped".into())),
                    };
                    if end.is_some_and(|e| ev.slot >= e) {
                        return Ok(());
                    }
                    // Wait until the applier has applied the slot, so its outcomes are recorded.
                    loop {
                        match db.wait_applied(ev.slot + 1, Duration::from_secs(1)) {
                            Ok(()) => break,
                            // Not yet: wait again (the applier is busy, or the cluster is).
                            Err(haplak_db::Error::Node(_)) if !stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) => continue,
                            Err(haplak_db::Error::Node(_)) => return Ok(()),
                            Err(e) => return Err(e.into()),
                        }
                    }
                    if snap.as_ref().is_none_or(|s| s.next_slot() <= ev.slot) {
                        snap = Some(db.snapshot()?);
                    }
                    let s = snap.as_ref().expect("just taken");
                    if !checked {
                        let from = s.aborted_from().map_err(Error::Storage)?;
                        if since < from {
                            return Err(too_early(from));
                        }
                        checked = true;
                    }
                    let aborted = s.aborted(ev.slot).map_err(Error::Storage)?;
                    let cmds = ev
                        .entry
                        .cmds
                        .iter()
                        .enumerate()
                        .map(|(i, c)| (c.text.clone(), !ev.duplicates.get(i).copied().unwrap_or(false) && !aborted.contains(&(i as u32))))
                        .collect();
                    let last = end.is_some_and(|e| ev.slot + 1 >= e);
                    if !f(SlotEvent { slot: ev.slot, time: ev.time, cmds })? || last {
                        return Ok(());
                    }
                }
            }
        }
    }
}

