//! The blob store: files (blobs) kept beside the log, in the data directory.
//!
//! | Path | What |
//! |---|---|
//! | `blobs/<ab>/<c>.data`, `blobs/<ab>/<c>.manifest` | blobs a decided slot names, in 256 subdirectories by the commitment's first two hex digits (`ab`), so no directory holds millions of files |
//! | `incoming/<c>.data`, `.manifest` | uploads held for a fact not yet decided |
//! | `incoming/part-<node>-<id>.data` | uploads still arriving (from that node) |
//! | `fetch/<c>.data` | a missing blob being fetched from a peer |
//!
//! Each finished item is written in full, synced, then renamed into place,
//! so a crash never leaves a half-written item under its real name.  The
//! files are the record of which items are held: nothing lists every item
//! in memory, so a billion of them cost no memory and no start-up time.
//!
//! At start-up the store deletes every partial transfer and every upload
//! older than `incoming_hours`; it promotes uploads a decided
//! slot (in the log's hot window) names, and notes which named items it
//! lacks, to fetch them.  It doesn't list `blobs/`.  A **background
//! sweep** ([`Sweeper`]) does that, a shard at a time and paced, comparing
//! the items held with the **live** ones: those the application's state
//! references ([`crate::SnapshotSource::live_items`]), or, for an
//! application that doesn't say, those the log names.  It deletes damaged
//! items, and items no longer referenced once they have been so for
//! `orphan_grace_minutes` (and their files are older than that): the only
//! way a blob goes.  It notes live items not held as missing, to fetch them.
//! A data directory an older Haplak wrote (with `erased.jsonl` or `sealed/`) is refused.
//!
//! The store is shared (behind a lock) by the protocol loop, which writes
//! decided items and handles peers' transfers, and by the node's handle,
//! whose callers read items and upload files.

use crate::pure::blob::{piece_count, Commitment, Item, Manifest, PIECE};
use crate::pure::types::{Entry, NodeId};
use crate::storage::write_atomic;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

/// Where an item stands on this node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemState {
    /// Held, in `blobs/` (or, for an upload not yet decided, `incoming/`).
    Present,
    /// Named by a decided slot but not held here yet: being fetched.
    Missing,
    /// Not known here at all.
    Unknown,
}

/// What [`Blobs::read`] found.
#[derive(Debug)]
pub enum Content {
    Present(Vec<u8>),
    Missing,
}

/// Counts of what the store holds, for status pages.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct BlobCounts {
    pub blobs: u64,
    pub blob_bytes: u64,
    pub incoming: u64,
    pub incoming_bytes: u64,
    pub missing: u64,
    /// Passes the background sweep has finished (the counts of blobs
    /// are complete once it has finished one), and items it deleted as no
    /// longer live.
    pub sweeps: u64,
    pub orphans_deleted: u64,
}

/// A peer's answer to an upload's finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinishReply {
    Held(Commitment),
    Want { pieces: Vec<u32>, restart: bool },
    Refused(String),
}

#[derive(Debug)]
struct Uploaded {
    len: u64,
    since: SystemTime,
}

#[derive(Debug)]
struct Part {
    pieces: BTreeSet<u32>,
    bytes: u64,
}

struct Inner {
    /// Items held in `blobs/`, and their bytes: as the background sweep
    /// last counted them, adjusted as items come and go.
    blob_count: u64,
    blob_bytes: u64,
    /// While a pass of the sweep is under way, the items that have come since it began and that it
    /// hasn't counted, and their bytes: they may be in a shard that it has finished with.
    uncounted: Option<HashMap<Commitment, u64>>,
    sweeps: u64,
    orphans_deleted: u64,
    /// The items the log names, kept while the application doesn't track
    /// its live items itself (see [`Blobs::forget_named`]).
    named: Option<HashSet<Commitment>>,
    incoming: HashMap<Commitment, Uploaded>,
    missing: BTreeSet<Commitment>,
    /// Uploads arriving, by (sender, id); this node's own included.
    parts: HashMap<(NodeId, u64), Part>,
    /// Uploads abandoned (cancelled).
    dead: HashSet<(NodeId, u64)>,
    /// Told the commitment of each item that arrives by fetching.
    listeners: Vec<Arc<dyn Fn(Commitment) + Send + Sync>>,
}

/// The store; clones share it.
#[derive(Clone)]
pub struct Blobs {
    inner: Arc<Mutex<Inner>>,
    dir: PathBuf,
    fsync: bool,
    pub max_bytes: u64,
    pub incoming_hours: u64,
    pub min_free_bytes: u64,
}


fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// A blob's subdirectory: the first two hex digits of its name.
fn shard(name: &str) -> &str {
    name.get(..2).filter(|s| s.chars().all(|c| c.is_ascii_hexdigit())).unwrap_or("00")
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Refuses a data directory an older Haplak wrote (with `erased.jsonl` or `sealed/`).
fn refuse_older(dir: &Path) -> io::Result<()> {
    for old in ["erased.jsonl", "sealed"] {
        if dir.join(old).exists() {
            return Err(io::Error::other(format!("{}: from an older Haplak (it has {old}): start a new data directory", dir.display())));
        }
    }
    Ok(())
}

/// Reads a data directory's blobs without changing anything (no
/// sweep, no directories created), for tools that inspect a stopped node.
pub struct BlobReader {
    dir: PathBuf,
}

impl BlobReader {
    pub fn open(dir: &Path) -> io::Result<BlobReader> {
        refuse_older(dir)?;
        Ok(BlobReader { dir: dir.to_path_buf() })
    }

    /// Item `c`'s manifest and data file, decided (in `blobs/`).
    fn open_item(&self, c: &Commitment) -> io::Result<Option<(Manifest, File)>> {
        let hex = c.hex();
        let base = self.dir.join("blobs").join(shard(&hex));
        let manifest = match fs::read(base.join(format!("{hex}.manifest"))) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let m = Manifest::from_bytes(&manifest).ok_or_else(|| io::Error::other("bad manifest"))?;
        Ok(Some((m, File::open(base.join(format!("{hex}.data")))?)))
    }

    /// Item `c`'s whole content (for small values), checked against its manifest.
    pub fn read(&self, c: &Commitment) -> io::Result<Content> {
        let Some((m, mut f)) = self.open_item(c)? else { return Ok(Content::Missing) };
        let mut data = Vec::with_capacity(m.len as usize);
        f.read_to_end(&mut data)?;
        Ok(if m.check(&data) { Content::Present(data) } else { Content::Missing })
    }

    /// Item `c` as a file to stream, and its length.
    pub fn open_file(&self, c: &Commitment) -> io::Result<Option<(u64, File)>> {
        Ok(self.open_item(c)?.map(|(m, f)| (m.len, f)))
    }
}

impl Blobs {
    /// Opens (creating) the store in `dir`, sweeping it against `log` as
    /// the module describes.
    pub fn open(dir: &Path, fsync: bool, named: &[Item], cfg: &crate::config::BlobsConfig) -> io::Result<Blobs> {
        refuse_older(dir)?;
        for sub in ["blobs", "incoming", "fetch"] {
            fs::create_dir_all(dir.join(sub))?;
        }
        for shard in 0..=255u8 {
            fs::create_dir_all(dir.join("blobs").join(format!("{shard:02x}")))?;
        }
        let store = Blobs {
            inner: Arc::new(Mutex::new(Inner {
                blob_count: 0,
                blob_bytes: 0,
                uncounted: None,
                sweeps: 0,
                orphans_deleted: 0,
                named: Some(HashSet::new()),
                incoming: HashMap::new(),
                missing: BTreeSet::new(),
                parts: HashMap::new(),
                dead: HashSet::new(),
                listeners: Vec::new(),
            })),
            dir: dir.to_path_buf(),
            fsync,
            max_bytes: cfg.max_bytes,
            incoming_hours: cfg.incoming_hours,
            min_free_bytes: cfg.min_free_bytes,
        };
        store.sweep(named)?;
        Ok(store)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("blobs store lock")
    }

    /// Where file `name` of `sub` lives: a blob in its subdirectory.
    fn path(&self, sub: &str, name: &str) -> PathBuf {
        match sub {
            "blobs" => self.dir.join(sub).join(shard(name)).join(name),
            _ => self.dir.join(sub).join(name),
        }
    }

    /// The directory holding blob `c`'s files (to sync it).
    fn blob_dir(&self, c: &Commitment) -> PathBuf {
        self.dir.join("blobs").join(shard(&c.hex()))
    }

    /// Every file in `sub` (in each subdirectory, for `blobs`).
    fn listing(&self, sub: &str) -> io::Result<Vec<PathBuf>> {
        let dirs: Vec<PathBuf> = match sub {
            "blobs" => (0..=255u8).map(|s| self.dir.join(sub).join(format!("{s:02x}"))).collect(),
            _ => vec![self.dir.join(sub)],
        };
        let mut out = Vec::new();
        for d in dirs {
            for e in fs::read_dir(d)? {
                out.push(e?.path());
            }
        }
        Ok(out)
    }

    /// Item `c`'s length, if it is held in `blobs/` (its manifest and its
    /// data both there).
    fn held_len(&self, c: &Commitment) -> Option<u64> {
        let hex = c.hex();
        if !self.path("blobs", &format!("{hex}.manifest")).exists() {
            return None;
        }
        fs::metadata(self.path("blobs", &format!("{hex}.data"))).ok().map(|m| m.len())
    }

    /// Deletes item `c`'s files in `blobs/`, if any; true if it was held.
    fn remove_held(&self, g: &mut Inner, c: &Commitment) -> io::Result<bool> {
        let Some(len) = self.held_len(c) else {
            let hex = c.hex();
            remove(&self.path("blobs", &format!("{hex}.data")))?;
            remove(&self.path("blobs", &format!("{hex}.manifest")))?;
            return Ok(false);
        };
        let hex = c.hex();
        remove(&self.path("blobs", &format!("{hex}.manifest")))?;
        remove(&self.path("blobs", &format!("{hex}.data")))?;
        g.blob_count = g.blob_count.saturating_sub(1);
        g.blob_bytes = g.blob_bytes.saturating_sub(len);
        if let Some(u) = &mut g.uncounted {
            u.remove(c);
        }
        Ok(true)
    }

    /// Notes item `c` (of `len` bytes) as now held in `blobs/`.
    fn now_held(g: &mut Inner, c: &Commitment, len: u64) {
        g.blob_count += 1;
        g.blob_bytes += len;
        if let Some(u) = &mut g.uncounted {
            u.insert(*c, len);
        }
        g.missing.remove(c);
    }

    /// The start-up sweep.  `named` are the items the log names that a start
    /// knows of: those its hot window names, and (for an application that
    /// doesn't track its live items) those its checkpoint lists for the slots
    /// before.  It never lists `blobs/` (the background sweep does).
    fn sweep(&self, named: &[Item]) -> io::Result<()> {
        let mut g = self.lock();
        let named: HashSet<Commitment> = named.iter().map(|i| i.c).collect();
        // Partial transfers don't survive a restart.
        for sub in ["fetch", "incoming"] {
            for p in self.listing(sub)? {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if sub == "fetch" || name.starts_with("part-") || name.ends_with(".tmp") {
                    remove(&p)?;
                }
            }
        }
        let max_age = Duration::from_secs(self.incoming_hours * 3600);
        for p in self.listing("incoming")? {
            if p.extension().and_then(|x| x.to_str()) != Some("manifest") {
                continue;
            }
            let Some(c) = p.file_stem().and_then(|s| s.to_str()).and_then(Commitment::from_hex) else { continue };
            let manifest = fs::read(&p).ok().and_then(|b| Manifest::from_bytes(&b));
            let data = p.with_extension("data");
            let len = fs::metadata(&data).map(|m| m.len()).ok();
            let ok = manifest.as_ref().is_some_and(|m| m.commitment() == c && Some(m.len) == len);
            let young = fs::metadata(&p).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() < max_age);
            if !ok || !(young || named.contains(&c)) {
                remove(&p)?;
                remove(&data)?;
                continue;
            }
            let since = fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(SystemTime::now());
            g.incoming.insert(c, Uploaded { len: len.unwrap_or(0), since });
        }
        // Anything else in `incoming/` (a file without its manifest, say) is debris.
        for p in self.listing("incoming")? {
            let c = p.file_stem().and_then(|s| s.to_str()).and_then(Commitment::from_hex);
            if !c.is_some_and(|c| g.incoming.contains_key(&c)) {
                remove(&p)?;
            }
        }
        // Named items: uploads are promoted, those not held are missing.
        for c in &named {
            if self.held_len(c).is_none() {
                if g.incoming.contains_key(c) {
                    self.promote(&mut g, c)?;
                } else {
                    g.missing.insert(*c);
                }
            }
        }
        if let Some(set) = g.named.as_mut() {
            set.extend(named.iter().copied());
        }
        Ok(())
    }

    /// The application tracks its live items itself
    /// ([`crate::SnapshotSource::live_items`]): the store stops keeping the
    /// set of items the log names.
    pub fn forget_named(&self) {
        self.lock().named = None;
    }

    /// The items the log names in `shard` (by their commitments' first
    /// byte), while the store keeps them (see [`Blobs::forget_named`]).
    pub fn named_in(&self, shard: u8) -> Option<HashSet<Commitment>> {
        let g = self.lock();
        g.named.as_ref().map(|set| set.iter().filter(|c| c.0[0] == shard).copied().collect())
    }

    fn promote(&self, g: &mut Inner, c: &Commitment) -> io::Result<()> {
        let Some(u) = g.incoming.remove(c) else { return Ok(()) };
        let hex = c.hex();
        fs::rename(self.path("incoming", &format!("{hex}.data")), self.path("blobs", &format!("{hex}.data")))?;
        fs::rename(self.path("incoming", &format!("{hex}.manifest")), self.path("blobs", &format!("{hex}.manifest")))?;
        if self.fsync {
            sync_dir(&self.blob_dir(c))?;
        }
        Self::now_held(g, c, u.len);
        Ok(())
    }

    /// Registers `f`, told of each item that arrives by fetching.
    pub fn on_arrival(&self, f: impl Fn(Commitment) + Send + Sync + 'static) {
        self.lock().listeners.push(Arc::new(f));
    }

    fn arrived(&self, c: Commitment) {
        let listeners = self.lock().listeners.clone();
        for l in listeners {
            l(c);
        }
    }

    /// Where item `c` stands here.
    pub fn state(&self, c: &Commitment) -> ItemState {
        let g = self.lock();
        if g.incoming.contains_key(c) || self.held_len(c).is_some() {
            ItemState::Present
        } else if g.missing.contains(c) {
            ItemState::Missing
        } else {
            ItemState::Unknown
        }
    }

    pub fn counts(&self) -> BlobCounts {
        let g = self.lock();
        BlobCounts {
            blobs: g.blob_count,
            blob_bytes: g.blob_bytes,
            incoming: g.incoming.len() as u64,
            incoming_bytes: g.incoming.values().map(|u| u.len).sum(),
            missing: g.missing.len() as u64,
            sweeps: g.sweeps,
            orphans_deleted: g.orphans_deleted,
        }
    }

    /// The items named by decided slots that this node lacks.
    pub fn missing(&self) -> Vec<Commitment> {
        self.lock().missing.iter().copied().collect()
    }

    /// Whether item `c` is one of them.
    pub(crate) fn is_missing(&self, c: &Commitment) -> bool {
        self.lock().missing.contains(c)
    }

    /// Up to `n` of them, passing over any to `skip`.  It doesn't copy them all, as there may be
    /// very many (on a new node, say).
    pub(crate) fn some_missing(&self, n: usize, skip: impl Fn(&Commitment) -> bool) -> Vec<Commitment> {
        self.lock().missing.iter().filter(|c| !skip(c)).take(n).copied().collect()
    }

    /// Opens item `c`'s data and manifest, blobs or incoming.
    fn open_item(&self, g: &Inner, c: &Commitment) -> io::Result<Option<(Manifest, File)>> {
        let sub = if g.incoming.contains_key(c) {
            "incoming"
        } else if self.held_len(c).is_some() {
            "blobs"
        } else {
            return Ok(None);
        };
        let hex = c.hex();
        let m = Manifest::from_bytes(&fs::read(self.path(sub, &format!("{hex}.manifest")))?).ok_or_else(|| io::Error::other("bad manifest"))?;
        Ok(Some((m, File::open(self.path(sub, &format!("{hex}.data")))?)))
    }

    /// Item `c`'s whole content (for small values).
    pub fn read(&self, c: &Commitment) -> io::Result<Content> {
        let opened = {
            let g = self.lock();
            self.open_item(&g, c)?
        };
        let Some((m, mut f)) = opened else { return Ok(Content::Missing) };
        let mut data = Vec::with_capacity(m.len as usize);
        f.read_to_end(&mut data)?;
        Ok(if m.check(&data) { Content::Present(data) } else { Content::Missing })
    }

    /// Item `c` as a file to stream, and its length.
    pub fn open_file(&self, c: &Commitment) -> io::Result<Option<(u64, File)>> {
        let g = self.lock();
        Ok(self.open_item(&g, c)?.map(|(m, f)| (m.len, f)))
    }

    /// A snapshot's base names these items: uploads held are promoted, and
    /// those not held are noted missing, to fetch from peers.
    pub fn named(&self, items: &[Item]) -> io::Result<()> {
        let mut g = self.lock();
        for item in items {
            if let Some(set) = g.named.as_mut() {
                set.insert(item.c);
            }
            if self.held_len(&item.c).is_some() {
                continue;
            }
            if g.incoming.contains_key(&item.c) {
                self.promote(&mut g, &item.c)?;
            } else {
                g.missing.insert(item.c);
            }
        }
        Ok(())
    }

    /// A decided slot names these items: promotes uploads, and notes what is
    /// missing.  Called before the slot's log line is written.
    pub fn decided(&self, entry: &Entry) -> io::Result<()> {
        self.named(&entry.items().copied().collect::<Vec<_>>())
    }

    /// Deletes uploads older than `incoming_hours`.
    pub fn expire(&self) -> io::Result<()> {
        let mut g = self.lock();
        let max_age = Duration::from_secs(self.incoming_hours * 3600);
        let old: Vec<Commitment> = g.incoming.iter().filter(|(_, u)| u.since.elapsed().unwrap_or_default() >= max_age).map(|(c, _)| *c).collect();
        for c in old {
            g.incoming.remove(&c);
            let hex = c.hex();
            for ext in ["data", "manifest"] {
                remove(&self.path("incoming", &format!("{hex}.{ext}")))?;
            }
        }
        Ok(())
    }

    /// When upload `c` was received, if it is held and not yet decided.
    pub fn incoming_since(&self, c: &Commitment) -> Option<SystemTime> {
        self.lock().incoming.get(c).map(|u| u.since)
    }

    /// Whether the data directory's disk can take `bytes` more.
    pub fn has_room(&self, bytes: u64) -> bool {
        crate::disk::free_bytes(&self.dir).is_ok_and(|free| free.saturating_sub(bytes) >= self.min_free_bytes)
    }

    fn part_path(&self, k: (NodeId, u64), ext: &str) -> PathBuf {
        self.path("incoming", &format!("part-{}-{}.{ext}", k.0, k.1))
    }

    fn drop_part(&self, g: &mut Inner, k: (NodeId, u64)) -> io::Result<()> {
        g.parts.remove(&k);
        g.dead.insert(k);
        remove(&self.part_path(k, "data"))
    }

    /// An upload starts arriving from `from` (or this node).
    pub fn part_begin(&self, from: NodeId, id: u64) -> Result<(), String> {
        let mut g = self.lock();
        let k = (from, id);
        if g.dead.contains(&k) {
            return Err("it was abandoned".into());
        }
        if g.parts.contains_key(&k) {
            return Ok(());
        }
        if !self.has_room(PIECE as u64) {
            return Err("short of disk".into());
        }
        File::create(self.part_path(k, "data")).map_err(|e| e.to_string())?;
        g.parts.insert(k, Part { pieces: BTreeSet::new(), bytes: 0 });
        Ok(())
    }

    /// Piece `index` of an upload arriving.  Silently ignored for an upload
    /// not begun here (its finish then asks for it all again).
    pub fn part_piece(&self, from: NodeId, id: u64, index: u32, data: &[u8]) -> Result<(), String> {
        let mut g = self.lock();
        let k = (from, id);
        let max = self.max_bytes;
        let Some(p) = g.parts.get_mut(&k) else { return Ok(()) };
        if data.len() > PIECE || (index as u64 + 1) * PIECE as u64 > max + PIECE as u64 {
            let _ = self.drop_part(&mut g, k);
            return Err(format!("larger than the {max}-byte limit"));
        }
        if p.pieces.insert(index) {
            p.bytes += data.len() as u64;
        }
        let file = OpenOptions::new().write(true).open(self.part_path(k, "data")).map_err(|e| e.to_string())?;
        file.write_all_at(data, index as u64 * PIECE as u64).map_err(|e| e.to_string())
    }

    /// An upload is complete: checks every piece against `manifest`, and
    /// holds it (durably) in `incoming/`.
    pub fn part_finish(&self, from: NodeId, id: u64, manifest: &Manifest) -> FinishReply {
        let mut g = self.lock();
        let k = (from, id);
        let c = manifest.commitment();
        if g.incoming.contains_key(&c) || self.held_len(&c).is_some() {
            return FinishReply::Held(c);
        }
        if manifest.len > self.max_bytes {
            return FinishReply::Refused(format!("larger than the {}-byte limit", self.max_bytes));
        }
        let Some(part) = g.parts.get(&k) else {
            return if g.dead.contains(&k) { FinishReply::Refused("abandoned".into()) } else { FinishReply::Want { pieces: (0..manifest.pieces.len() as u32).collect(), restart: true } };
        };
        let missing: Vec<u32> = (0..manifest.pieces.len() as u32).filter(|i| !part.pieces.contains(i)).collect();
        if !missing.is_empty() {
            return FinishReply::Want { pieces: missing, restart: false };
        }
        let path = self.part_path(k, "data");
        let checked = (|| -> io::Result<Vec<u32>> {
            let f = OpenOptions::new().read(true).write(true).open(&path)?;
            f.set_len(manifest.len)?;
            let mut bad = Vec::new();
            let mut buf = vec![0u8; PIECE];
            for i in 0..manifest.pieces.len() {
                let len = manifest.piece_len(i).expect("in range");
                f.read_exact_at(&mut buf[..len], i as u64 * PIECE as u64)?;
                if !manifest.check_piece(i, &buf[..len]) {
                    bad.push(i as u32);
                }
            }
            if bad.is_empty() && self.fsync {
                f.sync_all()?;
            }
            Ok(bad)
        })();
        match checked {
            Ok(bad) if !bad.is_empty() => {
                if let Some(p) = g.parts.get_mut(&k) {
                    for i in &bad {
                        p.pieces.remove(i);
                    }
                }
                return FinishReply::Want { pieces: bad, restart: false };
            }
            Err(e) => return FinishReply::Refused(e.to_string()),
            Ok(_) => {}
        }
        let hex = c.hex();
        let done = (|| -> io::Result<()> {
            write_atomic(&self.path("incoming", &format!("{hex}.manifest")), &manifest.bytes(), self.fsync)?;
            fs::rename(&path, self.path("incoming", &format!("{hex}.data")))?;
            if self.fsync {
                sync_dir(&self.dir.join("incoming"))?;
            }
            Ok(())
        })();
        if let Err(e) = done {
            return FinishReply::Refused(e.to_string());
        }
        g.parts.remove(&k);
        g.incoming.insert(c, Uploaded { len: manifest.len, since: SystemTime::now() });
        FinishReply::Held(c)
    }

    /// An upload is abandoned.
    pub fn part_abort(&self, from: NodeId, id: u64) {
        let mut g = self.lock();
        let _ = self.drop_part(&mut g, (from, id));
    }

    /// Whether an upload has been abandoned.
    pub fn part_dead(&self, from: NodeId, id: u64) -> bool {
        self.lock().dead.contains(&(from, id))
    }

    /// Piece `index` of upload part `(from, id)` as written (to send again).
    pub fn part_read(&self, from: NodeId, id: u64, index: u32, len: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        File::open(self.part_path((from, id), "data"))?.read_exact_at(&mut buf, index as u64 * PIECE as u64)?;
        Ok(buf)
    }

    /// Piece `index` of a held item, with its manifest, to send to a peer.
    pub fn piece(&self, c: &Commitment, index: u32) -> io::Result<Option<(Manifest, Vec<u8>)>> {
        let opened = {
            let g = self.lock();
            self.open_item(&g, c)?
        };
        let Some((m, f)) = opened else { return Ok(None) };
        let Some(len) = m.piece_len(index as usize) else { return Ok(None) };
        let mut buf = vec![0u8; len];
        f.read_exact_at(&mut buf, index as u64 * PIECE as u64)?;
        Ok(Some((m, buf)))
    }

    /// A fetched piece (already checked against the manifest) of missing
    /// item `c`; with `last`, the item is complete and moves to `blobs/`.
    pub fn fetched(&self, c: &Commitment, manifest: &Manifest, index: u32, data: &[u8], last: bool) -> io::Result<()> {
        let path = self.path("fetch", &format!("{}.data", c.hex()));
        if !self.lock().missing.contains(c) {
            return Ok(());
        }
        let f = OpenOptions::new().create(true).truncate(index == 0).write(true).open(&path)?;
        f.write_all_at(data, index as u64 * PIECE as u64)?;
        if !last {
            return Ok(());
        }
        if self.fsync {
            f.sync_all()?;
        }
        {
            let mut g = self.lock();
            let hex = c.hex();
            write_atomic(&self.path("blobs", &format!("{hex}.manifest")), &manifest.bytes(), self.fsync)?;
            fs::rename(&path, self.path("blobs", &format!("{hex}.data")))?;
            if self.fsync {
                sync_dir(&self.blob_dir(c))?;
            }
            Self::now_held(&mut g, c, manifest.len);
        }
        self.arrived(*c);
        Ok(())
    }

    /// The directory for this node's own upload `id` (a part file).
    pub fn own_part(&self, me: NodeId, id: u64) -> PathBuf {
        self.part_path((me, id), "data")
    }

    /// This node's own upload is complete: holds it in `incoming/` as `c`.
    pub fn own_finished(&self, me: NodeId, id: u64, manifest: &Manifest) -> io::Result<Commitment> {
        let mut g = self.lock();
        let k = (me, id);
        if g.dead.contains(&k) {
            return Err(io::Error::other("the upload was abandoned"));
        }
        let c = manifest.commitment();
        let hex = c.hex();
        let data = self.part_path(k, "data");
        if self.fsync {
            File::open(&data)?.sync_all()?;
        }
        write_atomic(&self.path("incoming", &format!("{hex}.manifest")), &manifest.bytes(), self.fsync)?;
        fs::rename(&data, self.path("incoming", &format!("{hex}.data")))?;
        if self.fsync {
            sync_dir(&self.dir.join("incoming"))?;
        }
        g.parts.remove(&k);
        g.incoming.insert(c, Uploaded { len: manifest.len, since: SystemTime::now() });
        Ok(c)
    }

    /// The pieces this node holds of an item it sent, for resending.
    pub fn piece_count(&self, c: &Commitment) -> Option<usize> {
        let g = self.lock();
        g.incoming.get(c).map(|u| piece_count(u.len)).or_else(|| self.held_len(c).map(piece_count))
    }

    /// For tests: the paths holding item `c`, if any.
    pub fn files_of(&self, c: &Commitment) -> Vec<PathBuf> {
        let hex = c.hex();
        let mut out = Vec::new();
        for sub in ["blobs", "incoming", "fetch"] {
            for ext in ["data", "manifest"] {
                let p = self.path(sub, &format!("{hex}.{ext}"));
                if p.exists() {
                    out.push(p);
                }
            }
        }
        out
    }
}

