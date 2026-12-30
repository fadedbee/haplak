//! Moving files between nodes, on the bulk stream (a connection of its own
//! to each peer, so files never queue behind or ahead of consensus).
//!
//! **Uploads.** A node receiving a file (see [`crate::runtime::Incoming`])
//! sends each 1 MiB piece to every peer as soon as it has it ([`Bulk::Begin`],
//! then [`Bulk::Piece`]s), and once the file is complete, its manifest
//! ([`Bulk::Finish`]).  Each peer checks every piece against the manifest, keeps
//! the item in its `incoming/`, and answers [`Bulk::Held`]; one missing pieces
//! answers [`Bulk::Want`], and the sender sends them again.  The upload is
//! done once a quorum (the sender included) holds it.
//!
//! **Fetching.** A node missing an item that a decided slot names asks a
//! peer for it ([`Bulk::Wanted`]), from the first piece it lacks; the peer
//! sends the pieces ([`Bulk::ItemPiece`]), each with the manifest, or
//! [`Bulk::NoItem`].  Each piece is checked as it arrives.
//!
//! **Snapshots.** A node that needs one asks a peer ([`Bulk::SnapshotWanted`])
//! and receives it as [`super::snapshot`] describes.
//!
//! The trackers here are pure: the runtime does the files and the sending.

use super::blob::{hex, piece_count, unhex, Commitment, Manifest};
use super::types::{quorum, NodeId, Slot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A bulk message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bulk {
    /// An upload starts: `id` is the sender's (unique within its
    /// incarnation).
    Begin { id: u64 },
    /// Piece `index` of upload `id`.
    Piece { id: u64, index: u32, data: Vec<u8> },
    /// Upload `id` is complete: its manifest's canonical bytes.
    Finish { id: u64, manifest: Vec<u8> },
    /// The receiver holds upload `id`, as item `c`, durably.
    Held { id: u64, c: Commitment },
    /// The receiver lacks these pieces of upload `id` (all of them, and the
    /// `Begin`, with `restart`, as when it restarted meanwhile).
    Want { id: u64, pieces: Vec<u32>, restart: bool },
    /// The receiver won't hold upload `id` (short of disk, say).
    Refused { id: u64, reason: String },
    /// Upload `id` is abandoned: delete what has arrived.
    Abort { id: u64 },
    /// A node lacks item `c`: send it, from piece `from`.
    Wanted { c: Commitment, from: u32 },
    /// Piece `index` of item `c`, with its manifest.
    ItemPiece { c: Commitment, manifest: Vec<u8>, index: u32, data: Vec<u8> },
    /// The sender doesn't hold item `c`.
    NoItem { c: Commitment },
    /// Send me a snapshot at or after slot `from` (see [`super::snapshot`]).
    SnapshotWanted { from: Slot },
    /// Snapshot `id`: the sender's application state at `slot`, `len` bytes
    /// hashed in pieces of `piece_bytes`, with the sender's base at `slot`
    /// (as JSON).  The pieces' hashes follow.
    SnapshotOffer { id: u64, slot: Slot, len: u64, piece_bytes: u64, base: Vec<u8> },
    /// The hashes of pieces `first..` of snapshot `id`.
    SnapshotHashes { id: u64, first: u32, hashes: Vec<[u8; 32]> },
    /// Send `count` chunks of snapshot `id` from byte `offset`.
    SnapshotGet { id: u64, offset: u64, count: u32 },
    /// The chunk of snapshot `id` at byte `offset`.
    SnapshotChunk { id: u64, offset: u64, data: Vec<u8> },
    /// No snapshot from this peer, and why; with `wait`, it is writing one
    /// and will offer it when it is ready.
    NoSnapshot { reason: String, wait: bool },
}

/// [`Bulk`] in JSON: bytes as base64 (pieces) or hex (manifests).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum JBulk {
    Begin {
        id: u64,
    },
    Piece {
        id: u64,
        index: u32,
        #[serde(with = "super::blob::b64")]
        data: Vec<u8>,
    },
    Finish {
        id: u64,
        #[serde(with = "super::blob::hexbytes")]
        manifest: Vec<u8>,
    },
    Held {
        id: u64,
        c: Commitment,
    },
    Want {
        id: u64,
        pieces: Vec<u32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        restart: bool,
    },
    Refused {
        id: u64,
        reason: String,
    },
    Abort {
        id: u64,
    },
    Wanted {
        c: Commitment,
        from: u32,
    },
    ItemPiece {
        c: Commitment,
        #[serde(with = "super::blob::hexbytes")]
        manifest: Vec<u8>,
        index: u32,
        #[serde(with = "super::blob::b64")]
        data: Vec<u8>,
    },
    NoItem {
        c: Commitment,
    },
    SnapshotWanted {
        from: Slot,
    },
    SnapshotOffer {
        id: u64,
        slot: Slot,
        len: u64,
        piece_bytes: u64,
        #[serde(with = "super::blob::b64")]
        base: Vec<u8>,
    },
    SnapshotHashes {
        id: u64,
        first: u32,
        hashes: Vec<String>,
    },
    SnapshotGet {
        id: u64,
        offset: u64,
        count: u32,
    },
    SnapshotChunk {
        id: u64,
        offset: u64,
        #[serde(with = "super::blob::b64")]
        data: Vec<u8>,
    },
    NoSnapshot {
        reason: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wait: bool,
    },
}

