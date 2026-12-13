//! On-disk state of a node, in its data directory:
//!
//! * `log/<slot>.jsonl`: the log's **segments**.  Each holds one JSON line per
//!   decided slot, `{"slot":N,"by":..,"cmds":[..]}`, from the slot in its name,
//!   appended as slots are decided; a segment is closed (synced) once it
//!   reaches `segment_bytes`, and the next starts with the next slot.  No
//!   decided line is ever rewritten.  The only bytes ever cut off are those
//!   of a torn final line of the last segment (one without its newline),
//!   which was never complete;
//! * `log/<slot>.base.json`: a segment's **checkpoint**, the [`Base`] at its
//!   first slot (what every slot before it left behind), written as it
//!   opens; and `log/<slot>.idx`, its **index** (each line's offset, global
//!   index and effective time: [`IdxRow`]), written as it closes.  With
//!   them a start reads only the last two segments (the **hot window**, held
//!   in memory), and older (*cold*) slots are read from disk when a peer or
//!   a subscriber wants them.  A directory without them (from before them,
//!   or after a crash between closing one segment and opening the next) has
//!   them rebuilt on start, by reading the log through once;
//! * `base.json`: once the log has been compacted, what the dropped slots
//!   left behind ([`Base`]).  Segments wholly below it are deleted (archived
//!   first, with an archive directory); the lines of a segment that starts
//!   below it are skipped on reading;
//! * `recorder.wal`: one JSON line per change to a recorder register,
//!   `{"slot":N,"isr":{..}}`, and one per slot this node proposes at leader
//!   priority, `{"led":N}`, appended; the last line for a slot wins.  It is
//!   rewritten from the live state whenever it has grown well past that.
//!   State for a slot is only forgotten once that slot's log line is
//!   durable, and a damaged line (other than a torn final one) stops the
//!   node from starting, as in the log;
//! * `incarnation.json`: a counter bumped on every start.
//!
//! A data directory from before segments, with one `log.jsonl`, has it moved
//! to `log/0.jsonl` on start.
//!
//! Writes are buffered.  [`Storage::flush`] makes everything written so far
//! durable (with `fsync` if configured), and the runtime calls it once per
//! batch of outputs, before anything that depends on those writes leaves
//! the node.

use crate::core::base::Base;
use crate::core::durable::{self, IdxRow, LogLoader, Wal, WalWrite};
use crate::core::isr::Isr;
use crate::core::log::Log;
use crate::core::blob::Commitment;
use crate::core::types::{Entry, Slot};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// A segment is closed once it holds this many bytes, unless configured.
/// The hot window is the last two segments, so this bounds the log held in
/// memory.
pub const DEFAULT_SEGMENT_BYTES: u64 = 64 << 20;

pub struct Storage {
    dir: PathBuf,
    /// The open segment.
    log: BufWriter<File>,
    log_dirty: bool,
    /// Every segment, as (first slot, bytes), in order; the last is open.
    segments: Vec<(Slot, u64)>,
    /// The open segment's index rows, written out when it closes.
    rows: Vec<IdxRow>,
    /// The slot the next append is for, its global index, and the effective
    /// time so far.
    next_slot: Slot,
    next_index: u64,
    time: u64,
    /// The compaction base's slot.
    base_slot: Slot,
    segment_bytes: u64,
    wal: BufWriter<File>,
    wal_dirty: bool,
    /// What the WAL holds and when to rewrite it ([`durable::Wal`]).
    policy: Wal,
    fsync: bool,
}

/// What a node recovers on start-up.
pub struct Recovered {
    pub incarnation: u32,
    /// The log, holding the hot window in memory (see [`Log::hot`]).
    pub log: Log,
    pub recorder: BTreeMap<Slot, Isr>,
    /// Slots an earlier incarnation proposed at leader priority and that are
    /// still undecided.
    pub led: BTreeSet<Slot>,
    /// This node's floor promises still in force (see `core::floor`).
    pub promises: Vec<(u64, Slot)>,
}

/// A cold slot, as read from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColdEntry {
    pub slot: Slot,
    pub entry: Entry,
    /// Which commands repeat earlier ones (empty: none).
    pub dups: Vec<bool>,
    /// The global index of its first command.
    pub index: u64,
    /// Its effective time.
    pub time: u64,
}

fn invalid(path: &Path, e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display()))
}

/// The complete lines of a file (none if it does not exist), and the bytes
/// they take: a torn final line is left out.
fn read_lines(path: &Path) -> io::Result<(Vec<String>, u64)> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    let (lines, end) = durable::complete_lines(&bytes).map_err(|e| invalid(path, e))?;
    Ok((lines, end as u64))
}

/// Hands each complete line of `path` from byte `offset` (none if the file
/// does not exist) to `each`, with the bytes it takes (its newline too), a
/// line at a time, so a long log is never held as text all at once, until
/// `each` returns false; returns the bytes of the lines handed over.  A torn
/// final line (one without its newline) is left out, as in [`read_lines`].
fn lines_from(path: &Path, offset: u64, mut each: impl FnMut(&str, u64) -> Result<bool, String>) -> io::Result<u64> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    file.seek(SeekFrom::Start(offset))?;
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let (mut buf, mut good, mut k) = (Vec::new(), 0u64, 0u64);
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if buf.pop() != Some(b'\n') {
            return Ok(good);
        }
        k += 1;
        // As `str::lines`, which `read_lines` uses.
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        let text = std::str::from_utf8(&buf).map_err(|e| invalid(path, format!("line {k}: not UTF-8: {e}")))?;
        let more = each(text, n as u64).map_err(|e| invalid(path, e))?;
        good += n as u64;
        if !more {
            return Ok(good);
        }
    }
}

/// [`lines_from`] the start, through every line.
fn for_each_line(path: &Path, mut each: impl FnMut(&str) -> Result<(), String>) -> io::Result<u64> {
    lines_from(path, 0, |text, _| each(text).map(|()| true))
}

