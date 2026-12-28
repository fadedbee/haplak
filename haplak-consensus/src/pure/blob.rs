//! Blobs: files kept beside the log, which the log refers to only by a
//! commitment, so that commands stay small however large the files.
//!
//! A blob is some content and its [`Manifest`]: 16 random bytes (the
//! nonce), the content's length, and the SHA-256 of each 1 MiB piece of it.
//! The blob's [`Commitment`] is the SHA-256 of the manifest's canonical
//! bytes.  Because of the nonce, the commitment can't be used to test
//! guesses at the content (it may appear in logs and exports), and no two
//! blobs share one.
//!
//! A receiver checks the manifest against the commitment, and each piece
//! against the manifest, so a peer can never substitute content.  All of
//! this is pure: the nonce is an input.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::fmt;

/// The size of a piece: content is hashed, sent and fetched in pieces.
pub const PIECE: usize = 1 << 20;

/// Bytes of random nonce in a manifest.
pub const NONCE_LEN: usize = 16;

/// What a manifest's canonical bytes start with.
const MAGIC: &[u8; 8] = b"qpx-item";

/// The SHA-256 of an item's manifest, which names the item everywhere: in
/// the log, on disk (`blobs/<hex>.data`) and on the wire.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Commitment(pub [u8; 32]);

impl Commitment {
    pub fn hex(&self) -> String {
        hex(&self.0)
    }

    pub fn from_hex(s: &str) -> Option<Commitment> {
        unhex(s).and_then(|b| <[u8; 32]>::try_from(b).ok()).map(Commitment)
    }
}

impl fmt::Display for Commitment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

impl fmt::Debug for Commitment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Commitment({})", &self.hex()[..12])
    }
}

impl Serialize for Commitment {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.hex())
    }
}

impl<'de> Deserialize<'de> for Commitment {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Commitment::from_hex(&s).ok_or_else(|| serde::de::Error::custom(format!("bad commitment {s:?}: expected 64 hex digits")))
    }
}

/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes of lower-case hex (upper case is refused, so each value has
/// one spelling).
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// What an item is: its nonce, its length, and the hash of each piece.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub nonce: [u8; NONCE_LEN],
    pub len: u64,
    pub pieces: Vec<[u8; 32]>,
}

/// How many pieces `len` bytes take (an empty item has none).
pub fn piece_count(len: u64) -> usize {
    len.div_ceil(PIECE as u64) as usize
}

impl Manifest {
    /// The manifest of `content`, with `nonce`.
    pub fn of(nonce: [u8; NONCE_LEN], content: &[u8]) -> Manifest {
        let pieces = content.chunks(PIECE).map(|p| Sha256::digest(p).into()).collect();
        Manifest { nonce, len: content.len() as u64, pieces }
    }

    /// The canonical bytes: `qpx-item`, the nonce, the length (8 bytes,
    /// big-endian), then each piece's hash.  This is what `.manifest`
    /// files hold, and what the commitment hashes.
    pub fn bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(MAGIC.len() + NONCE_LEN + 8 + 32 * self.pieces.len());
        b.extend_from_slice(MAGIC);
        b.extend_from_slice(&self.nonce);
        b.extend_from_slice(&self.len.to_be_bytes());
        for p in &self.pieces {
            b.extend_from_slice(p);
        }
        b
    }

    /// A manifest from its canonical bytes, if they are one: the right
    /// magic, and exactly as many piece hashes as the length needs.
    pub fn from_bytes(b: &[u8]) -> Option<Manifest> {
        let head = MAGIC.len() + NONCE_LEN + 8;
        if b.len() < head || &b[..MAGIC.len()] != MAGIC || !(b.len() - head).is_multiple_of(32) {
            return None;
        }
        let nonce = b[MAGIC.len()..MAGIC.len() + NONCE_LEN].try_into().ok()?;
        let len = u64::from_be_bytes(b[MAGIC.len() + NONCE_LEN..head].try_into().ok()?);
        let pieces: Vec<[u8; 32]> = b[head..].chunks(32).map(|c| c.try_into().expect("32 bytes")).collect();
        (pieces.len() == piece_count(len)).then_some(Manifest { nonce, len, pieces })
    }

    pub fn commitment(&self) -> Commitment {
        Commitment(Sha256::digest(self.bytes()).into())
    }

    /// How long piece `index` must be.
    pub fn piece_len(&self, index: usize) -> Option<usize> {
        if index >= self.pieces.len() {
            return None;
        }
        let start = index as u64 * PIECE as u64;
        Some((self.len - start).min(PIECE as u64) as usize)
    }

    /// Whether `data` is piece `index` of this item.
    pub fn check_piece(&self, index: usize, data: &[u8]) -> bool {
        self.piece_len(index) == Some(data.len()) && <[u8; 32]>::from(Sha256::digest(data)) == self.pieces[index]
    }

    /// Whether `content` is the whole item.
    pub fn check(&self, content: &[u8]) -> bool {
        content.len() as u64 == self.len && content.chunks(PIECE).enumerate().all(|(i, p)| self.check_piece(i, p))
    }
}