/// [`Bulk`] in postcard: every field always there, in order.
#[derive(Serialize, Deserialize)]
pub(super) enum PBulk {
    Begin { id: u64 },
    Piece { id: u64, index: u32, data: Vec<u8> },
    Finish { id: u64, manifest: Vec<u8> },
    Held { id: u64, c: [u8; 32] },
    Want { id: u64, pieces: Vec<u32>, restart: bool },
    Refused { id: u64, reason: String },
    Abort { id: u64 },
    Wanted { c: [u8; 32], from: u32 },
    ItemPiece { c: [u8; 32], manifest: Vec<u8>, index: u32, data: Vec<u8> },
    NoItem { c: [u8; 32] },
    SnapshotWanted { from: Slot },
    SnapshotOffer { id: u64, slot: Slot, len: u64, piece_bytes: u64, base: Vec<u8> },
    SnapshotHashes { id: u64, first: u32, hashes: Vec<[u8; 32]> },
    SnapshotGet { id: u64, offset: u64, count: u32 },
    SnapshotChunk { id: u64, offset: u64, data: Vec<u8> },
    NoSnapshot { reason: String, wait: bool },
}

impl From<&Bulk> for JBulk {
    fn from(b: &Bulk) -> JBulk {
        match b.clone() {
            Bulk::Begin { id } => JBulk::Begin { id },
            Bulk::Piece { id, index, data } => JBulk::Piece { id, index, data },
            Bulk::Finish { id, manifest } => JBulk::Finish { id, manifest },
            Bulk::Held { id, c } => JBulk::Held { id, c },
            Bulk::Want { id, pieces, restart } => JBulk::Want { id, pieces, restart },
            Bulk::Refused { id, reason } => JBulk::Refused { id, reason },
            Bulk::Abort { id } => JBulk::Abort { id },
            Bulk::Wanted { c, from } => JBulk::Wanted { c, from },
            Bulk::ItemPiece { c, manifest, index, data } => JBulk::ItemPiece { c, manifest, index, data },
            Bulk::NoItem { c } => JBulk::NoItem { c },
            Bulk::SnapshotWanted { from } => JBulk::SnapshotWanted { from },
            Bulk::SnapshotOffer { id, slot, len, piece_bytes, base } => JBulk::SnapshotOffer { id, slot, len, piece_bytes, base },
            Bulk::SnapshotHashes { id, first, hashes } => JBulk::SnapshotHashes { id, first, hashes: hashes.iter().map(|h| hex(h)).collect() },
            Bulk::SnapshotGet { id, offset, count } => JBulk::SnapshotGet { id, offset, count },
            Bulk::SnapshotChunk { id, offset, data } => JBulk::SnapshotChunk { id, offset, data },
            Bulk::NoSnapshot { reason, wait } => JBulk::NoSnapshot { reason, wait },
        }
    }
}