/// Files the background sweep checks in one batch, and the pause between
/// batches (so it reads at most about 50 000 files a second), and between
/// passes.
const SWEEP_BATCH: usize = 512;
const SWEEP_PAUSE: Duration = Duration::from_millis(10);
const SWEEP_EVERY: Duration = Duration::from_secs(600);

/// Debris (a data file without its manifest, a leftover `.tmp`) is deleted
/// once this old.
const DEBRIS_AGE: Duration = Duration::from_secs(3600);

/// Where the background sweep has got to.
#[derive(Default)]
pub struct SweepState {
    /// The shard being swept (256: the pass is done).
    shard: u16,
    files: Option<fs::ReadDir>,
    /// The shard's live items (`None`: unknown).
    live: Option<HashSet<Commitment>>,
    /// The shard's items seen so far.
    seen: HashSet<Commitment>,
    /// Items found unreferenced, and when first found so; those seen this pass.
    unreferenced: HashMap<Commitment, Instant>,
    unreferenced_seen: HashSet<Commitment>,
    /// Items and bytes held, counted so far this pass.
    count: u64,
    bytes: u64,
    /// Passes finished, and items deleted as unreferenced, in all.
    pub passes: u64,
    pub deleted: u64,
}

impl SweepState {
    /// Starts a new pass from the first shard.
    pub fn restart(&mut self) {
        let (unreferenced, passes, deleted) = (std::mem::take(&mut self.unreferenced), self.passes, self.deleted);
        *self = SweepState { unreferenced, passes, deleted, ..SweepState::default() };
    }
}