/// Builds a manifest as content arrives in any sizes: each complete piece
/// is hashed as soon as it is.
#[derive(Clone)]
pub struct PieceHasher {
    nonce: [u8; NONCE_LEN],
    len: u64,
    pieces: Vec<[u8; 32]>,
    current: Sha256,
    in_current: usize,
}

impl PieceHasher {
    pub fn new(nonce: [u8; NONCE_LEN]) -> Self {
        PieceHasher { nonce, len: 0, pieces: Vec::new(), current: Sha256::new(), in_current: 0 }
    }

    /// Adds the next bytes.
    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let take = (PIECE - self.in_current).min(data.len());
            self.current.update(&data[..take]);
            self.in_current += take;
            self.len += take as u64;
            data = &data[take..];
            if self.in_current == PIECE {
                self.pieces.push(std::mem::take(&mut self.current).finalize().into());
                self.in_current = 0;
            }
        }
    }

    /// Bytes so far.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The manifest of everything added.
    pub fn finish(mut self) -> Manifest {
        if self.in_current > 0 {
            self.pieces.push(self.current.finalize().into());
        }
        Manifest { nonce: self.nonce, len: self.len, pieces: self.pieces }
    }
}

/// A command's reference to an item: one uploaded first (to a quorum's
/// `incoming/`), which never travels in the command. Deciding the slot
/// promotes it to the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub c: Commitment,
}

impl Item {
    /// A reference to the uploaded item `c`.
    pub fn new(c: Commitment) -> Item {
        Item { c }
    }
}

/// Bytes, in JSON as standard base64 (for pieces of files in bulk messages).
pub mod b64 {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD.decode(&s).map_err(|_| serde::de::Error::custom("bad base64"))
    }
}

/// Bytes, in JSON as lower-case hex (for manifests in bulk messages).
pub mod hexbytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::hex(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        super::unhex(&s).ok_or_else(|| serde::de::Error::custom("bad hex"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_round_trip_and_commit() {
        let content: Vec<u8> = (0..(PIECE * 2 + 5)).map(|i| (i % 251) as u8).collect();
        let m = Manifest::of([7; NONCE_LEN], &content);
        assert_eq!((m.len, m.pieces.len()), (content.len() as u64, 3));
        assert_eq!(Manifest::from_bytes(&m.bytes()), Some(m.clone()));
        assert!(m.check(&content));
        assert!(m.check_piece(2, &content[2 * PIECE..]));
        assert!(!m.check_piece(1, &content[2 * PIECE..]), "wrong piece");
        assert!(!m.check_piece(3, b""), "no such piece");
        let mut other = content.clone();
        other[PIECE + 1] ^= 1;
        assert!(!m.check(&other));
        assert_ne!(Manifest::of([8; NONCE_LEN], &content).commitment(), m.commitment(), "the nonce makes identical content differ");
        let empty = Manifest::of([0; NONCE_LEN], b"");
        assert_eq!((empty.pieces.len(), Manifest::from_bytes(&empty.bytes())), (0, Some(empty.clone())));
        // A manifest whose piece count doesn't match its length is not one.
        let mut short = m.bytes();
        short.truncate(short.len() - 32);
        assert_eq!(Manifest::from_bytes(&short), None);
        assert_eq!(Manifest::from_bytes(b"qpx-itemxx"), None);
    }

    #[test]
    fn the_hasher_matches_whatever_the_write_sizes() {
        let content: Vec<u8> = (0..(PIECE + 300)).map(|i| (i % 13) as u8).collect();
        for step in [1usize, 7, 4096, PIECE, PIECE + 1] {
            let mut h = PieceHasher::new([1; NONCE_LEN]);
            for part in content.chunks(step.min(content.len()).max(1)).take(if step == 1 { 0 } else { usize::MAX }) {
                h.update(part);
            }
            if step == 1 {
                h.update(&content);
            }
            assert_eq!(h.finish(), Manifest::of([1; NONCE_LEN], &content), "step {step}");
        }
    }

    #[test]
    fn items_are_references() {
        let c = Manifest::of([3; NONCE_LEN], b"a picture").commitment();
        let item = Item::new(c);
        assert_eq!(serde_json::to_string(&item).unwrap(), format!("{{\"c\":\"{}\"}}", c.hex()));
        assert_eq!(serde_json::from_str::<Item>(&serde_json::to_string(&item).unwrap()).unwrap(), item);
        assert!(serde_json::from_str::<Item>(&format!("{{\"c\":\"{}\",\"in\":true}}", c.hex())).is_err(), "an older format is refused");
        assert_eq!(Commitment::from_hex(&c.hex().to_uppercase()), None, "one spelling");
    }
}