impl JBulk {
    pub(super) fn into_bulk(self) -> Option<Bulk> {
        Some(match self {
            JBulk::Begin { id } => Bulk::Begin { id },
            JBulk::Piece { id, index, data } => Bulk::Piece { id, index, data },
            JBulk::Finish { id, manifest } => Bulk::Finish { id, manifest },
            JBulk::Held { id, c } => Bulk::Held { id, c },
            JBulk::Want { id, pieces, restart } => Bulk::Want { id, pieces, restart },
            JBulk::Refused { id, reason } => Bulk::Refused { id, reason },
            JBulk::Abort { id } => Bulk::Abort { id },
            JBulk::Wanted { c, from } => Bulk::Wanted { c, from },
            JBulk::ItemPiece { c, manifest, index, data } => Bulk::ItemPiece { c, manifest, index, data },
            JBulk::NoItem { c } => Bulk::NoItem { c },
            JBulk::SnapshotWanted { from } => Bulk::SnapshotWanted { from },
            JBulk::SnapshotOffer { id, slot, len, piece_bytes, base } => Bulk::SnapshotOffer { id, slot, len, piece_bytes, base },
            JBulk::SnapshotHashes { id, first, hashes } => {
                let hashes = hashes.iter().map(|h| <[u8; 32]>::try_from(unhex(h)?).ok()).collect::<Option<Vec<_>>>()?;
                Bulk::SnapshotHashes { id, first, hashes }
            }
            JBulk::SnapshotGet { id, offset, count } => Bulk::SnapshotGet { id, offset, count },
            JBulk::SnapshotChunk { id, offset, data } => Bulk::SnapshotChunk { id, offset, data },
            JBulk::NoSnapshot { reason, wait } => Bulk::NoSnapshot { reason, wait },
        })
    }
}

impl From<&Bulk> for PBulk {
    fn from(b: &Bulk) -> PBulk {
        match b.clone() {
            Bulk::Begin { id } => PBulk::Begin { id },
            Bulk::Piece { id, index, data } => PBulk::Piece { id, index, data },
            Bulk::Finish { id, manifest } => PBulk::Finish { id, manifest },
            Bulk::Held { id, c } => PBulk::Held { id, c: c.0 },
            Bulk::Want { id, pieces, restart } => PBulk::Want { id, pieces, restart },
            Bulk::Refused { id, reason } => PBulk::Refused { id, reason },
            Bulk::Abort { id } => PBulk::Abort { id },
            Bulk::Wanted { c, from } => PBulk::Wanted { c: c.0, from },
            Bulk::ItemPiece { c, manifest, index, data } => PBulk::ItemPiece { c: c.0, manifest, index, data },
            Bulk::NoItem { c } => PBulk::NoItem { c: c.0 },
            Bulk::SnapshotWanted { from } => PBulk::SnapshotWanted { from },
            Bulk::SnapshotOffer { id, slot, len, piece_bytes, base } => PBulk::SnapshotOffer { id, slot, len, piece_bytes, base },
            Bulk::SnapshotHashes { id, first, hashes } => PBulk::SnapshotHashes { id, first, hashes },
            Bulk::SnapshotGet { id, offset, count } => PBulk::SnapshotGet { id, offset, count },
            Bulk::SnapshotChunk { id, offset, data } => PBulk::SnapshotChunk { id, offset, data },
            Bulk::NoSnapshot { reason, wait } => PBulk::NoSnapshot { reason, wait },
        }
    }
}

impl From<PBulk> for Bulk {
    fn from(b: PBulk) -> Bulk {
        match b {
            PBulk::Begin { id } => Bulk::Begin { id },
            PBulk::Piece { id, index, data } => Bulk::Piece { id, index, data },
            PBulk::Finish { id, manifest } => Bulk::Finish { id, manifest },
            PBulk::Held { id, c } => Bulk::Held { id, c: Commitment(c) },
            PBulk::Want { id, pieces, restart } => Bulk::Want { id, pieces, restart },
            PBulk::Refused { id, reason } => Bulk::Refused { id, reason },
            PBulk::Abort { id } => Bulk::Abort { id },
            PBulk::Wanted { c, from } => Bulk::Wanted { c: Commitment(c), from },
            PBulk::ItemPiece { c, manifest, index, data } => Bulk::ItemPiece { c: Commitment(c), manifest, index, data },
            PBulk::NoItem { c } => Bulk::NoItem { c: Commitment(c) },
            PBulk::SnapshotWanted { from } => Bulk::SnapshotWanted { from },
            PBulk::SnapshotOffer { id, slot, len, piece_bytes, base } => Bulk::SnapshotOffer { id, slot, len, piece_bytes, base },
            PBulk::SnapshotHashes { id, first, hashes } => Bulk::SnapshotHashes { id, first, hashes },
            PBulk::SnapshotGet { id, offset, count } => Bulk::SnapshotGet { id, offset, count },
            PBulk::SnapshotChunk { id, offset, data } => Bulk::SnapshotChunk { id, offset, data },
            PBulk::NoSnapshot { reason, wait } => Bulk::NoSnapshot { reason, wait },
        }
    }
}