/// What a step of the background sweep did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swept {
    Working,
    PassDone,
}

fn older_than(path: &Path, age: Duration) -> bool {
    fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() >= age)
}

impl Blobs {
    /// One step of the background sweep: checks up to `budget` files of
    /// `blobs/`, carrying on from `st`.  `live(shard)` gives a shard's live
    /// items as it begins (`None`: unknown, so nothing in it is deleted as
    /// unreferenced, or found missing).  Damaged items are deleted (and
    /// fetched again); an item not live is deleted
    /// once it has been found so for `grace` and its file is that old; and
    /// live items not held are noted missing, to fetch.  At the end of a
    /// pass, the counts of items held are set from what it found, and what has come since.
    pub fn sweep_some(&self, st: &mut SweepState, budget: usize, grace: Duration, live: impl FnOnce(u8) -> Option<HashSet<Commitment>>) -> io::Result<Swept> {
        if st.shard > 255 {
            return Ok(Swept::PassDone);
        }
        let shard = st.shard as u8;
        if st.files.is_none() {
            if shard == 0 {
                self.lock().uncounted = Some(HashMap::new());
            }
            st.files = Some(fs::read_dir(self.dir.join("blobs").join(format!("{shard:02x}")))?);
            st.live = live(shard);
            st.seen.clear();
        }
        for _ in 0..budget {
            let Some(e) = st.files.as_mut().expect("open").next() else { return self.shard_done(st) };
            let p = e?.path();
            let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("");
            let c = p.file_stem().and_then(|s| s.to_str()).and_then(Commitment::from_hex);
            match (ext, c) {
                ("manifest", Some(c)) => self.sweep_item(st, &p, c, grace)?,
                ("data", Some(_)) if !p.with_extension("manifest").exists() && older_than(&p, DEBRIS_AGE) => remove(&p)?,
                ("data", Some(_)) => {}
                _ if older_than(&p, DEBRIS_AGE) => remove(&p)?,
                _ => {}
            }
        }
        Ok(Swept::Working)
    }

