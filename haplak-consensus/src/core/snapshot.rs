//! Snapshots between nodes: the bookkeeping of sending and receiving one,
//! without the files or the sockets (the runtime does those).
//!
//! A node every peer has compacted past (or whose application lost its
//! state) needs a **snapshot**: a dump of a peer's application state at some
//! slot `A`, with haplak-consensus's [`Base`](super::base::Base) at `A`.  It asks a peer
//! ([`SnapshotWanted`](super::bulk::Bulk::SnapshotWanted)); the peer has its
//! application write a dump (or reuses a recent one), and offers it: the
//! slot, the length, the base, and then, in messages of at most
//! [`HASHES_PER_MESSAGE`], the SHA-256 of every piece (a **streamed
//! manifest**, so no frame approaches the frame limit, even for a terabyte).
//! The receiver then asks for the bytes a window of chunks at a time, as it
//! does for blobs, so the sender never floods its bulk queue; it
//! checks each piece against its hash as the piece completes, and asks again
//! from the start of a piece that doesn't match.
//!
//! Pieces are [`SNAPSHOT_PIECE`] (64 MiB, so a terabyte has about 16 000
//! hashes); chunks, the unit sent, are at most [`SNAPSHOT_CHUNK`] and never
//! cross a piece.  A transfer that stops part-way (a lost peer, a restart)
//! resumes from the last piece checked, if the same dump is offered again:
//! dumps are named by the [`digest`] of their manifest.

use super::types::{NodeId, Slot};
use sha2::{Digest, Sha256};

/// A dump is hashed in pieces of this many bytes.
pub const SNAPSHOT_PIECE: u64 = 64 << 20;
/// It is sent in chunks of at most this many bytes, within a piece.
pub const SNAPSHOT_CHUNK: u64 = 1 << 20;
/// Piece hashes per message of the streamed manifest.
pub const HASHES_PER_MESSAGE: usize = 4096;
/// Chunks the receiver asks for at once.
pub const CHUNKS_PER_GET: u32 = 16;

/// What names a dump: the SHA-256 of its length and its pieces' hashes.
pub fn digest(len: u64, piece_bytes: u64, hashes: &[[u8; 32]]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"qpx-dump");
    h.update(len.to_le_bytes());
    h.update(piece_bytes.to_le_bytes());
    for p in hashes {
        h.update(p);
    }
    h.finalize().into()
}

/// How many pieces a dump of `len` bytes has.
pub fn piece_count(len: u64, piece_bytes: u64) -> u64 {
    len.div_ceil(piece_bytes.max(1))
}

/// Hashes a dump as it is read, piece by piece.
pub struct DumpHasher {
    piece_bytes: u64,
    current: Sha256,
    in_current: u64,
    pub len: u64,
    pub pieces: Vec<[u8; 32]>,
}

impl DumpHasher {
    pub fn new(piece_bytes: u64) -> DumpHasher {
        DumpHasher { piece_bytes: piece_bytes.max(1), current: Sha256::new(), in_current: 0, len: 0, pieces: Vec::new() }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let take = ((self.piece_bytes - self.in_current) as usize).min(data.len());
            self.current.update(&data[..take]);
            self.in_current += take as u64;
            self.len += take as u64;
            data = &data[take..];
            if self.in_current == self.piece_bytes {
                self.pieces.push(std::mem::take(&mut self.current).finalize().into());
                self.in_current = 0;
            }
        }
    }

    /// The pieces' hashes (the last piece may be short).
    pub fn finish(mut self) -> Vec<[u8; 32]> {
        if self.in_current > 0 {
            self.pieces.push(self.current.finalize().into());
        }
        self.pieces
    }
}

/// Where a chunk starting at `offset` must end: `SNAPSHOT_CHUNK` on, but not
/// past the end of its piece or of the dump.
pub fn chunk_end(offset: u64, len: u64, piece_bytes: u64) -> u64 {
    let piece_end = (offset / piece_bytes + 1) * piece_bytes;
    (offset + SNAPSHOT_CHUNK).min(piece_end).min(len)
}

/// The streamed manifest: `(first, hashes)` for each message.
pub fn hash_messages(hashes: &[[u8; 32]]) -> Vec<(u32, Vec<[u8; 32]>)> {
    hashes.chunks(HASHES_PER_MESSAGE).enumerate().map(|(k, c)| ((k * HASHES_PER_MESSAGE) as u32, c.to_vec())).collect()
}

/// What to do with a chunk that arrived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chunk {
    /// Not the one expected (or too long): drop it.
    Ignore,
    /// Write it at `offset`.  `checked` is set when it completed a piece
    /// that matched its hash (that many pieces are now checked).
    Write { offset: u64, checked: Option<u64> },
    /// Write it, and the dump is complete and every piece checked.
    Done { offset: u64 },
    /// It completed a piece that doesn't match: the piece is asked for again.
    Bad { piece: u64 },
}