/// An upload this node is sending: which peers hold it, and what to do
/// about the others.
#[derive(Clone, Debug)]
pub struct Sending {
    pub id: u64,
    /// Set once the file is complete.
    pub finished: Option<(Commitment, Manifest)>,
    /// Peers (not this node) that hold it.
    pub held: BTreeSet<NodeId>,
    /// Peers that refused it, and why.
    pub refused: BTreeMap<NodeId, String>,
    /// When to send the finish again to peers that haven't answered.
    pub retry_at: u64,
    me: NodeId,
    n: usize,
}

/// What a sender should do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendStep {
    /// Keep going.
    Wait,
    /// A quorum (this node included) holds the item.
    Quorum,
    /// So many peers refused that no quorum can hold it: the reasons.
    Impossible(Vec<String>),
}

impl Sending {
    pub fn new(id: u64, me: NodeId, n: usize) -> Self {
        Sending { id, finished: None, held: BTreeSet::new(), refused: BTreeMap::new(), retry_at: 0, me, n }
    }

    /// Peers other than this node.
    pub fn peers(&self) -> impl Iterator<Item = NodeId> + '_ {
        (0..self.n as NodeId).filter(move |&p| p != self.me)
    }

    /// Peers that neither hold nor refused it.
    pub fn unanswered(&self) -> Vec<NodeId> {
        self.peers().filter(|p| !self.held.contains(p) && !self.refused.contains_key(p)).collect()
    }

    /// Where things stand.
    pub fn step(&self) -> SendStep {
        let need = quorum(self.n);
        if self.held.len() + 1 >= need {
            return SendStep::Quorum;
        }
        let possible = self.n - self.refused.len();
        if possible < need {
            return SendStep::Impossible(self.refused.values().cloned().collect());
        }
        SendStep::Wait
    }

    /// A peer answered `Held`; ignored unless for this item.
    pub fn on_held(&mut self, from: NodeId, c: &Commitment) {
        if self.finished.as_ref().is_some_and(|(sc, _)| sc == c) {
            self.held.insert(from);
            self.refused.remove(&from);
        }
    }

    pub fn on_refused(&mut self, from: NodeId, reason: String) {
        self.refused.insert(from, reason);
    }
}

/// An upload a peer is sending to this node: which pieces have arrived.
#[derive(Clone, Debug, Default)]
pub struct Receiving {
    pub pieces: BTreeSet<u32>,
    /// Bytes arrived, for the size limit.
    pub bytes: u64,
}

impl Receiving {
    /// The pieces of `manifest` not yet here.
    pub fn missing(&self, manifest: &Manifest) -> Vec<u32> {
        (0..manifest.pieces.len() as u32).filter(|i| !self.pieces.contains(i)).collect()
    }
}

/// Checks a finish: the manifest must be one, and must name `c` if given.
pub fn parse_finish(manifest: &[u8]) -> Option<(Commitment, Manifest)> {
    let m = Manifest::from_bytes(manifest)?;
    Some((m.commitment(), m))
}

/// A missing item being fetched.
#[derive(Clone, Debug)]
pub struct Fetching {
    /// The peer asked, and when to give it up.
    pub peer: NodeId,
    pub until: u64,
    /// Pieces arrived, in order; the next wanted is `next`.
    pub next: u32,
    pub manifest: Option<Manifest>,
}

/// Fetching rules: how long to wait for a peer, and which to ask next.
pub struct FetchPolicy {
    pub me: NodeId,
    pub n: usize,
    /// Give a peer this long to send the next piece.
    pub patience_ms: u64,
}

impl FetchPolicy {
    /// The peer to ask after `last` (round robin, never this node).
    pub fn next_peer(&self, last: Option<NodeId>) -> Option<NodeId> {
        self.next_peer_up(last, |_| true)
    }

    /// The peer to ask after `last`, of those that are `up`: waiting for one that has stopped
    /// would hold up the other missing items too.  `last` itself, if it's the only one.
    pub fn next_peer_up(&self, last: Option<NodeId>, up: impl Fn(NodeId) -> bool) -> Option<NodeId> {
        let (n, last) = (self.n as NodeId, last.unwrap_or(self.me));
        (1..=n).map(|i| (last + i) % n).find(|&p| p != self.me && up(p))
    }