    fn sweep_item(&self, st: &mut SweepState, p: &Path, c: Commitment, grace: Duration) -> io::Result<()> {
        st.seen.insert(c);
        let data = p.with_extension("data");
        // Its length, if it's whole.
        let whole = || {
            let m = Manifest::from_bytes(&fs::read(p).ok()?)?;
            let len = fs::metadata(&data).ok()?.len();
            (m.commitment() == c && m.len == len).then_some(len)
        };
        let len = whole();
        let mut g = self.lock();
        // One that isn't may have been looked at as it was put here, which is done with the lock held.
        let Some(len) = len.or_else(whole) else {
            // Damaged: deleted, and fetched again.
            self.remove_held(&mut g, &c)?;
            g.missing.insert(c);
            return Ok(());
        };
        if let Some(u) = &mut g.uncounted {
            u.remove(&c);
        }
        if st.live.as_ref().is_none_or(|l| l.contains(&c)) {
            st.unreferenced.remove(&c);
            (st.count, st.bytes) = (st.count + 1, st.bytes + len);
            return Ok(());
        }
        st.unreferenced_seen.insert(c);
        let first = *st.unreferenced.entry(c).or_insert_with(Instant::now);
        if first.elapsed() >= grace && older_than(p, grace) {
            self.remove_held(&mut g, &c)?;
            st.unreferenced.remove(&c);
            st.deleted += 1;
        } else {
            (st.count, st.bytes) = (st.count + 1, st.bytes + len);
        }
        Ok(())
    }