/// A snapshot being received from one peer.
#[derive(Clone, Debug)]
pub struct Receiving {
    pub peer: NodeId,
    pub id: u64,
    pub slot: Slot,
    /// The sender's base at `slot`, as JSON.
    pub base: Vec<u8>,
    pub len: u64,
    pub piece_bytes: u64,
    /// The pieces' hashes, as they arrive.
    pub hashes: Vec<[u8; 32]>,
    /// The next byte expected, and how far chunks have been asked for.
    pub next: u64,
    asked: u64,
    current: Sha256,
    /// Give the peer until then to send something.
    pub until: u64,
}

impl Receiving {
    pub fn new(peer: NodeId, id: u64, slot: Slot, base: Vec<u8>, len: u64, piece_bytes: u64, until: u64) -> Receiving {
        Receiving { peer, id, slot, base, len, piece_bytes: piece_bytes.max(1), hashes: Vec::new(), next: 0, asked: 0, current: Sha256::new(), until }
    }

    /// How many hashes the manifest has.
    pub fn pieces(&self) -> u64 {
        piece_count(self.len, self.piece_bytes)
    }

    /// Part of the manifest arrived; false if not the part expected next.
    pub fn on_hashes(&mut self, first: u32, hashes: Vec<[u8; 32]>) -> bool {
        if first as usize != self.hashes.len() || self.hashes.len() + hashes.len() > self.pieces() as usize {
            return false;
        }
        self.hashes.extend(hashes);
        true
    }

    pub fn has_manifest(&self) -> bool {
        self.hashes.len() as u64 == self.pieces()
    }

    /// The dump's name, once the manifest is complete.
    pub fn digest(&self) -> Option<[u8; 32]> {
        self.has_manifest().then(|| digest(self.len, self.piece_bytes, &self.hashes))
    }

    /// Pieces checked so far.
    pub fn checked(&self) -> u64 {
        self.next / self.piece_bytes
    }

    /// Carries on after the first `pieces` pieces, already checked (a
    /// transfer of the same dump that stopped part-way).
    pub fn resume(&mut self, pieces: u64) {
        self.next = (pieces * self.piece_bytes).min(self.len);
        self.asked = self.next;
        self.current = Sha256::new();
    }

    pub fn is_done(&self) -> bool {
        self.has_manifest() && self.next >= self.len
    }

    /// The chunks to ask for now, as `(offset, count)`: once the manifest is
    /// complete and every chunk asked for so far has arrived.  `again`
    /// asks afresh from the next byte (after a timeout).
    pub fn want(&mut self, again: bool) -> Option<(u64, u32)> {
        if !self.has_manifest() || self.next >= self.len || (self.next < self.asked && !again) {
            return None;
        }
        let mut end = self.next;
        for _ in 0..CHUNKS_PER_GET {
            if end >= self.len {
                break;
            }
            end = chunk_end(end, self.len, self.piece_bytes);
        }
        self.asked = end;
        Some((self.next, CHUNKS_PER_GET))
    }

