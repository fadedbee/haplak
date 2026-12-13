//! Snapshots on disk: dumps this node serves to peers, and one it is
//! receiving, in `<data_dir>/snapshot/` (see [`crate::core::snapshot`] for
//! the protocol, and the runtime for the messages).
//!
//! * The application supplies dumps through a [`SnapshotSource`], written in
//!   a thread of their own (a large database takes minutes), then hashed
//!   there in pieces.  A dump is kept while peers fetch it and for
//!   `compaction.snapshot_keep_minutes` after its last use, so several
//!   lagging peers share one.
//! * A snapshot being received goes to `incoming.data`, with
//!   `incoming.json` naming the dump (its digest) and the pieces checked,
//!   so a transfer of the same dump resumes after a lost peer or a restart.
//!   Once complete it is renamed `in-<slot>.data` and handed to the
//!   application (`Feed::Snapshot`), which installs it and calls
//!   `NodeHandle::snapshot_installed`.

use crate::core::base::Base;
use crate::core::snapshot::{chunk_end, DumpHasher, Receiving, SNAPSHOT_PIECE};
use crate::core::types::{NodeId, Slot};
use crate::storage::write_atomic;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The application's side of snapshots, on every node that serves them.
pub trait SnapshotSource: Send + Sync {
    /// Writes a dump of the application's state into a new file in `dir`,
    /// and returns the slot it is at (the next slot it would apply) and the
    /// file's path.  It runs in a thread of its own, and may take a while.
    fn write_dump(&self, dir: &Path) -> io::Result<(Slot, PathBuf)>;

    /// Whether the application tracks the blobs its state references
    /// ([`live_items`](Self::live_items)).  Then the node's bases and log
    /// checkpoints don't list them (with a billion items, they would be far
    /// too large), and its background sweep asks the application instead.
    /// The default is false.
    fn tracks_items(&self) -> bool {
        false
    }

    /// The blobs the application's state references whose
    /// commitments' first byte is `shard`, with the slot its state is at.
    /// `Ok(None)`: it can't say (just now, or at all); the sweep then
    /// deletes nothing as unreferenced, and finds nothing missing, in that
    /// shard.  It may take a while, and runs in the sweep's own thread.
    fn live_items(&self, _shard: u8) -> io::Result<Option<(Slot, Vec<crate::core::blob::Commitment>)>> {
        Ok(None)
    }
}

/// A dump this node serves.
pub(crate) struct Served {
    pub id: u64,
    pub slot: Slot,
    pub path: PathBuf,
    pub len: u64,
    pub hashes: Vec<[u8; 32]>,
    last_used: Instant,
}

/// A dump written and hashed by the writing thread.
struct Written {
    slot: Slot,
    path: PathBuf,
    len: u64,
    hashes: Vec<[u8; 32]>,
}

/// A snapshot complete here, waiting for the application to install it.
pub(crate) struct Ready {
    pub slot: Slot,
    pub path: PathBuf,
    pub base: Base,
}

/// Peers waiting for a dump, each with the slot it must be at or after.
type Waiting = Vec<(NodeId, Slot)>;

/// A dump written and now served (its index in `served`), or why not; with
/// the peers that were waiting for it.
type Taken = Result<(usize, Waiting), (String, Waiting)>;

/// What `incoming.json` says about `incoming.data`.
#[derive(Serialize, Deserialize)]
struct IncomingState {
    digest: String,
    checked: u64,
}

/// Why and from when this node wants a snapshot, and whom it asked last.
pub(crate) struct Want {
    pub from: Slot,
    pub peer: Option<NodeId>,
    /// When to give up on the peer asked (and ask another).
    pub until: u64,
}

pub(crate) struct Snapshots {
    dir: PathBuf,
    fsync: bool,
    keep: Duration,
    pub source: Option<Arc<dyn SnapshotSource>>,
    /// A dump being written, and the peers waiting for it (with their `from`).
    writing: Option<(Receiver<io::Result<Written>>, Waiting)>,
    pub served: Vec<Served>,
    next_id: u64,
    pub want: Option<Want>,
    pub receiving: Option<(Receiving, File)>,
    pub ready: Option<Ready>,
    /// Why the last peer asked had no snapshot.
    pub last_refusal: Option<String>,
}

impl Snapshots {
    /// Opens `<data_dir>/snapshot`: dumps from an earlier run are deleted,
    /// and so is a snapshot that was complete but never installed (the
    /// node will ask again); a partial transfer is kept, to resume.
    pub fn open(data_dir: &Path, fsync: bool, keep: Duration, inc: u32) -> io::Result<Snapshots> {
        let dir = data_dir.join("snapshot");
        fs::create_dir_all(&dir)?;
        for e in fs::read_dir(&dir)? {
            let p = e?.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.starts_with("incoming.") {
                if p.is_dir() {
                    fs::remove_dir_all(&p)?;
                } else {
                    fs::remove_file(&p)?;
                }
            }
        }
        Ok(Snapshots {
            dir,
            fsync,
            keep,
            source: None,
            writing: None,
            served: Vec::new(),
            next_id: (inc as u64) << 32,
            want: None,
            receiving: None,
            ready: None,
            last_refusal: None,
        })
    }

    /// The directory dumps are written to.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A served dump at or after `from` that the log can still continue
    /// (its slot within `first..=len`), newest first.
    pub fn usable(&mut self, from: Slot, first: Slot, len: Slot) -> Option<&mut Served> {
        self.served.iter_mut().filter(|s| s.slot >= from && s.slot >= first && s.slot <= len).max_by_key(|s| s.slot)
    }