    /// A shard's files are all checked: its live items not held are missing.
    fn shard_done(&self, st: &mut SweepState) -> io::Result<Swept> {
        if let Some(live) = &st.live {
            let mut g = self.lock();
            for c in live {
                if !st.seen.contains(c) && !g.incoming.contains_key(c) && self.held_len(c).is_none() {
                    g.missing.insert(*c);
                }
            }
        }
        st.files = None;
        st.shard += 1;
        if st.shard <= 255 {
            return Ok(Swept::Working);
        }
        let mut g = self.lock();
        let since = g.uncounted.take().unwrap_or_default();
        (g.blob_count, g.blob_bytes) = (st.count + since.len() as u64, st.bytes + since.values().sum::<u64>());
        let seen = std::mem::take(&mut st.unreferenced_seen);
        st.unreferenced.retain(|c, _| seen.contains(c));
        st.passes += 1;
        (g.sweeps, g.orphans_deleted) = (st.passes, st.deleted);
        Ok(Swept::PassDone)
    }
}

/// Where the background sweep learns which items are live: the
/// application's [`SnapshotSource`](crate::SnapshotSource), once one that
/// tracks its items is registered; until then, the items the log names.
pub type LiveSource = Arc<Mutex<Option<Arc<dyn crate::SnapshotSource>>>>;