/// Opens `path` for appending, discarding anything after `good_bytes`.
fn open_append(path: &Path, good_bytes: u64) -> io::Result<File> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    if file.metadata()?.len() != good_bytes {
        file.set_len(good_bytes)?;
    }
    Ok(file)
}

/// The path of the segment starting at `first`.
fn segment_path(dir: &Path, first: Slot) -> PathBuf {
    dir.join("log").join(format!("{first}.jsonl"))
}

/// The path of the checkpoint of the segment starting at `first`.
fn checkpoint_path(dir: &Path, first: Slot) -> PathBuf {
    dir.join("log").join(format!("{first}.base.json"))
}

/// The path of the index of the segment starting at `first`.
fn idx_path(dir: &Path, first: Slot) -> PathBuf {
    dir.join("log").join(format!("{first}.idx"))
}

/// Deletes the segment starting at `first`, with its checkpoint and index.
fn remove_segment(dir: &Path, first: Slot) -> io::Result<()> {
    fs::remove_file(segment_path(dir, first))?;
    for p in [checkpoint_path(dir, first), idx_path(dir, first)] {
        match fs::remove_file(p) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// The segments in `dir/log`, by first slot (a data directory from before
/// segments reads its `log.jsonl` as the one segment from 0).
fn list_segments(dir: &Path) -> io::Result<Vec<(Slot, PathBuf)>> {
    let mut out = Vec::new();
    match fs::read_dir(dir.join("log")) {
        Ok(rd) => {
            for e in rd {
                let p = e?.path();
                let first = p.extension().filter(|x| *x == "jsonl").and(p.file_stem()).and_then(|s| s.to_str()).and_then(|s| s.parse::<Slot>().ok());
                if let Some(first) = first {
                    out.push((first, p));
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if out.is_empty() && dir.join("log.jsonl").exists() {
        out.push((0, dir.join("log.jsonl")));
    }
    out.sort();
    Ok(out)
}

/// A base read from `path` (`None` if there is none).
fn read_base_file(path: &Path) -> io::Result<Option<Base>> {
    match fs::read(path) {
        Ok(b) => {
            let base: Base = serde_json::from_slice(&b).map_err(|e| invalid(path, format!("{e} (written by another version?)")))?;
            base.check().map_err(|e| invalid(path, e))?;
            Ok(Some(base))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The base in `dir/base.json` (the default when there is none).
fn read_base(dir: &Path) -> io::Result<Base> {
    Ok(read_base_file(&dir.join("base.json"))?.unwrap_or_default())
}

/// The index of the segment starting at `first` (`None` if it has none).
fn read_rows(dir: &Path, first: Slot) -> io::Result<Option<Vec<IdxRow>>> {
    let path = idx_path(dir, first);
    match fs::read(&path) {
        Ok(b) => IdxRow::decode(&b).map(Some).ok_or_else(|| invalid(&path, "not a whole number of rows")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Reads the base and every segment, the whole log into memory (for tools;
/// a node reads only its hot window, [`load_window`]).  Only the last
/// segment may end in a torn line.
fn load(dir: &Path) -> io::Result<Log> {
    let mut loader = LogLoader::new(read_base(dir)?);
    let segments = list_segments(dir)?;
    for (k, (first, path)) in segments.iter().enumerate() {
        loader.segment(*first).map_err(|e| invalid(path, e))?;
        let good = for_each_line(path, |text| loader.line(text))?;
        if k + 1 < segments.len() && fs::metadata(path)?.len() != good {
            return Err(invalid(path, "a segment other than the last ends in a torn line"));
        }
    }
    Ok(loader.finish())
}

/// Reads a data directory's decided log without changing anything: no
/// incarnation is bumped and no file is opened for writing, so it suits tools
/// that inspect a stopped node (an export, say).  The whole log is read into
/// memory.  A torn final line is left out, as on start-up; any other damage
/// is an error.  Reading a running node's directory gives the log as far as
/// its last complete line.  A compacted log starts at its base
/// ([`Log::first`]).
pub fn read_log(dir: &Path) -> io::Result<Log> {
    load(dir)
}

/// Syncs a directory, so renames and new or deleted files in it are durable.
fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Writes the checkpoints and indexes that `segs` lack (every segment but
/// the last needs an index, and every one that starts above the base a
/// checkpoint), by reading the log through once with bounded memory.
fn rebuild_sidecars(dir: &Path, base: &Base, segs: &[(Slot, PathBuf)], fsync: bool) -> io::Result<()> {
    let mut loader = LogLoader::new(base.clone());
    for (k, (first, path)) in segs.iter().enumerate() {
        loader.segment(*first).map_err(|e| invalid(path, e))?;
        if *first > base.slot && !checkpoint_path(dir, *first).exists() {
            let cp = loader.log().base_at(*first, |_| false);
            write_atomic(&checkpoint_path(dir, *first), &serde_json::to_vec(&cp).map_err(io::Error::other)?, fsync)?;
        }
        let last = k + 1 == segs.len();
        let mut rows = Vec::new();
        let mut offset = 0;
        let good = lines_from(path, 0, |text, n| {
            let slot = loader.end();
            loader.line(text)?;
            let log = loader.log();
            rows.push(IdxRow { offset, index: log.index_of(slot).unwrap_or(0), time: log.time_of(slot).unwrap_or(0) });
            offset += n;
            Ok(true)
        })?;
        if !last {
            if fs::metadata(path)?.len() != good {
                return Err(invalid(path, "a segment other than the last ends in a torn line"));
            }
            if !idx_path(dir, *first).exists() {
                write_atomic(&idx_path(dir, *first), &IdxRow::encode(&rows), fsync)?;
            }
            // Only what the next segment's checkpoint needs stays in memory.
            let next = segs[k + 1].0.max(loader.log().hot());
            if next <= loader.log().len() {
                loader.cool(next);
            }
        }
    }
    Ok(())
}

/// What a start reads: the log (its hot window in memory), the segments on
/// disk (the last open), and the open segment's index rows.
struct Window {
    log: Log,
    segments: Vec<(Slot, u64)>,
    rows: Vec<IdxRow>,
}

/// Reads the base and the hot window (the last two segments, from the
/// checkpoint of the first of them), rebuilding missing checkpoints and
/// indexes first, and deleting segments a crash left wholly below the
/// base.  Only the last segment may end in a torn line.
fn load_window(dir: &Path, fsync: bool) -> io::Result<Window> {
    let base = read_base(dir)?;
    let mut segs = list_segments(dir)?;
    while segs.len() >= 2 && segs[1].0 <= base.slot {
        remove_segment(dir, segs[0].0)?;
        segs.remove(0);
    }
    let n = segs.len();
    let needs = |k: usize| {
        let first = segs[k].0;
        (k + 1 < n && !idx_path(dir, first).exists()) || (first > base.slot && !checkpoint_path(dir, first).exists())
    };
    if (0..n).any(needs) {
        rebuild_sidecars(dir, &base, &segs, fsync)?;
    }
    let w = n.saturating_sub(2);
    let hot = match segs.get(w) {
        Some(&(first, _)) if first > base.slot => {
            read_base_file(&checkpoint_path(dir, first))?.ok_or_else(|| invalid(&checkpoint_path(dir, first), "missing"))?
        }
        _ => base.clone(),
    };
    let mut loader = LogLoader::window(base.clone(), hot);
    // Cold segments aren't read, but each must hold every slot up to the
    // next (by its index), so a missing one is found now.
    let mut segments = Vec::new();
    for (k, (first, path)) in segs[..w].iter().enumerate() {
        let rows = read_rows(dir, *first)?.ok_or_else(|| invalid(&idx_path(dir, *first), "missing"))?;
        let next = segs[k + 1].0;
        if *first + rows.len() as Slot != next {
            return Err(invalid(path, format!("holds {} slots from {first}, but the log has reached slot {next} after it (a segment is missing)", rows.len())));
        }
        segments.push((*first, fs::metadata(path)?.len()));
    }
    let mut rows = Vec::new();
    for (k, (first, path)) in segs.iter().enumerate().skip(w) {
        loader.segment(*first).map_err(|e| invalid(path, e))?;
        let last = k + 1 == n;
        let mut offset = 0;
        let good = lines_from(path, 0, |text, len| {
            let slot = loader.end();
            loader.line(text)?;
            if last {
                let log = loader.log();
                rows.push(IdxRow { offset, index: log.index_of(slot).unwrap_or(0), time: log.time_of(slot).unwrap_or(0) });
            }
            offset += len;
            Ok(true)
        })?;
        if !last && fs::metadata(path)?.len() != good {
            return Err(invalid(path, "a segment other than the last ends in a torn line"));
        }
        if last && loader.end() <= base.slot && *first < base.slot {
            // Every line below the base (a snapshot was installed): the log
            // starts afresh at the base.
            remove_segment(dir, *first)?;
            rows.clear();
        } else {
            segments.push((*first, good));
        }
    }
    Ok(Window { log: loader.finish(), segments, rows })
}

impl Storage {
    pub fn open(dir: &Path, fsync: bool, segment_bytes: u64) -> io::Result<(Storage, Recovered)> {
        fs::create_dir_all(dir)?;

        let inc_path = dir.join("incarnation.json");
        let incarnation: u32 = match fs::read_to_string(&inc_path) {
            Ok(s) => serde_json::from_str::<u32>(&s).map_err(|e| invalid(&inc_path, e))? + 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => 1,
            Err(e) => return Err(e),
        };
        write_atomic(&inc_path, incarnation.to_string().as_bytes(), fsync)?;

        // A data directory from before segments: its log becomes the first.
        let old = dir.join("log.jsonl");
        if old.exists() {
            fs::create_dir_all(dir.join("log"))?;
            if fs::read_dir(dir.join("log"))?.next().is_some() {
                return Err(invalid(&old, "both log.jsonl and log/ exist: which is the log?"));
            }
            fs::rename(&old, segment_path(dir, 0))?;
            if fsync {
                sync_dir(dir)?;
            }
        }
        fs::create_dir_all(dir.join("log"))?;

        // Only a torn final line is dropped.  Any other line that cannot be
        // read is damage, and the node refuses to start rather than cut the
        // log short (a shorter WAL could forget registers and lead marks that
        // safety depends on).
        let Window { log, mut segments, rows } = load_window(dir, fsync)?;
        let log_file = match segments.last() {
            Some(&(first, good)) => open_append(&segment_path(dir, first), good)?,
            None => {
                segments.push((log.len(), 0));
                open_append(&segment_path(dir, log.len()), 0)?
            }
        };
        if fsync {
            sync_dir(&dir.join("log"))?;
        }

        let wal_path = dir.join("recorder.wal");
        let (wal_lines, wal_bytes) = read_lines(&wal_path)?;
        let (recorder, led) = durable::parse_wal(&wal_lines, log.len()).map_err(|e| invalid(&wal_path, e))?;
        let promises = durable::parse_promises(&wal_lines);
        let wal_file = open_append(&wal_path, wal_bytes)?;

        let time = log.len().checked_sub(1).and_then(|s| log.time_of(s)).unwrap_or(log.hot_base().time);
        let mut storage = Storage {
            dir: dir.to_path_buf(),
            log: BufWriter::new(log_file),
            log_dirty: false,
            segments,
            rows,
            next_slot: log.len(),
            next_index: log.next_index(),
            time,
            base_slot: log.first(),
            segment_bytes: segment_bytes.max(1),
            wal: BufWriter::new(wal_file),
            wal_dirty: false,
            policy: Wal::new(recorder.clone(), led.clone(), wal_lines.len(), log.len()).with_promises(promises.clone()),
            fsync,
        };
        if let Some(bytes) = storage.policy.maybe_rewrite() {
            storage.rewrite_wal(&bytes)?;
        }
        Ok((storage, Recovered { incarnation, log, recorder, led, promises }))
    }

    /// Buffers a log append.  `dup` has a flag per command (or none at
    /// all).  Recorder and lead state for the slot is dropped at the next
    /// [`flush`](Self::flush), once the line is durable: dropping it sooner
    /// could let a rewrite of the WAL forget the register while the decision
    /// that made it unnecessary is still only in memory.  Once the open
    /// segment is [`full`](Self::full), the caller [`rotate`](Self::rotate)s
    /// first.
    pub fn append(&mut self, slot: Slot, entry: &Entry, dup: &[bool]) -> io::Result<()> {
        let line = durable::log_line(slot, entry, dup);
        self.log.write_all(&line)?;
        self.time = self.time.max(entry.at);
        let offset = self.segments.last().map_or(0, |s| s.1);
        self.rows.push(IdxRow { offset, index: self.next_index, time: self.time });
        self.next_index += entry.cmds.len() as u64;
        if let Some(s) = self.segments.last_mut() {
            s.1 += line.len() as u64;
        }
        self.next_slot = slot + 1;
        self.log_dirty = true;
        self.policy.appended(slot);
        Ok(())
    }

    /// Rewrites the WAL from the live state now (as compaction does), so no stale line keeps
    /// a decided slot's values.
    pub fn rewrite_wal_now(&mut self) -> io::Result<()> {
        let bytes = self.policy.rewrite();
        self.rewrite_wal(&bytes)
    }

    /// Whether the open segment has reached `segment_bytes`, so the next
    /// append should [`rotate`](Self::rotate) first.
    pub fn full(&self) -> bool {
        self.segments.last().is_some_and(|s| s.1 >= self.segment_bytes)
    }

    /// Whether the open segment's first slot is at least `max_ms` older than
    /// `now` (effective times, in ms), so it should be closed however small,
    /// for compaction (which deletes only whole segments) to reach it.
    pub fn old(&self, now: u64, max_ms: u64) -> bool {
        self.rows.first().is_some_and(|r| r.time.saturating_add(max_ms) <= now)
    }

    /// Closes the open segment (written out, synced if configured, and its
    /// index written) and opens the next, from the next slot, with
    /// `checkpoint` (the log's base at that slot) as its checkpoint.
    /// Returns the first slot of the segment just closed: the hot window
    /// (the last two segments) now starts there.
    pub fn rotate(&mut self, checkpoint: &Base) -> io::Result<Slot> {
        assert_eq!(checkpoint.slot, self.next_slot, "a checkpoint for the next slot");
        self.log.flush()?;
        if self.fsync {
            self.log.get_ref().sync_data()?;
        }
        let closed = self.segments.last().map_or(self.next_slot, |s| s.0);
        write_atomic(&idx_path(&self.dir, closed), &IdxRow::encode(&self.rows), self.fsync)?;
        let first = self.next_slot;
        write_atomic(&checkpoint_path(&self.dir, first), &serde_json::to_vec(checkpoint).map_err(io::Error::other)?, self.fsync)?;
        let file = open_append(&segment_path(&self.dir, first), 0)?;
        if self.fsync {
            sync_dir(&self.dir.join("log"))?;
        }
        self.log = BufWriter::new(file);
        self.segments.push((first, 0));
        self.rows.clear();
        self.log_dirty = false;
        Ok(closed)
    }

    /// The log's segments on disk, as (first slot, bytes).
    pub fn segments(&self) -> &[(Slot, u64)] {
        &self.segments
    }

    /// The bytes the log's segments take on disk.
    pub fn log_bytes(&self) -> u64 {
        self.segments.iter().map(|s| s.1).sum()
    }

    /// Which closed segment holds `slot` (its position in `segments`).
    fn closed_segment_of(&self, slot: Slot) -> io::Result<usize> {
        let k = self.segments.partition_point(|s| s.0 <= slot).checked_sub(1);
        match k {
            Some(k) if k + 1 < self.segments.len() && slot >= self.base_slot => Ok(k),
            _ => Err(io::Error::other(format!("slot {slot} is not in a closed segment"))),
        }
    }

    /// Reads cold slots `start..end` from the closed segments, stopping once
    /// `max_bytes` of lines have been read (but reading at least one slot).
    pub fn read_cold(&self, start: Slot, end: Slot, max_bytes: u64) -> io::Result<Vec<ColdEntry>> {
        let mut out = Vec::new();
        let (mut slot, mut bytes) = (start, 0u64);
        while slot < end && (out.is_empty() || bytes < max_bytes) {
            let k = self.closed_segment_of(slot)?;
            let first = self.segments[k].0;
            let seg_end = self.segments[k + 1].0.min(end);
            let rows = read_rows(&self.dir, first)?.ok_or_else(|| invalid(&idx_path(&self.dir, first), "missing"))?;
            let row = |s: Slot| rows.get((s - first) as usize).copied().ok_or_else(|| invalid(&idx_path(&self.dir, first), format!("no row for slot {s}")));
            let path = segment_path(&self.dir, first);
            let mut failed = None;
            lines_from(&path, row(slot)?.offset, |text, n| {
                let (entry, dups) = durable::parse_log_line(slot, text)?;
                match row(slot) {
                    Ok(r) => out.push(ColdEntry { slot, entry, dups, index: r.index, time: r.time }),
                    Err(e) => {
                        failed = Some(e);
                        return Ok(false);
                    }
                }
                slot += 1;
                bytes += n;
                Ok(slot < seg_end && bytes < max_bytes)
            })?;
            if let Some(e) = failed {
                return Err(e);
            }
            if slot < seg_end && bytes < max_bytes {
                return Err(invalid(&path, format!("ends before slot {slot}")));
            }
        }
        Ok(out)
    }

    /// The effective time of cold slot `slot`, from its segment's index
    /// (one row read); `None` if it isn't in a closed segment.
    pub fn time_of(&self, slot: Slot) -> Option<u64> {
        use std::io::Read;
        let k = self.closed_segment_of(slot).ok()?;
        let first = self.segments[k].0;
        let mut f = File::open(idx_path(&self.dir, first)).ok()?;
        f.seek(SeekFrom::Start((slot - first) * IdxRow::BYTES as u64)).ok()?;
        let mut b = [0u8; IdxRow::BYTES];
        f.read_exact(&mut b).ok()?;
        IdxRow::decode(&b).and_then(|r| r.first().map(|r| r.time))
    }

    /// The log's base at cold slot `slot` (below the hot window, at or
    /// above the base), from the checkpoint of the segment holding it and
    /// that segment's lines before it, leaving out the items `left_out`
    /// names.
    pub fn base_at(&self, slot: Slot, left_out: impl Fn(&Commitment) -> bool) -> io::Result<Base> {
        let k = self.closed_segment_of(slot)?;
        let first = self.segments[k].0;
        let from = if first <= self.base_slot {
            read_base(&self.dir)?
        } else {
            read_base_file(&checkpoint_path(&self.dir, first))?.ok_or_else(|| invalid(&checkpoint_path(&self.dir, first), "missing"))?
        };
        let mut loader = LogLoader::new(from);
        loader.segment(first).map_err(io::Error::other)?;
        let path = segment_path(&self.dir, first);
        if loader.end() < slot {
            lines_from(&path, 0, |text, _| {
                loader.line(text)?;
                Ok(loader.end() < slot)
            })?;
        }
        if loader.end() < slot {
            return Err(invalid(&path, format!("ends before slot {slot}")));
        }
        Ok(loader.log().base_at(slot, left_out))
    }

    /// Drops the log below `base.slot`: makes everything buffered durable,
    /// writes `base.json` (always synced: it changes rarely, and a lost one
    /// would leave segments deleted with nothing in their place), then
    /// deletes the segments wholly below it (with their checkpoints and
    /// indexes), after copying each to `archive` if given.  If the base is
    /// at or beyond the end of the log (a snapshot was installed), every
    /// segment goes and a new one starts at the base.
    ///
    /// Each step leaves a usable directory if the process dies after it:
    /// before the base is written, the old base and every segment; after,
    /// the new base, with leftover segments below it skipped and deleted on
    /// the next start.
    pub fn compact(&mut self, base: &Base, archive: Option<&Path>) -> io::Result<()> {
        self.flush()?;
        if self.fsync {
            self.log.get_ref().sync_data()?;
        }
        let beyond = base.slot >= self.next_slot;
        let mut gone = Vec::new();
        for (k, &(first, _)) in self.segments.iter().enumerate() {
            let end = self.segments.get(k + 1).map_or(self.next_slot, |s| s.0);
            if end <= base.slot {
                gone.push(first);
            }
        }
        if let Some(archive) = archive {
            fs::create_dir_all(archive)?;
            for &first in &gone {
                let to = archive.join(format!("{first}.jsonl"));
                fs::copy(segment_path(&self.dir, first), &to)?;
                File::open(&to)?.sync_all()?;
            }
            sync_dir(archive)?;
        }
        let bytes = serde_json::to_vec(base).map_err(io::Error::other)?;
        write_atomic(&self.dir.join("base.json"), &bytes, true)?;
        self.base_slot = base.slot;
        for &first in &gone {
            remove_segment(&self.dir, first)?;
        }
        self.segments.retain(|s| !gone.contains(&s.0));
        if beyond {
            self.next_slot = base.slot;
            self.next_index = base.index;
            self.time = base.time;
            self.rows.clear();
            self.policy.appended(base.slot.saturating_sub(1));
            let file = open_append(&segment_path(&self.dir, base.slot), 0)?;
            self.log = BufWriter::new(file);
            self.segments.push((base.slot, 0));
        }
        if self.fsync || !gone.is_empty() {
            sync_dir(&self.dir.join("log"))?;
        }
        Ok(())
    }

    /// Buffers a change to one recorder register.
    pub fn save_recorder(&mut self, slot: Slot, isr: &Isr) -> io::Result<()> {
        let w = self.policy.save_recorder(slot, isr);
        self.write_wal(w)
    }

    /// Buffers the note that this node proposes `slot` at leader priority.
    pub fn save_led(&mut self, slot: Slot) -> io::Result<()> {
        let w = self.policy.save_led(slot);
        self.write_wal(w)
    }

    /// A floor promise (see `core::floor`; the prototype, which only the
    /// simulator switches on).
    pub fn save_promise(&mut self, promise: (u64, Slot)) -> io::Result<()> {
        let w = self.policy.save_promise(promise);
        self.write_wal(w)
    }

    fn write_wal(&mut self, w: WalWrite) -> io::Result<()> {
        match w {
            WalWrite::Append(line) => {
                self.wal.write_all(&line)?;
                self.wal_dirty = true;
                Ok(())
            }
            WalWrite::Rewrite(bytes) => self.rewrite_wal(&bytes),
        }
    }

    /// Makes every buffered write durable: flushes, and syncs if configured.
    /// Then forgets the state of slots whose log lines are now durable.
    pub fn flush(&mut self) -> io::Result<()> {
        if self.wal_dirty {
            self.wal.flush()?;
            if self.fsync {
                self.wal.get_ref().sync_data()?;
            }
            self.wal_dirty = false;
        }
        if self.log_dirty {
            self.log.flush()?;
            if self.fsync {
                self.log.get_ref().sync_data()?;
            }
            self.log_dirty = false;
        }
        match self.policy.log_durable() {
            Some(bytes) => self.rewrite_wal(&bytes),
            None => Ok(()),
        }
    }

    /// Replaces the WAL with `bytes`, which hold everything live (so lines
    /// still buffered for the old file are no longer needed).
    fn rewrite_wal(&mut self, bytes: &[u8]) -> io::Result<()> {
        let path = self.dir.join("recorder.wal");
        write_atomic(&path, bytes, self.fsync)?;
        self.wal = BufWriter::new(OpenOptions::new().append(true).open(&path)?);
        self.wal_dirty = false;
        Ok(())
    }
}

/// Replaces `path` with `bytes` all at once: readers see the old contents or
/// the new, never a mixture.  With `fsync`, the new contents and the rename
/// itself are durable on return (a rename lives in the directory, so the
/// directory is synced too; otherwise a power cut could bring back the old
/// file, such as an earlier incarnation number).
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], fsync: bool) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        if fsync {
            f.sync_all()?;
        }
    }
    fs::rename(&tmp, path)?;
    if fsync {
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{CmdId, Command, Proposal};
    use crate::core::base::Base;

    fn entry(seq: u64) -> Entry {
        Entry { at: 0, by: 0, cmds: vec![Command { id: CmdId { node: 0, inc: 1, seq }, key: None, text: format!("e{seq}"), items: Vec::new() }] }
    }

    fn isr(step: u32) -> Isr {
        let mut i = Isr::default();
        let cmd = Command { id: CmdId { node: 0, inc: 1, seq: 9 }, key: None, text: "p".into(), items: Vec::new() };
        i.record(step, Proposal { stamp: 0, priority: 1, proposer: 0, cmds: vec![cmd] });
        i
    }

    #[test]
    fn recovers_log_and_recorder_and_drops_torn_lines() {
        let dir = std::env::temp_dir().join(format!("haplak-consensus-storage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        {
            let (mut s, r) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
            assert_eq!(r.incarnation, 1);
            s.append(0, &entry(0), &[]).unwrap();
            s.append(1, &entry(1), &[true]).unwrap();
            s.save_recorder(2, &isr(4)).unwrap();
            s.save_recorder(3, &isr(4)).unwrap();
            s.save_recorder(2, &isr(5)).unwrap();
            s.save_led(2).unwrap();
            s.save_led(4).unwrap();
            s.flush().unwrap();
        }
        // Tear both files.
        for f in ["log/0.jsonl", "recorder.wal"] {
            let mut file = OpenOptions::new().append(true).open(dir.join(f)).unwrap();
            file.write_all(b"{\"slot\":99,\"tor").unwrap();
        }
        {
            let (mut s, r) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
            assert_eq!(r.incarnation, 2);
            assert_eq!(r.log.len(), 2);
            assert_eq!(r.log.flags(1), [true]);
            assert_eq!(r.log.flags(0), [false]);
            assert_eq!(r.recorder.len(), 2);
            assert_eq!(r.recorder[&2].step, 5, "the last line for a slot wins");
            assert_eq!(r.recorder[&3].step, 4);
            assert_eq!(r.led, BTreeSet::from([2, 4]));
            // Deciding slot 2 drops its recorder state at the next start.
            s.append(2, &entry(2), &[]).unwrap();
            s.flush().unwrap();
        }
        {
            let (mut s, r) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
            assert_eq!(r.log.len(), 3);
            assert_eq!(r.recorder.keys().copied().collect::<Vec<_>>(), vec![3]);
            assert_eq!(r.led, BTreeSet::from([4]), "slot 2 is decided");
            // Many stale lines trigger a rewrite that keeps only the live state.
            for i in 0..200 {
                s.save_recorder(3, &isr(4 + i)).unwrap();
            }
            s.flush().unwrap();
            let (lines, _) = read_lines(&dir.join("recorder.wal")).unwrap();
            assert!(lines.len() < 100, "{} lines", lines.len());
        }
        let (_, r) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
        assert_eq!(r.recorder[&3].step, 203);
        assert_eq!(r.led, BTreeSet::from([4]), "lead marks survive the rewrite");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_log_is_refused_not_cut_short() {
        let dir = std::env::temp_dir().join(format!("haplak-consensus-storage-damaged-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        {
            let (mut s, _) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
            for slot in 0..3 {
                s.append(slot, &entry(slot), &[]).unwrap();
            }
            s.flush().unwrap();
        }
        let path = dir.join("log/0.jsonl");
        let good = fs::read_to_string(&path).unwrap();
        // A complete line that cannot be read, in the middle of the log.
        let damaged = good.replacen("\"by\"", "\"bx\"", 1);
        fs::write(&path, &damaged).unwrap();
        let err = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).err().expect("a damaged line is an error");
        assert!(err.to_string().contains("line 1"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), damaged, "nothing was cut off");
        // A line that is not UTF-8.
        let mut bad = good.clone().into_bytes();
        let second = good.find('\n').unwrap() + 2;
        bad[second] = 0xff;
        fs::write(&path, &bad).unwrap();
        let err = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).err().expect("a line that is not text is an error");
        assert!(err.to_string().contains("line 2: not UTF-8"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), bad, "nothing was cut off");
        // A torn final line is dropped even if it is not text.
        let mut torn = good.clone().into_bytes();
        torn.extend_from_slice(b"{\"slot\":3,\xff");
        fs::write(&path, &torn).unwrap();
        assert_eq!(Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap().1.log.len(), 3);
        assert_eq!(fs::read_to_string(&path).unwrap(), good, "the torn line was cut off");
        // A gap in the slots.
        let lines: Vec<&str> = good.lines().collect();
        fs::write(&path, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
        let err = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).err().expect("a gap is an error");
        assert!(err.to_string().contains("expected slot 1, found 2"), "{err}");
        // A data directory compacted by an older version (its base.json has
        // no format), or by a newer one.
        fs::write(&path, &good).unwrap();
        fs::write(dir.join("base.json"), serde_json::to_vec(&Base { format: 2, ..Base::default() }).unwrap()).unwrap();
        assert!(Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).err().unwrap().to_string().contains("base format 2"));
        fs::write(dir.join("base.json"), "{}").unwrap();
        assert!(Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).is_err());
        fs::remove_file(dir.join("base.json")).unwrap();
        let (_, r) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
        assert_eq!(r.log.len(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A crash between appending a decision and the flush that makes it
    /// durable must not lose the slot's recorder state: after the restart
    /// the slot is undecided again, so its register still matters.
    #[test]
    fn a_crash_before_the_flush_keeps_the_register_of_the_appended_slot() {
        for crash in [true, false] {
            let dir = std::env::temp_dir().join(format!("haplak-consensus-storage-forget-{crash}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            {
                let (mut s, _) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
                s.save_led(0).unwrap();
                // Enough lines that forgetting slot 0 makes the WAL due for a rewrite.
                let mut step = 4;
                while s.policy.lines() <= 64 {
                    s.save_recorder(0, &isr(step)).unwrap();
                    step += 1;
                }
                s.flush().unwrap();
                s.append(0, &entry(0), &[]).unwrap();
                if crash {
                    // The process dies before the batch's flush: the buffered
                    // log line is lost, and nothing is flushed on the way out.
                    std::mem::forget(s);
                } else {
                    s.flush().unwrap();
                    let (lines, _) = read_lines(&dir.join("recorder.wal")).unwrap();
                    assert!(lines.is_empty(), "the flush forgot slot 0 and rewrote the WAL: {lines:?}");
                }
            }
            let (_, r) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
            if crash {
                assert_eq!(r.log.len(), 0, "the append never reached the disk");
                assert!(r.recorder.contains_key(&0), "the register of the still-undecided slot was forgotten");
                assert_eq!(r.led, BTreeSet::from([0]), "so was its lead mark");
            } else {
                assert_eq!(r.log.len(), 1);
                assert!(r.recorder.is_empty() && r.led.is_empty());
            }
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn fsync_mode_syncs_files_and_the_directory() {
        let dir = std::env::temp_dir().join(format!("haplak-consensus-storage-fsync-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for expected in 1..=2 {
            let (mut s, r) = Storage::open(&dir, true, DEFAULT_SEGMENT_BYTES).unwrap();
            assert_eq!(r.incarnation, expected);
            s.save_recorder(0, &isr(4)).unwrap();
            s.flush().unwrap();
        }
        // A relative path, whose parent is "", syncs the current directory.
        let rel = PathBuf::from(format!("haplak-consensus-fsync-relative-{}.json", std::process::id()));
        write_atomic(&rel, b"1", true).unwrap();
        assert_eq!(fs::read_to_string(&rel).unwrap(), "1");
        fs::remove_file(&rel).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_wal_is_refused_not_cut_short() {
        let dir = std::env::temp_dir().join(format!("haplak-consensus-storage-damaged-wal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        {
            let (mut s, _) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
            for slot in 0..3 {
                s.save_recorder(slot, &isr(4)).unwrap();
            }
            s.save_led(2).unwrap();
            s.flush().unwrap();
        }
        let path = dir.join("recorder.wal");
        let good = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = good.lines().collect();
        assert_eq!(lines.len(), 4);
        // A complete line that cannot be read, in the middle and at the end.
        for k in [1, 3] {
            let mut damaged = lines.clone();
            damaged[k] = r#"{"slot":1,"isr":garbage}"#;
            let damaged = damaged.join("\n") + "\n";
            fs::write(&path, &damaged).unwrap();
            let err = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).err().expect("a damaged line is an error");
            assert!(err.to_string().contains("recorder.wal") && err.to_string().contains(&format!("line {}", k + 1)), "{err}");
            assert_eq!(fs::read_to_string(&path).unwrap(), damaged, "nothing was cut off");
        }
        // Repaired, every register and lead mark is still there.
        fs::write(&path, &good).unwrap();
        let (_, r) = Storage::open(&dir, false, DEFAULT_SEGMENT_BYTES).unwrap();
        assert_eq!(r.recorder.keys().copied().collect::<Vec<_>>(), vec![0, 1, 2]);
        assert_eq!(r.led, BTreeSet::from([2]));
        let _ = fs::remove_dir_all(&dir);
    }

    fn base_after(entries: &[Entry], slot: Slot) -> Base {
        Base::default().advance(&entries[..slot as usize], |_| false)
    }

    fn segment_files(dir: &Path) -> Vec<Slot> {
        list_segments(dir).unwrap().into_iter().map(|(f, _)| f).collect()
    }

    /// Appends `entries[range]`, closing full segments as the runtime does
    /// (each next one with its checkpoint).
    fn append_all(s: &mut Storage, entries: &[Entry], range: std::ops::Range<Slot>) {
        for slot in range {
            if s.full() {
                s.rotate(&base_after(entries, slot)).unwrap();
            }
            s.append(slot, &entries[slot as usize], &[]).unwrap();
        }
        s.flush().unwrap();
    }

    /// The log as `r` and `s` have it: cold slots from disk, then those held.
    fn whole(s: &Storage, log: &Log) -> Vec<Entry> {
        let mut all: Vec<Entry> = s.read_cold(log.first(), log.hot(), u64::MAX).unwrap().into_iter().map(|c| c.entry).collect();
        all.extend(log.held().iter().cloned());
        all
    }

    #[test]
    fn an_open_segment_is_old_once_its_first_slot_is() {
        let dir = std::env::temp_dir().join(format!("haplak-consensus-storage-aged-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let entries: Vec<Entry> = (0..4).map(|seq| Entry { at: 1_000 + seq * 100, ..entry(seq) }).collect();
        let (mut s, _) = Storage::open(&dir, false, 1 << 20).unwrap();
        assert!(!s.old(u64::MAX, 0), "an empty segment is never old");
        append_all(&mut s, &entries, 0..2);
        assert!(!s.old(1_500, 600), "its first slot (at 1 000 ms) is 500 ms old");
        assert!(s.old(1_600, 600));
        s.rotate(&base_after(&entries, 2)).unwrap();
        assert!(!s.old(1_600, 600), "a new segment starts empty");
        append_all(&mut s, &entries, 2..4);
        assert!(!s.old(1_700, 600) && s.old(1_800, 600), "the new segment's first slot is at 1 200 ms");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn segments_rotate_and_compaction_deletes_them_whatever_the_crash() {
        let dir = std::env::temp_dir().join(format!("haplak-consensus-storage-segments-{}", std::process::id()));
        let archive = dir.with_extension("archive");
        let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&archive));
        let entries: Vec<Entry> = (0..50).map(entry).collect();
        let open = || Storage::open(&dir, false, 200).unwrap();
        {
            let (mut s, _) = open();
            append_all(&mut s, &entries, 0..30);
            assert!(s.segments().len() > 3, "{:?}", s.segments());
            assert_eq!(s.log_bytes(), s.segments().iter().map(|x| x.1).sum::<u64>());
        }
        let segs = segment_files(&dir);
        {
            // Only the last two segments are held; the rest are read from disk.
            let (s, r) = open();
            let hot = segs[segs.len() - 2];
            assert_eq!((r.log.first(), r.log.hot(), r.log.len()), (0, hot, 30));
            assert_eq!(r.log.held(), &entries[hot as usize..30]);
            let cold = s.read_cold(0, hot, u64::MAX).unwrap();
            assert_eq!(cold.iter().map(|c| (c.slot, c.index, c.time)).collect::<Vec<_>>(), (0..hot).map(|k| (k, k, 0)).collect::<Vec<_>>());
            assert_eq!(whole(&s, &r.log), &entries[..30]);
            assert_eq!(s.read_cold(3, hot, 1).unwrap().len(), 1, "at least one slot, however few bytes");
            let open_first = *segs.last().unwrap();
            assert!(s.read_cold(open_first, open_first + 1, u64::MAX).is_err(), "the open segment isn't read from disk");
            for slot in [1, 5, hot - 1] {
                assert_eq!(s.base_at(slot, |_| false).unwrap(), base_after(&entries, slot), "slot {slot}");
                assert_eq!(s.time_of(slot), Some(0));
            }
            assert_eq!(r.log.base_at(hot + 1, |_| false), base_after(&entries, hot + 1));
        }
        // Checkpoints and indexes lost (or a directory from before them): rebuilt.
        for e in fs::read_dir(dir.join("log")).unwrap() {
            let p = e.unwrap().path();
            if p.to_str().unwrap().ends_with(".idx") || p.to_str().unwrap().ends_with(".base.json") {
                fs::remove_file(p).unwrap();
            }
        }
        {
            let (s, r) = open();
            assert_eq!(r.log.hot(), segs[segs.len() - 2]);
            assert_eq!(whole(&s, &r.log), &entries[..30]);
            assert_eq!(s.base_at(4, |_| false).unwrap(), base_after(&entries, 4));
        }

        // A crash after writing the base, before deleting a segment: the
        // lines below it are skipped, and the segments wholly below deleted.
        write_atomic(&dir.join("base.json"), &serde_json::to_vec(&base_after(&entries, 17)).unwrap(), false).unwrap();
        {
            let (s, r) = open();
            assert_eq!((r.log.first(), r.log.len()), (17, 30));
            assert_eq!(whole(&s, &r.log), &entries[17..30]);
            let left = segment_files(&dir);
            assert!(left.len() < segs.len() && left[0] <= 17 && left.get(1).is_none_or(|s| *s > 17), "{left:?}");
            assert_eq!(read_log(&dir).unwrap().held(), &entries[17..30], "read as a tool reads it");
            if r.log.hot() > 17 {
                assert_eq!(s.base_at(18, |_| false).unwrap(), base_after(&entries, 18), "from base.json, in a segment that starts below it");
            }
        }

        // Compacting, with an archive: the deleted segments are copied first.
        {
            let (mut s, _) = open();
            let before = segment_files(&dir);
            s.compact(&base_after(&entries, 26), Some(&archive)).unwrap();
            let after = segment_files(&dir);
            let gone: Vec<Slot> = before.iter().copied().filter(|f| !after.contains(f)).collect();
            assert!(!gone.is_empty());
            let mut archived: Vec<Slot> = fs::read_dir(&archive).unwrap().map(|e| e.unwrap().path().file_stem().unwrap().to_str().unwrap().parse().unwrap()).collect();
            archived.sort();
            assert_eq!(archived, gone);
            assert_eq!(s.segments().iter().map(|x| x.0).collect::<Vec<_>>(), after);
            for f in gone {
                assert!(!checkpoint_path(&dir, f).exists() && !idx_path(&dir, f).exists(), "a deleted segment's checkpoint and index go too");
            }
        }
        let (mut s, r) = open();
        assert_eq!((r.log.first(), r.log.len()), (26, 30));

        // A snapshot's base, beyond the log: every segment goes, and the log
        // carries on from the base.
        s.compact(&base_after(&entries, 40), None).unwrap();
        assert_eq!(segment_files(&dir), vec![40]);
        append_all(&mut s, &entries, 40..41);
        drop(s);
        let (_, r) = open();
        assert_eq!((r.log.first(), r.log.len(), r.log.held()), (40, 41, &entries[40..41]));
        let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&archive));
    }

    #[test]
    fn a_log_from_before_segments_is_moved_and_only_the_last_segment_may_be_torn() {
        let dir = std::env::temp_dir().join(format!("haplak-consensus-storage-old-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entries: Vec<Entry> = (0..12).map(entry).collect();
        let lines: Vec<u8> = (0..5).flat_map(|s| durable::log_line(s, &entry(s), &[])).collect();
        fs::write(dir.join("log.jsonl"), &lines).unwrap();
        assert_eq!(read_log(&dir).unwrap().len(), 5, "a tool reads it where it is");
        {
            let (mut s, r) = Storage::open(&dir, false, 100).unwrap();
            assert_eq!(r.log.len(), 5);
            assert!(!dir.join("log.jsonl").exists());
            assert_eq!(fs::read(dir.join("log/0.jsonl")).unwrap(), lines);
            append_all(&mut s, &entries, 5..12);
        }
        let segs = segment_files(&dir);
        assert!(segs.len() > 3, "{segs:?}");
        // A torn line in a segment that is read at start (the hot window's first).
        let held = segment_path(&dir, segs[segs.len() - 2]);
        let good = fs::read(&held).unwrap();
        let mut f = OpenOptions::new().append(true).open(&held).unwrap();
        f.write_all(b"{\"slot\":").unwrap();
        let err = Storage::open(&dir, false, 100).err().expect("a torn line mid-log is damage");
        assert!(err.to_string().contains("other than the last"), "{err}");
        fs::write(&held, &good).unwrap();
        // A missing (cold) segment is a gap.
        fs::remove_file(segment_path(&dir, segs[1])).unwrap();
        let err = Storage::open(&dir, false, 100).err().expect("a missing segment is a gap");
        assert!(err.to_string().contains("a segment is missing"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