    /// Has the application write a dump (unless one is being written), for
    /// `peer`, which wants one at or after `from`.  False without a source.
    pub fn start_writing(&mut self, peer: NodeId, from: Slot) -> bool {
        let Some(source) = self.source.clone() else { return false };
        match &mut self.writing {
            Some((_, waiting)) => waiting.push((peer, from)),
            None => {
                let (tx, rx) = mpsc::channel();
                let dir = self.dir.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(write_and_hash(&*source, &dir));
                });
                self.writing = Some((rx, vec![(peer, from)]));
            }
        }
        true
    }

    /// A dump the writing thread finished: served from now on.  Returns it
    /// (its index in `served`) with the peers waiting, or the error.
    pub fn take_written(&mut self) -> Option<Taken> {
        let (rx, _) = self.writing.as_ref()?;
        let got = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("the dump's writer stopped")),
        };
        let (_, waiting) = self.writing.take().expect("writing");
        Some(match got {
            Ok(w) => {
                let id = self.next_id;
                self.next_id += 1;
                self.served.push(Served { id, slot: w.slot, path: w.path, len: w.len, hashes: w.hashes, last_used: Instant::now() });
                Ok((self.served.len() - 1, waiting))
            }
            Err(e) => Err((format!("writing a dump: {e}"), waiting)),
        })
    }

    /// Reads the chunk of dump `id` at `offset` (`None`: no such dump, or
    /// the offset is outside it).
    pub fn chunk(&mut self, id: u64, offset: u64) -> io::Result<Option<Vec<u8>>> {
        let Some(s) = self.served.iter_mut().find(|s| s.id == id) else { return Ok(None) };
        if offset >= s.len {
            return Ok(None);
        }
        s.last_used = Instant::now();
        let end = chunk_end(offset, s.len, SNAPSHOT_PIECE);
        let mut buf = vec![0; (end - offset) as usize];
        File::open(&s.path)?.read_exact_at(&mut buf, offset)?;
        Ok(Some(buf))
    }

    /// Deletes dumps unused for longer than `snapshot_keep_minutes`.
    pub fn expire(&mut self) {
        let keep = self.keep;
        self.served.retain(|s| {
            let live = s.last_used.elapsed() < keep;
            if !live {
                let _ = fs::remove_file(&s.path);
            }
            live
        });
    }

    fn incoming_path(&self) -> PathBuf {
        self.dir.join("incoming.data")
    }

    /// Starts receiving an offer (its manifest still to come); the file is
    /// opened once the manifest says whether to resume.
    pub fn begin(&mut self, r: Receiving) -> io::Result<()> {
        let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(self.incoming_path())?;
        self.receiving = Some((r, file));
        Ok(())
    }

    /// The manifest is complete: resumes from the pieces checked if this is
    /// the dump `incoming.json` names, else starts afresh.
    pub fn manifest_complete(&mut self) -> io::Result<()> {
        let state_path = self.dir.join("incoming.json");
        let Some((r, file)) = self.receiving.as_mut() else { return Ok(()) };
        let digest = crate::core::blob::hex(&r.digest().expect("complete"));
        let earlier: Option<IncomingState> = fs::read(&state_path).ok().and_then(|b| serde_json::from_slice(&b).ok());
        match earlier {
            Some(s) if s.digest == digest && file.metadata()?.len() == r.len => r.resume(s.checked),
            _ => {
                file.set_len(0)?;
                file.set_len(r.len)?;
                write_atomic(&state_path, &serde_json::to_vec(&IncomingState { digest, checked: 0 }).map_err(io::Error::other)?, self.fsync)?;
            }
        }
        Ok(())
    }

    /// Writes a chunk that arrived; with `checked`, notes that many pieces
    /// checked (after making them durable).
    pub fn write(&mut self, offset: u64, data: &[u8], checked: Option<u64>) -> io::Result<()> {
        let Some((r, file)) = self.receiving.as_ref() else { return Ok(()) };
        file.write_all_at(data, offset)?;
        if let Some(checked) = checked {
            if self.fsync {
                file.sync_data()?;
            }
            let digest = crate::core::blob::hex(&r.digest().expect("complete"));
            write_atomic(&self.dir.join("incoming.json"), &serde_json::to_vec(&IncomingState { digest, checked }).map_err(io::Error::other)?, self.fsync)?;
        }
        Ok(())
    }

    /// The transfer is complete: the file becomes `in-<slot>.data`, ready
    /// for the application, with the sender's base.
    pub fn finish(&mut self) -> io::Result<&Ready> {
        let (r, file) = self.receiving.take().expect("receiving");
        file.sync_all()?;
        drop(file);
        let base: Base = serde_json::from_slice(&r.base).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("the snapshot's base: {e}")))?;
        base.check().map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if base.slot != r.slot {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("a snapshot at slot {} came with a base at {}", r.slot, base.slot)));
        }
        let path = self.dir.join(format!("in-{}.data", r.slot));
        fs::rename(self.incoming_path(), &path)?;
        let _ = fs::remove_file(self.dir.join("incoming.json"));
        if self.fsync {
            File::open(&self.dir)?.sync_all()?;
        }
        if let Some(old) = self.ready.take() {
            let _ = fs::remove_file(old.path);
        }
        self.want = None;
        Ok(self.ready.insert(Ready { slot: r.slot, path, base }))
    }
}

/// Has `source` write a dump into `dir`, then hashes it in pieces.
fn write_and_hash(source: &dyn SnapshotSource, dir: &Path) -> io::Result<Written> {
    let (slot, path) = source.write_dump(dir)?;
    let mut f = File::open(&path)?;
    let mut h = DumpHasher::new(SNAPSHOT_PIECE);
    let mut buf = vec![0; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let len = h.len;
    Ok(Written { slot, path, len, hashes: h.finish() })
}