    /// A chunk arrived.
    pub fn accept(&mut self, offset: u64, data: &[u8]) -> Chunk {
        if !self.has_manifest() || offset != self.next || data.is_empty() || offset + data.len() as u64 != chunk_end(offset, self.len, self.piece_bytes) {
            return Chunk::Ignore;
        }
        self.current.update(data);
        self.next += data.len() as u64;
        let piece = offset / self.piece_bytes;
        let piece_done = self.next == self.len || self.next.is_multiple_of(self.piece_bytes);
        if !piece_done {
            return Chunk::Write { offset, checked: None };
        }
        let got: [u8; 32] = std::mem::take(&mut self.current).finalize().into();
        if got != self.hashes[piece as usize] {
            self.next = piece * self.piece_bytes;
            self.asked = self.next;
            return Chunk::Bad { piece };
        }
        if self.next == self.len { Chunk::Done { offset } } else { Chunk::Write { offset, checked: Some(piece + 1) } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dump of `len` bytes, its pieces' hashes, and a receiver for it.
    fn setup(len: usize, piece: u64) -> (Vec<u8>, Vec<[u8; 32]>, Receiving) {
        let data: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
        let mut h = DumpHasher::new(piece);
        for part in data.chunks(1000) {
            h.update(part);
        }
        let hashes = h.finish();
        assert_eq!(hashes.len() as u64, piece_count(len as u64, piece));
        let r = Receiving::new(1, 9, 100, b"{}".to_vec(), len as u64, piece, 0);
        (data, hashes, r)
    }

    /// Sends what the receiver asks for until it is done, writing into `out`;
    /// `corrupt` damages the first copy of the chunk at that offset.
    fn run(data: &[u8], r: &mut Receiving, out: &mut [u8], mut corrupt: Option<u64>) -> u32 {
        let mut gets = 0;
        while let Some((mut offset, count)) = r.want(false) {
            gets += 1;
            for _ in 0..count {
                if offset >= r.len {
                    break;
                }
                let end = chunk_end(offset, r.len, r.piece_bytes);
                let mut chunk = data[offset as usize..end as usize].to_vec();
                if corrupt == Some(offset) {
                    chunk[0] ^= 1;
                    corrupt = None;
                }
                match r.accept(offset, &chunk) {
                    Chunk::Write { offset, .. } | Chunk::Done { offset } => out[offset as usize..offset as usize + chunk.len()].copy_from_slice(&chunk),
                    Chunk::Bad { .. } => break,
                    Chunk::Ignore => panic!("in order"),
                }
                offset = end;
            }
        }
        gets
    }

    #[test]
    fn receives_checks_and_asks_again_for_a_bad_piece() {
        // Pieces of 3 MiB: chunks never cross them.
        let piece = 3 * SNAPSHOT_CHUNK;
        let (data, hashes, mut r) = setup((20 * SNAPSHOT_CHUNK + 12345) as usize, piece);
        assert_eq!(r.want(false), None, "nothing until the manifest is complete");
        for (first, part) in hash_messages(&hashes) {
            assert!(!r.on_hashes(first + 1, part.clone()), "out of order");
            assert!(r.on_hashes(first, part));
        }
        assert_eq!(r.digest(), Some(digest(r.len, piece, &hashes)));
        let mut out = vec![0; data.len()];
        // The chunk at 4 MiB (in the second piece) arrives damaged once.
        run(&data, &mut r, &mut out, Some(4 * SNAPSHOT_CHUNK));
        assert!(r.is_done());
        assert_eq!(out, data);
        assert_eq!(r.accept(0, &data[..10]), Chunk::Ignore, "nothing more is taken");
    }

    #[test]
    fn a_transfer_resumes_from_the_last_checked_piece() {
        let piece = 2 * SNAPSHOT_CHUNK;
        let (data, hashes, mut r) = setup((7 * SNAPSHOT_CHUNK) as usize, piece);
        r.on_hashes(0, hashes.clone());
        let (offset, _) = r.want(false).unwrap();
        assert_eq!(offset, 0);
        assert_eq!(r.want(false), None, "already asked");
        // Three chunks arrive, then the peer goes.
        let mut checked = 0;
        for k in 0..3 {
            let o = k * SNAPSHOT_CHUNK;
            if let Chunk::Write { checked: Some(c), .. } = r.accept(o, &data[o as usize..(o + SNAPSHOT_CHUNK) as usize]) {
                checked = c;
            }
        }
        assert_eq!((checked, r.checked()), (1, 1));
        // A new receiver for the same dump starts after the checked piece.
        let (_, _, mut again) = setup(data.len(), piece);
        again.on_hashes(0, hashes.clone());
        assert_eq!(again.digest(), r.digest());
        again.resume(checked);
        assert_eq!(again.want(false).map(|w| w.0), Some(piece));
        assert_eq!(again.want(true).map(|w| w.0), Some(piece), "asked again after a timeout");
        again.resume(checked);
        let mut out = data.clone();
        out[piece as usize..].fill(0);
        run(&data, &mut again, &mut out, None);
        assert!(again.is_done());
        assert_eq!(out, data);
    }

    #[test]
    fn chunks_stay_within_pieces_and_a_small_dump_is_one_chunk() {
        let piece = SNAPSHOT_CHUNK + SNAPSHOT_CHUNK / 2;
        assert_eq!(chunk_end(0, 10 * piece, piece), SNAPSHOT_CHUNK);
        assert_eq!(chunk_end(SNAPSHOT_CHUNK, 10 * piece, piece), piece, "cut at the piece's end");
        assert_eq!(chunk_end(piece, 10 * piece, piece), piece + SNAPSHOT_CHUNK);
        let (data, hashes, mut r) = setup(5000, SNAPSHOT_PIECE);
        r.on_hashes(0, hashes);
        let mut out = vec![0; data.len()];
        assert_eq!(run(&data, &mut r, &mut out, None), 1);
        assert_eq!(out, data);
        assert_eq!(hash_messages(&vec![[0; 32]; HASHES_PER_MESSAGE * 2 + 1]).iter().map(|m| (m.0, m.1.len())).collect::<Vec<_>>(), vec![(0, 4096), (4096, 4096), (8192, 1)]);
    }
}