/// The background sweep's thread: a pass over `blobs/` every
/// `SWEEP_EVERY`, paced; stopped when dropped.
pub struct Sweeper {
    stop: Arc<AtomicBool>,
    again: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Sweeper {
    pub fn spawn(store: Blobs, source: LiveSource, grace: Duration) -> io::Result<Sweeper> {
        let (stop, again) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (s, a) = (stop.clone(), again.clone());
        let thread = std::thread::Builder::new().name("haplak-consensus blobs sweep".into()).spawn(move || {
            let mut st = SweepState::default();
            let live = |shard: u8| -> Option<HashSet<Commitment>> {
                let src = source.lock().expect("source lock").clone();
                match src {
                    Some(src) if src.tracks_items() => match src.live_items(shard) {
                        Ok(Some((_slot, items))) => Some(items.into_iter().collect()),
                        _ => None,
                    },
                    _ => store.named_in(shard),
                }
            };
            while !s.load(Ordering::Relaxed) {
                if a.swap(false, Ordering::Relaxed) {
                    st.restart();
                }
                match store.sweep_some(&mut st, SWEEP_BATCH, grace, live) {
                    Ok(Swept::Working) => std::thread::sleep(SWEEP_PAUSE),
                    Ok(Swept::PassDone) => {
                        let until = Instant::now() + SWEEP_EVERY;
                        while Instant::now() < until && !s.load(Ordering::Relaxed) && !a.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        st.restart();
                    }
                    Err(e) => {
                        eprintln!("the blobs' sweep: {e}");
                        std::thread::sleep(Duration::from_secs(1));
                        st.restart();
                    }
                }
            }
        })?;
        Ok(Sweeper { stop, again, thread: Some(thread) })
    }

    /// Starts a new pass at once (after a snapshot was installed, say).
    pub fn again(&self) {
        self.again.store(true, Ordering::Relaxed);
    }
}

impl Drop for Sweeper {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::types::{CmdId, Command};