    /// Accepts piece `index` of item `c`, given what is being fetched; the
    /// manifest it carries must name `c`, and the piece must match it.
    /// `Some(true)` when that was the last piece, `Some(false)` when more
    /// are wanted, `None` when the piece is refused.
    pub fn accept(&self, f: &mut Fetching, c: &Commitment, manifest: &[u8], index: u32, data: &[u8], now: u64) -> Option<bool> {
        let m = match &f.manifest {
            Some(m) => m.clone(),
            None => {
                let m = Manifest::from_bytes(manifest)?;
                if m.commitment() != *c {
                    return None;
                }
                f.manifest = Some(m.clone());
                m
            }
        };
        if index != f.next || !m.check_piece(index as usize, data) {
            return None;
        }
        f.next += 1;
        f.until = now + self.patience_ms;
        Some(f.next as usize == piece_count(m.len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::blob::{NONCE_LEN, PIECE};

    #[test]
    fn a_sender_needs_a_quorum_and_gives_up_when_refused() {
        let m = Manifest::of([1; NONCE_LEN], b"file");
        let c = m.commitment();
        let mut s = Sending::new(7, 0, 5);
        s.finished = Some((c, m));
        assert_eq!(s.step(), SendStep::Wait);
        s.on_held(1, &Commitment([9; 32]));
        assert_eq!(s.held.len(), 0, "another item's ack doesn't count");
        s.on_held(1, &c);
        assert_eq!(s.step(), SendStep::Wait, "2 of 5 isn't a quorum");
        s.on_held(3, &c);
        assert_eq!(s.step(), SendStep::Quorum);
        assert_eq!(s.unanswered(), [2, 4]);

        let mut t = Sending::new(8, 0, 3);
        t.on_refused(1, "short of disk".into());
        assert_eq!(t.step(), SendStep::Wait);
        t.on_refused(2, "short of disk".into());
        assert_eq!(t.step(), SendStep::Impossible(vec!["short of disk".into(), "short of disk".into()]));
        assert_eq!(Sending::new(1, 0, 1).step(), SendStep::Quorum, "a single node is its own quorum");
    }

    #[test]
    fn fetched_pieces_are_checked_in_order() {
        let content: Vec<u8> = (0..PIECE + 10).map(|i| i as u8).collect();
        let m = Manifest::of([2; NONCE_LEN], &content);
        let c = m.commitment();
        let p = FetchPolicy { me: 0, n: 3, patience_ms: 5000 };
        assert_eq!((p.next_peer(None), p.next_peer(Some(1)), p.next_peer(Some(2))), (Some(1), Some(2), Some(1)));
        assert_eq!((p.next_peer_up(None, |i| i != 1), p.next_peer_up(Some(2), |i| i != 1)), (Some(2), Some(2)), "node 1 has stopped");
        assert_eq!(p.next_peer_up(Some(1), |_| false), None, "nobody to ask");
        assert_eq!(FetchPolicy { me: 0, n: 1, patience_ms: 5000 }.next_peer(None), None, "alone");
        let mut f = Fetching { peer: 1, until: 0, next: 0, manifest: None };
        let other = Manifest::of([3; NONCE_LEN], &content);
        assert_eq!(p.accept(&mut f, &c, &other.bytes(), 0, &content[..PIECE], 1), None, "a manifest for another item");
        assert_eq!(p.accept(&mut f, &c, &m.bytes(), 1, &content[PIECE..], 1), None, "out of order");
        assert_eq!(p.accept(&mut f, &c, &m.bytes(), 0, &content[..PIECE - 1], 1), None, "a bad piece");
        assert_eq!(p.accept(&mut f, &c, &m.bytes(), 0, &content[..PIECE], 1), Some(false));
        assert_eq!(p.accept(&mut f, &c, &m.bytes(), 1, &content[PIECE..], 2), Some(true));
        assert_eq!(f.until, 5002);
    }

    #[test]
    fn receivers_know_what_they_lack() {
        let content = vec![0u8; PIECE * 3];
        let m = Manifest::of([4; NONCE_LEN], &content);
        let mut r = Receiving::default();
        r.pieces.insert(1);
        assert_eq!(r.missing(&m), [0, 2]);
        assert_eq!(parse_finish(&m.bytes()).map(|(c, _)| c), Some(m.commitment()));
        assert_eq!(parse_finish(b"junk"), None);
    }
}