    fn store(name: &str) -> (PathBuf, Blobs) {
        let dir = std::env::temp_dir().join(format!("haplak-consensus-sweep-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let s = Blobs::open(&dir, false, &[], &crate::config::BlobsConfig::default()).unwrap();
        (dir, s)
    }

    /// Item `k`'s content and manifest.
    fn content(k: u8) -> (Vec<u8>, Manifest) {
        let data = vec![k; 10];
        let m = Manifest::of([k; crate::pure::blob::NONCE_LEN], &data);
        (data, m)
    }

    /// Items `k`, each uploaded to this node (held in `incoming/`), so held
    /// in `blobs/` as soon as decided.
    fn items(s: &Blobs, ks: &[u8]) -> Vec<Item> {
        ks.iter()
            .map(|&k| {
                let (data, m) = content(k);
                let hex = m.commitment().hex();
                write_atomic(&s.path("incoming", &format!("{hex}.data")), &data, false).unwrap();
                write_atomic(&s.path("incoming", &format!("{hex}.manifest")), &m.bytes(), false).unwrap();
                s.lock().incoming.insert(m.commitment(), Uploaded { len: 10, since: SystemTime::now() });
                Item::new(m.commitment())
            })
            .collect()
    }

    fn decide(s: &Blobs, items: Vec<Item>) {
        let cmd = Command { id: CmdId { node: 0, inc: 1, seq: 1 }, key: None, text: "x".into(), items };
        s.decided(&Entry { by: 0, at: 0, cmds: vec![cmd] }).unwrap();
    }

    /// A whole pass, with `live` giving every shard's live items.
    fn pass(s: &Blobs, st: &mut SweepState, grace: Duration, live: &dyn Fn(u8) -> Option<HashSet<Commitment>>) {
        st.restart();
        while s.sweep_some(st, 7, grace, live).unwrap() == Swept::Working {}
    }

    #[test]
    fn the_sweep_deletes_what_is_no_longer_live_and_finds_what_is_missing() {
        let (dir, s) = store("live");
        let all = items(&s, &[1, 2, 3, 4]);
        decide(&s, all.clone());
        let c: Vec<Commitment> = all.iter().map(|i| i.c).collect();
        let held = |c: &Commitment| s.state(c) == ItemState::Present;
        assert!(c.iter().all(held));
        // Item 3's data is damaged, item 4 isn't live, and a fifth live item isn't held.
        let lost = content(5).1.commitment();
        fs::write(s.path("blobs", &format!("{}.data", c[2].hex())), b"damaged").unwrap();
        let live: HashSet<Commitment> = [c[0], c[1], c[2], lost].into_iter().collect();
        let mut st = SweepState::default();

        // Liveness unknown: nothing goes for being unreferenced, nothing is missing.
        pass(&s, &mut st, Duration::ZERO, &|_| None);
        assert!(held(&c[0]) && held(&c[1]) && held(&c[3]));
        assert!(s.missing().contains(&c[2]), "the damaged item goes, to be fetched again");
        assert!(!s.missing().contains(&lost));

        // With the live items, and no grace: item 4 goes; the lost one is missing.
        decide(&s, items(&s, &[3]));
        pass(&s, &mut st, Duration::ZERO, &|shard| Some(live.iter().filter(|c| c.0[0] == shard).copied().collect()));
        assert!(held(&c[0]) && held(&c[1]) && held(&c[2]) && !held(&c[3]));
        assert!(s.missing().contains(&lost));
        let counts = s.counts();
        assert_eq!((counts.blobs, counts.blob_bytes, counts.sweeps, counts.orphans_deleted), (3, 30, 2, 1));

        // An unreferenced item younger than the grace period stays.
        let young = items(&s, &[6]);
        decide(&s, young.clone());
        pass(&s, &mut st, Duration::from_secs(3600), &|shard| Some(live.iter().filter(|c| c.0[0] == shard).copied().collect()));
        assert!(held(&young[0].c), "kept for the grace period");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn items_that_come_during_a_pass_are_counted_once() {
        let (dir, s) = store("during");
        // Of 60 items, some are bound to be in shards that the pass has finished with, and some in others.
        decide(&s, items(&s, &(0..20).collect::<Vec<u8>>()));
        let mut st = SweepState::default();
        for shard in 0..=255u16 {
            if shard == 128 {
                decide(&s, items(&s, &(20..60).collect::<Vec<u8>>()));
            }
            while st.shard == shard && s.sweep_some(&mut st, 1, Duration::ZERO, |_| None).unwrap() == Swept::Working {}
        }
        let counts = s.counts();
        assert_eq!((counts.sweeps, counts.blobs, counts.blob_bytes), (1, 60, 600));
        pass(&s, &mut st, Duration::ZERO, &|_| None);
        assert_eq!((s.counts().sweeps, s.counts().blobs), (2, 60));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_source_the_items_the_log_names_are_live() {
        let (dir, s) = store("named");
        let named = items(&s, &[7, 8]);
        decide(&s, named.clone());
        let c8 = named[1].c;
        // An item held but never named (a crash before its log line).
        let (data, m) = content(9);
        let stray = m.commitment();
        write_atomic(&s.path("blobs", &format!("{}.data", stray.hex())), &data, false).unwrap();
        write_atomic(&s.path("blobs", &format!("{}.manifest", stray.hex())), &m.bytes(), false).unwrap();
        let mut st = SweepState::default();
        pass(&s, &mut st, Duration::ZERO, &|shard| s.named_in(shard));
        assert_eq!(s.state(&stray), ItemState::Unknown, "a stray item goes");
        assert_eq!(s.state(&c8), ItemState::Present);
        // Once the application tracks its items, the store keeps no list.
        s.forget_named();
        assert_eq!(s.named_in(c8.0[0]), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_data_directory_is_refused() {
        let dir = std::env::temp_dir().join(format!("haplak-consensus-older-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("erased.jsonl"), b"").unwrap();
        let err = Blobs::open(&dir, false, &[], &crate::config::BlobsConfig::default()).err().unwrap();
        assert!(err.to_string().contains("older Haplak"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
