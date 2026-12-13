//! Encryption's sessions, in the style of WireGuard: each node agrees fresh
//! keys with each peer every two minutes, in a Noise handshake
//! (`Noise_NNpsk0_25519_AESGCM_SHA256`) authenticated by the cluster's shared
//! secret, and erases them soon after.  So traffic recorded today cannot be
//! decrypted later, even by someone who steals the secret.
//!
//! * **One session per direction.**  A alone starts the sessions that carry
//!   A's frames to B (A is the initiator), and B alone those for B to A, so
//!   the two never race.
//! * **The handshake** is one round trip: `init` (A's fresh public key, under
//!   the secret) and `reply` (B's).  Its prologue binds the format version,
//!   the cluster, `from`, `to`, A's incarnation and the handshake id, and
//!   each message's payload is its sender's incarnation, so both are
//!   authenticated.  B's reply proves to A that B holds the secret; A's first
//!   data frame proves the same to B.
//! * **No replays.**  Handshake ids count up in each of A's incarnations, and
//!   B refuses an `init` unless its (incarnation, id) is newer than any it
//!   has accepted from A.  It checks that before any Diffie-Hellman work.
//! * **Restarts.**  A peer's first `init` (or `reply`) after it restarts
//!   carries its new incarnation, so its old sessions are dropped, and a new
//!   sending session to it is started at once.
//! * **Keys.**  Frames are encrypted with AES-256-GCM under the keys of
//!   snow's raw split, because each frame chooses its own nonce and
//!   authenticates its header (see [`super::frame`]).
//!
//! Everything here is pure: the time and the randomness are inputs.

use super::frame::{DataHeader, Handshake, Stream, DATA_HEADER, INIT, NOISE_LEN, REPLY, SESSION_ID, TAG_LEN, VERSION};
use super::mac::hkdf_sha256;
use super::rng::Rng;
use super::rtt::Stamp;
use super::types::NodeId;
use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::AeadInPlace;
use aes_gcm::{Aes256Gcm, KeyInit};
use snow::params::{CipherChoice, DHChoice, HashChoice};
use snow::resolvers::{CryptoResolver, DefaultResolver};
use snow::types::{Cipher, Dh, Hash, Random};
use zeroize::Zeroize;

/// A sender starts a new handshake once its session is this old.
pub const REKEY_AFTER_MS: u64 = 120_000;
/// ... or has sent this many frames.
pub const REKEY_AFTER_FRAMES: u64 = 1 << 24;
/// A session is not used, or accepted, after this; its keys are then erased.
pub const REJECT_AFTER_MS: u64 = 180_000;
/// An unanswered handshake is replaced by a new one after this, plus up to
/// [`RETRY_JITTER_MS`].
pub const HANDSHAKE_RETRY_MS: u64 = 1_000;
pub const RETRY_JITTER_MS: u64 = 250;

const PATTERN: &str = "Noise_NNpsk0_25519_AESGCM_SHA256";
/// What the pre-shared key is derived from the secret with (HKDF's `info`).
const PSK_INFO: &[u8] = b"haplak-consensus noise psk";

/// A source of random bytes: the operating system's in the runtime, a
/// seeded generator in the simulator (so simulations stay deterministic).
pub trait Entropy: Send {
    fn fill(&mut self, buf: &mut [u8]);
}

impl Entropy for Rng {
    fn fill(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let n = chunk.len();
            chunk.copy_from_slice(&self.next_u64().to_le_bytes()[..n]);
        }
    }
}

/// snow's randomness for one handshake: bytes drawn from our [`Entropy`]
/// beforehand, since snow wants a source it can own.
struct Drawn(Vec<u8>);

impl Random for Drawn {
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), snow::Error> {
        if dest.len() > self.0.len() {
            return Err(snow::Error::Rng);
        }
        let rest = self.0.split_off(dest.len());
        dest.copy_from_slice(&self.0);
        self.0.zeroize();
        self.0 = rest;
        Ok(())
    }
}

impl Drop for Drawn {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// snow's default (RustCrypto) primitives, with [`Drawn`] randomness.
struct Resolver([u8; 32]);

impl CryptoResolver for Resolver {
    fn resolve_rng(&self) -> Option<Box<dyn Random>> {
        Some(Box::new(Drawn(self.0.to_vec())))
    }
    fn resolve_dh(&self, choice: &DHChoice) -> Option<Box<dyn Dh>> {
        DefaultResolver.resolve_dh(choice)
    }
    fn resolve_hash(&self, choice: &HashChoice) -> Option<Box<dyn Hash>> {
        DefaultResolver.resolve_hash(choice)
    }
    fn resolve_cipher(&self, choice: &CipherChoice) -> Option<Box<dyn Cipher>> {
        DefaultResolver.resolve_cipher(choice)
    }
}

impl Drop for Resolver {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// A session carrying this node's frames to a peer.
struct Sending {
    id: [u8; SESSION_ID],
    cipher: Aes256Gcm,
    created: u64,
    frames: u64,
}

/// A session carrying a peer's frames to this node.
struct Receiving {
    id: [u8; SESSION_ID],
    cipher: Aes256Gcm,
    created: u64,
    /// The sender's incarnation.
    inc: u32,
}

/// A handshake this node started.
struct Initiating {
    hs: snow::HandshakeState,
    hid: u64,
    retry_at: u64,
}

#[derive(Default)]
struct Peer {
    send: Option<Sending>,
    initiating: Option<Initiating>,
    /// Confirmed receiving sessions, newest first: the current one and the
    /// one before it, whose frames may still be arriving.
    recv: Vec<Receiving>,
    /// The session of the newest `init` accepted, until a frame decrypts under it.
    pending: Option<Receiving>,
    /// The (incarnation, handshake id) of the newest `init` accepted.
    newest_init: Option<(u32, u64)>,
    /// The peer's incarnation, as its newest authenticated handshake message gave it.
    inc: Option<u32>,
}

/// One node's sessions with every peer.
pub struct Sessions {
    me: NodeId,
    inc: u32,
    cluster: String,
    psk: [u8; 32],
    next_hid: u64,
    peers: Vec<Peer>,
    entropy: Box<dyn Entropy>,
}

/// What a data frame opened to: who sent it, in which incarnation, its
/// header and its plaintext.
#[derive(Debug, PartialEq, Eq)]
pub struct Opened {
    pub from: NodeId,
    pub inc: u32,
    pub header: DataHeader,
    pub plain: Vec<u8>,
}

/// What a handshake frame led to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Handshook {
    /// Frames to send to the peer: a reply, and perhaps a new `init` of ours.
    pub send: Vec<Vec<u8>>,
    /// A sending session to `peer` is now ready.
    pub ready: bool,
}

fn prologue(cluster: &str, from: NodeId, to: NodeId, inc: u32, hid: u64) -> Vec<u8> {
    let mut p = b"haplak-consensus".to_vec();
    p.push(VERSION as u8);
    p.extend_from_slice(&(cluster.len() as u16).to_le_bytes());
    p.extend_from_slice(cluster.as_bytes());
    p.extend_from_slice(&from.to_le_bytes());
    p.extend_from_slice(&to.to_le_bytes());
    p.extend_from_slice(&inc.to_le_bytes());
    p.extend_from_slice(&hid.to_le_bytes());
    p
}

/// The session id and the two keys (initiator to responder, and back) of a
/// finished handshake.
fn split(hs: &mut snow::HandshakeState) -> ([u8; SESSION_ID], Aes256Gcm, Aes256Gcm) {
    let id = hs.get_handshake_hash()[..SESSION_ID].try_into().expect("a SHA-256 hash");
    let (mut k1, mut k2) = hs.dangerously_get_raw_split();
    let keys = (Aes256Gcm::new(GenericArray::from_slice(&k1)), Aes256Gcm::new(GenericArray::from_slice(&k2)));
    k1.zeroize();
    k2.zeroize();
    (id, keys.0, keys.1)
}

impl Sessions {
    /// Sessions for node `me` (in incarnation `inc`) of a cluster of `n`.
    pub fn new(me: NodeId, n: usize, inc: u32, cluster: &str, secret: &[u8], entropy: Box<dyn Entropy>) -> Sessions {
        let psk = hkdf_sha256(&[], secret, PSK_INFO, 32).try_into().expect("32 bytes");
        Sessions { me, inc, cluster: cluster.into(), psk, next_hid: 0, peers: (0..n).map(|_| Peer::default()).collect(), entropy }
    }

    /// A handshake's state, with fresh randomness for its ephemeral key.
    fn handshake(&mut self, prologue: &[u8], initiator: bool) -> snow::HandshakeState {
        let mut seed = [0u8; 32];
        self.entropy.fill(&mut seed);
        let resolver = Box::new(Resolver(seed));
        seed.zeroize();
        let b = snow::Builder::with_resolver(PATTERN.parse().expect("a valid pattern"), resolver);
        let b = b.psk(0, &self.psk).expect("one psk").prologue(prologue).expect("one prologue");
        if initiator { b.build_initiator() } else { b.build_responder() }.expect("the parameters are valid")
    }

    fn peer(&self, p: NodeId) -> Option<&Peer> {
        (p != self.me).then(|| self.peers.get(p as usize)).flatten()
    }

    fn peer_mut(&mut self, p: NodeId) -> Option<&mut Peer> {
        let me = self.me;
        (p != me).then(|| self.peers.get_mut(p as usize)).flatten()
    }

    /// Whether frames to `to` can be sealed now.
    pub fn ready(&self, now: u64, to: NodeId) -> bool {
        self.peer(to).and_then(|p| p.send.as_ref()).is_some_and(|s| now - s.created < REJECT_AFTER_MS)
    }

    /// Starts a handshake with `to`, unless one is already under way: the
    /// `init` frame to send.
    pub fn start(&mut self, now: u64, to: NodeId) -> Option<Vec<u8>> {
        if self.peer(to)?.initiating.is_some() {
            return None;
        }
        Some(self.initiate(now, to))
    }

    /// A new handshake with `to`, replacing any under way.
    fn initiate(&mut self, now: u64, to: NodeId) -> Vec<u8> {
        let hid = self.next_hid;
        self.next_hid += 1;
        let pro = prologue(&self.cluster, self.me, to, self.inc, hid);
        let mut hs = self.handshake(&pro, true);
        let mut noise = [0u8; NOISE_LEN];
        let n = hs.write_message(&self.inc.to_le_bytes(), &mut noise).expect("an init fits");
        debug_assert_eq!(n, NOISE_LEN);
        let mut jitter = [0u8; 2];
        self.entropy.fill(&mut jitter);
        let retry_at = now + HANDSHAKE_RETRY_MS + u16::from_le_bytes(jitter) as u64 % (RETRY_JITTER_MS + 1);
        self.peers[to as usize].initiating = Some(Initiating { hs, hid, retry_at });
        Handshake { kind: INIT, from: self.me, to, inc: self.inc, hid, noise }.encode()
    }

    /// Handles a handshake frame (already checked to come from `h.from`'s
    /// address).  `None` if it is refused: not for this node, forged, stale
    /// or unexpected.
    pub fn on_handshake(&mut self, now: u64, h: &Handshake) -> Option<Handshook> {
        if h.to != self.me {
            return None;
        }
        match h.kind {
            INIT => self.on_init(now, h),
            REPLY => self.on_reply(now, h),
            _ => None,
        }
    }

    fn on_init(&mut self, now: u64, h: &Handshake) -> Option<Handshook> {
        let peer = self.peer(h.from)?;
        if peer.newest_init.is_some_and(|n| (h.inc, h.hid) <= n) || peer.inc.is_some_and(|i| h.inc < i) {
            return None; // a replay, or from an earlier incarnation
        }
        let restarted = peer.inc.is_some_and(|i| i != h.inc);
        let pro = prologue(&self.cluster, h.from, self.me, h.inc, h.hid);
        let mut hs = self.handshake(&pro, false);
        let mut payload = [0u8; NOISE_LEN];
        // Reading `psk, e` needs no Diffie-Hellman: a forgery fails here cheaply.
        let n = hs.read_message(&h.noise, &mut payload).ok()?;
        if payload[..n] != h.inc.to_le_bytes() {
            return None;
        }
        let mut out = Handshook::default();
        let p = &mut self.peers[h.from as usize];
        p.newest_init = Some((h.inc, h.hid));
        p.inc = Some(h.inc);
        if restarted {
            // It has lost our sessions, and its old ones are of no more use.
            p.send = None;
            p.initiating = None;
            p.recv.clear();
        }
        let mut noise = [0u8; NOISE_LEN];
        let n = hs.write_message(&self.inc.to_le_bytes(), &mut noise).ok()?;
        debug_assert_eq!(n, NOISE_LEN);
        let (id, from_them, _to_them) = split(&mut hs);
        p.pending = Some(Receiving { id, cipher: from_them, created: now, inc: h.inc });
        out.send.push(Handshake { kind: REPLY, from: self.me, to: h.from, inc: h.inc, hid: h.hid, noise }.encode());
        if restarted {
            out.send.push(self.initiate(now, h.from));
        }
        Some(out)
    }

    fn on_reply(&mut self, now: u64, h: &Handshake) -> Option<Handshook> {
        if h.inc != self.inc {
            return None;
        }
        let p = self.peer_mut(h.from)?;
        let mut init = p.initiating.take_if(|i| i.hid == h.hid)?;
        let mut payload = [0u8; NOISE_LEN];
        let Ok(4) = init.hs.read_message(&h.noise, &mut payload) else {
            p.initiating = Some(init); // a forgery: keep waiting for the real reply
            return None;
        };
        let their_inc = u32::from_le_bytes(payload[..4].try_into().expect("4 bytes"));
        if p.inc.is_some_and(|i| i != their_inc) {
            p.recv.clear();
            p.pending = None;
        }
        p.inc = Some(their_inc);
        let (id, to_them, _from_them) = split(&mut init.hs);
        p.send = Some(Sending { id, cipher: to_them, created: now, frames: 0 });
        Some(Handshook { send: Vec::new(), ready: true })
    }

    /// A data frame carrying `plain` (already packed, with its `flags`) to
    /// `to` as frame `ctr` on `stream`, with `stamp`; `None` without a ready session.
    #[allow(clippy::too_many_arguments)]
    pub fn seal(&mut self, now: u64, to: NodeId, stream: Stream, ctr: u64, flags: u8, stamp: Stamp, plain: &[u8]) -> Option<Vec<u8>> {
        if !self.ready(now, to) {
            return None;
        }
        let s = self.peers[to as usize].send.as_mut().expect("ready");
        let h = DataHeader { flags, stream, session: s.id, ctr, stamp };
        let header = h.encode();
        let mut out = Vec::with_capacity(DATA_HEADER + plain.len() + TAG_LEN);
        out.extend_from_slice(&header);
        out.extend_from_slice(plain);
        let tag = s.cipher.encrypt_in_place_detached(GenericArray::from_slice(&h.nonce()), &header, &mut out[DATA_HEADER..]).ok()?;
        out.extend_from_slice(&tag);
        s.frames += 1;
        Some(out)
    }

    /// Opens a data frame.  `admit` is asked, once the session (and so the
    /// sender and its incarnation) is known and before anything is
    /// decrypted, whether to go on: the caller checks the source address and
    /// the replay window.
    pub fn open(&mut self, now: u64, bytes: &[u8], admit: impl FnOnce(NodeId, u32, &DataHeader) -> bool) -> Option<Opened> {
        let (h, rest) = DataHeader::parse(bytes)?;
        let live = |s: &Receiving| s.id == h.session && now - s.created < REJECT_AFTER_MS;
        let (from, pending) = self.peers.iter().enumerate().find_map(|(i, p)| {
            if p.recv.iter().any(live) {
                Some((i, false))
            } else {
                p.pending.as_ref().filter(|s| live(s)).map(|_| (i, true))
            }
        })?;
        let p = &mut self.peers[from];
        let s = if pending { p.pending.as_ref() } else { p.recv.iter().find(|s| live(s)) }.expect("found above");
        if !admit(from as NodeId, s.inc, &h) {
            return None;
        }
        let (body, tag) = rest.split_at(rest.len() - TAG_LEN);
        let mut plain = body.to_vec();
        s.cipher
            .decrypt_in_place_detached(GenericArray::from_slice(&h.nonce()), &bytes[..DATA_HEADER], &mut plain, GenericArray::from_slice(tag))
            .ok()?;
        let inc = s.inc;
        if pending {
            p.recv.insert(0, p.pending.take().expect("pending"));
            p.recv.truncate(2);
        }
        Some(Opened { from: from as NodeId, inc, header: h, plain })
    }

    /// Erases expired sessions, retries unanswered handshakes and rekeys
    /// old sessions.  `wanting(p)` says whether messages for `p` are waiting
    /// for a session: a handshake is retried only while it is needed.
    /// Returns the `init` frames to send.
    pub fn tick(&mut self, now: u64, wanting: impl Fn(NodeId) -> bool) -> Vec<(NodeId, Vec<u8>)> {
        let mut out = Vec::new();
        for i in 0..self.peers.len() {
            let to = i as NodeId;
            if to == self.me {
                continue;
            }
            let p = &mut self.peers[i];
            if p.send.as_ref().is_some_and(|s| now - s.created >= REJECT_AFTER_MS) {
                p.send = None;
            }
            p.recv.retain(|s| now - s.created < REJECT_AFTER_MS);
            if p.pending.as_ref().is_some_and(|s| now - s.created >= REJECT_AFTER_MS) {
                p.pending = None;
            }
            let stale = p.send.as_ref().is_some_and(|s| now - s.created >= REKEY_AFTER_MS || s.frames >= REKEY_AFTER_FRAMES);
            let needed = stale || (p.send.is_none() && wanting(to));
            match &p.initiating {
                Some(init) if init.retry_at <= now => {
                    if needed || p.send.is_some() {
                        out.push((to, self.initiate(now, to)));
                    } else {
                        p.initiating = None;
                    }
                }
                Some(_) => {}
                None if needed => out.push((to, self.initiate(now, to))),
                None => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::frame::COMPRESSED;

    fn node(me: NodeId, inc: u32) -> Sessions {
        Sessions::new(me, 3, inc, "demo", b"s3cret", Box::new(Rng::from_key(&[me as u64, inc as u64])))
    }

    /// Delivers a handshake frame, as the link would.
    fn hs(to: &mut Sessions, now: u64, bytes: &[u8]) -> Option<Handshook> {
        to.on_handshake(now, &Handshake::parse(bytes).expect("a handshake"))
    }

    /// A completes a handshake with B at `now`.
    fn connect(a: &mut Sessions, b: &mut Sessions, now: u64) {
        let init = a.start(now, b.me).expect("starts");
        let reply = hs(b, now, &init).expect("accepted").send.remove(0);
        assert_eq!(hs(a, now, &reply), Some(Handshook { send: vec![], ready: true }));
    }

    fn open(s: &mut Sessions, now: u64, bytes: &[u8]) -> Option<Opened> {
        s.open(now, bytes, |_, _, _| true)
    }

    #[test]
    fn a_handshake_gives_a_session_in_each_direction_it_was_started() {
        let (mut a, mut b) = (node(0, 4), node(1, 7));
        assert!(!a.ready(0, 1));
        assert_eq!(a.seal(0, 1, Stream::Datagram, 0, 0, Stamp::default(), b"x"), None, "no session yet");
        let init = a.start(0, 1).unwrap();
        assert_eq!(init.len(), 72);
        assert_eq!(a.start(0, 1), None, "one handshake at a time");
        let reply = hs(&mut b, 1, &init).unwrap().send;
        assert_eq!(reply.len(), 1);
        assert_eq!(reply[0].len(), 72);
        assert!(!b.ready(1, 0), "B's sending sessions are B's own to start");
        assert!(hs(&mut a, 2, &reply[0]).unwrap().ready);
        assert!(a.ready(2, 1));
        let frame = a.seal(2, 1, Stream::Datagram, 17, COMPRESSED, Stamp::default(), b"hello").unwrap();
        assert_eq!(frame.len(), DATA_HEADER + 5 + TAG_LEN);
        let opened = open(&mut b, 3, &frame).unwrap();
        assert_eq!((opened.from, opened.inc, opened.header.ctr, opened.header.flags, &opened.plain[..]), (0, 4, 17, COMPRESSED, &b"hello"[..]));
        assert_eq!((a.peers[1].inc, b.peers[0].inc), (Some(7), Some(4)), "each learned the other's incarnation");
    }

    #[test]
    fn tampering_and_strangers_are_refused() {
        let (mut a, mut b) = (node(0, 1), node(1, 1));
        connect(&mut a, &mut b, 0);
        let frame = a.seal(0, 1, Stream::Tcp, 3, 0, Stamp::default(), b"payload").unwrap();
        for i in 0..frame.len() {
            let mut bad = frame.clone();
            bad[i] ^= 1;
            assert_eq!(open(&mut b, 0, &bad), None, "byte {i}");
        }
        assert!(open(&mut b, 0, &frame).is_some());
        let mut c = node(2, 1);
        assert_eq!(open(&mut c, 0, &frame), None, "a node without the session");
        // Another secret, cluster or receiver: the handshake fails.
        let init = node(0, 2).start(0, 1).unwrap();
        let mut other_secret = Sessions::new(1, 3, 1, "demo", b"other", Box::new(Rng::from_key(&[9])));
        assert_eq!(hs(&mut other_secret, 0, &init), None);
        let mut other_cluster = Sessions::new(1, 3, 1, "prod", b"s3cret", Box::new(Rng::from_key(&[9])));
        assert_eq!(hs(&mut other_cluster, 0, &init), None);
        assert_eq!(hs(&mut c, 0, &init), None, "for node 1, not node 2");
        let mut fake_from = Handshake::parse(&init).unwrap();
        fake_from.from = 2;
        assert_eq!(b.on_handshake(0, &fake_from), None, "the prologue binds the sender");
        assert!(hs(&mut b, 0, &init).is_some());
    }

    #[test]
    fn a_replayed_init_is_refused_and_changes_nothing() {
        let (mut a, mut b) = (node(0, 1), node(1, 1));
        let init = a.start(0, 1).unwrap();
        let reply = hs(&mut b, 0, &init).unwrap().send.remove(0);
        hs(&mut a, 0, &reply).unwrap();
        let frame = a.seal(0, 1, Stream::Datagram, 0, 0, Stamp::default(), b"one").unwrap();
        assert!(open(&mut b, 0, &frame).is_some());
        assert_eq!(hs(&mut b, 1, &init), None, "the same init again");
        let frame = a.seal(1, 1, Stream::Datagram, 1, 0, Stamp::default(), b"two").unwrap();
        assert!(open(&mut b, 1, &frame).is_some(), "the session is untouched");
        // An older init (a lower id), arriving late, is refused too.
        a.peers[1].send = None;
        let first = a.start(2, 1).unwrap();
        a.peers[1].initiating = None;
        let second = a.start(2, 1).unwrap();
        assert!(hs(&mut b, 2, &second).is_some());
        assert_eq!(hs(&mut b, 2, &first), None);
        assert_eq!(hs(&mut a, 2, &reply), None, "an old reply is not for the handshake under way");
    }

    #[test]
    fn lost_handshakes_are_retried_while_needed() {
        let (mut a, mut b) = (node(0, 1), node(1, 1));
        let lost = a.start(0, 1).unwrap();
        assert!(a.tick(500, |p| p == 1).is_empty(), "not yet");
        let retries = a.tick(1_300, |p| p == 1);
        assert_eq!(retries.len(), 1);
        assert_eq!(retries[0].0, 1);
        assert_ne!(retries[0].1, lost, "a new handshake, with the next id");
        // The lost one turns up after all: B answers it, but A has moved on.
        let late = hs(&mut b, 1_301, &lost).unwrap().send.remove(0);
        assert_eq!(hs(&mut a, 1_301, &late), None);
        let reply = hs(&mut b, 1_302, &retries[0].1).unwrap().send.remove(0);
        assert!(hs(&mut a, 1_303, &reply).unwrap().ready);
        let frame = a.seal(1_303, 1, Stream::Datagram, 0, 0, Stamp::default(), b"x").unwrap();
        assert!(open(&mut b, 1_303, &frame).is_some(), "B's pending session is the newest init's");
        // Nothing waiting and no session: an unanswered handshake is dropped.
        let mut a = node(0, 2);
        a.start(0, 2).unwrap();
        assert!(a.tick(2_000, |_| false).is_empty());
        assert!(a.peers[2].initiating.is_none());
        assert_eq!(a.tick(2_001, |p| p == 2).len(), 1, "until something is waiting");
    }

    #[test]
    fn sessions_are_rekeyed_before_they_expire_and_then_erased() {
        let (mut a, mut b) = (node(0, 1), node(1, 1));
        connect(&mut a, &mut b, 0);
        let first = a.seal(10, 1, Stream::Datagram, 0, 0, Stamp::default(), b"first").unwrap();
        assert!(open(&mut b, 10, &first).is_some(), "confirms B's pending session");
        let old = a.seal(10, 1, Stream::Datagram, 1, 0, Stamp::default(), b"old").unwrap();
        assert!(a.tick(REKEY_AFTER_MS - 1, |_| false).is_empty());
        let rekey = a.tick(REKEY_AFTER_MS, |_| false);
        assert_eq!(rekey.len(), 1, "a proactive rekey");
        assert!(a.ready(REKEY_AFTER_MS, 1), "the old session carries on meanwhile");
        let reply = hs(&mut b, REKEY_AFTER_MS, &rekey[0].1).unwrap().send.remove(0);
        hs(&mut a, REKEY_AFTER_MS, &reply).unwrap();
        let new = a.seal(REKEY_AFTER_MS, 1, Stream::Datagram, 2, 0, Stamp::default(), b"new").unwrap();
        assert_ne!(new[4..16], old[4..16], "a new session id");
        assert!(open(&mut b, REKEY_AFTER_MS, &new).is_some());
        assert!(open(&mut b, REKEY_AFTER_MS, &old).is_some(), "the previous session is still accepted");
        // Past REJECT_AFTER, the old session's keys are gone.
        b.tick(REJECT_AFTER_MS, |_| false);
        assert_eq!(open(&mut b, REJECT_AFTER_MS, &old), None);
        assert_eq!(b.peers[0].recv.len(), 1);
        // A session left alone expires on the sending side too.
        let (mut a, mut b) = (node(0, 2), node(1, 2));
        connect(&mut a, &mut b, 0);
        assert!(a.ready(REJECT_AFTER_MS - 1, 1));
        assert!(!a.ready(REJECT_AFTER_MS, 1), "not used after REJECT_AFTER");
        a.tick(REJECT_AFTER_MS, |_| false);
        assert!(a.peers[1].send.is_none(), "erased");
        // Many frames also start a rekey.
        let (mut a, mut b) = (node(0, 3), node(1, 3));
        connect(&mut a, &mut b, 0);
        a.peers[1].send.as_mut().unwrap().frames = REKEY_AFTER_FRAMES;
        assert_eq!(a.tick(1, |_| false).len(), 1);
    }

    #[test]
    fn a_peer_that_restarts_gets_a_new_session_at_once() {
        let (mut a, mut b) = (node(0, 1), node(1, 1));
        connect(&mut a, &mut b, 0);
        connect(&mut b, &mut a, 0);
        let to_b = a.seal(0, 1, Stream::Datagram, 0, 0, Stamp::default(), b"x").unwrap();
        assert!(open(&mut b, 0, &to_b).is_some());
        // B restarts: it has lost A's session.
        let mut b = node(1, 2);
        assert_eq!(open(&mut b, 1, &to_b), None);
        // B's first handshake to A carries its new incarnation: A drops its
        // session to B and starts a new one in the same breath.
        let init = b.start(1, 0).unwrap();
        let out = hs(&mut a, 1, &init).unwrap();
        assert_eq!(out.send.len(), 2, "the reply, and a new init of A's");
        assert!(!a.ready(1, 1));
        assert!(hs(&mut b, 1, &out.send[0]).unwrap().ready);
        let reply = hs(&mut b, 1, &out.send[1]).unwrap().send.remove(0);
        assert!(hs(&mut a, 2, &reply).unwrap().ready);
        let frame = a.seal(2, 1, Stream::Datagram, 1, 0, Stamp::default(), b"y").unwrap();
        assert_eq!(open(&mut b, 2, &frame).map(|o| o.plain), Some(b"y".to_vec()));
        // An init from B's earlier incarnation is now refused.
        let stale = node(1, 1).start(3, 0).unwrap();
        assert_eq!(hs(&mut a, 3, &stale), None);
    }

    #[test]
    fn admit_is_asked_before_decrypting() {
        let (mut a, mut b) = (node(0, 9), node(1, 1));
        connect(&mut a, &mut b, 0);
        let frame = a.seal(0, 1, Stream::Tcp, 5, 0, Stamp::default(), b"x").unwrap();
        let mut asked = None;
        assert_eq!(b.open(0, &frame, |from, inc, h| { asked = Some((from, inc, h.stream, h.ctr)); false }), None);
        assert_eq!(asked, Some((0, 9, Stream::Tcp, 5)));
        assert!(open(&mut b, 0, &frame).is_some(), "refusing changed nothing");
    }

    #[test]
    fn no_key_and_nonce_pair_repeats() {
        // Counters never repeat on a stream within an incarnation, and the
        // nonce is the stream and counter; every session has a new key.  So
        // equal plaintexts under the same counter differ across sessions.
        let (mut a, mut b) = (node(0, 1), node(1, 1));
        let mut seen = std::collections::BTreeSet::new();
        for round in 0..4u64 {
            connect(&mut a, &mut b, round * REKEY_AFTER_MS);
            for ctr in 0..3 {
                for stream in [Stream::Datagram, Stream::Tcp] {
                    let f = a.seal(round * REKEY_AFTER_MS, 1, stream, ctr, 0, Stamp::default(), b"same").unwrap();
                    assert!(seen.insert(f[DATA_HEADER..].to_vec()), "round {round} ctr {ctr}");
                }
            }
            a.peers[1].send = None;
        }
    }

    /// A test vector for checking against other implementations: run with
    /// `cargo test --lib interop_vector -- --ignored --nocapture`, and give
    /// its output to `interop/check.py`.  Checked on 2026-11-24 against that
    /// script's own implementation of the Noise specification (revision 34),
    /// on Python's `cryptography` 43.0.0 (X25519, AES-GCM) and the `zstd`
    /// command 1.5: the `init` and `reply` matched byte for byte, both sides
    /// derived the same session id, and the data frame decrypted (with its
    /// header as additional data) and decompressed to the message's postcard.
    #[test]
    #[ignore]
    fn interop_vector() {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let seed = |me: u64, inc: u64| {
            let mut s = [0u8; 32];
            Rng::from_key(&[me, inc]).fill(&mut s);
            s
        };
        let (mut a, mut b) = (node(0, 4), node(1, 7));
        let init = a.start(0, 1).unwrap();
        let reply = hs(&mut b, 0, &init).unwrap().send.remove(0);
        hs(&mut a, 0, &reply).unwrap();
        let cmd = |seq| crate::core::types::Command { id: crate::core::types::CmdId { node: 0, inc: 4, seq }, key: None, text: format!("{{\"PaidIn\":{{\"pence\":{seq}}}}}"), items: Vec::new() };
        let msg = crate::core::msg::Msg::Forward { cmds: (0..16).map(cmd).collect() };
        let extras = crate::core::frame::Extras { promises: vec![(1_764_000_000_000, 41), (1_764_000_000_500, 44)], digests: vec![(32, 0x0a0b), (48, 0x1f2e_3d4c_5b6a_7988)] };
        let (flags, plain) = crate::core::frame::pack(&extras, &msg);
        let data = a.seal(0, 1, Stream::Tcp, 9, flags, Stamp { ts: 123_456_789, echo: 987_654, held: 3_210, clock: 1_764_000_000_000 }, &plain).unwrap();
        println!(
            "{{\"secret\":\"s3cret\",\"cluster\":\"demo\",\"reply_inc\":7,\"stamp\":[123456789,987654,3210,1764000000000],\"promises\":[[1764000000000,41],[1764000000500,44]],\"digests\":[[32,\"0000000000000a0b\"],[48,\"1f2e3d4c5b6a7988\"]],\"init_e\":\"{}\",\"reply_e\":\"{}\",\"init\":\"{}\",\"reply\":\"{}\",\"data\":\"{}\",\"postcard\":\"{}\"}}",
            hex(&seed(0, 4)),
            hex(&seed(1, 7)),
            hex(&init),
            hex(&reply),
            hex(&data),
            hex(&crate::core::codec::encode_binary(&msg))
        );
    }

    #[test]
    fn deterministic_given_the_entropy() {
        let run = || {
            let (mut a, mut b) = (node(0, 1), node(1, 1));
            let init = a.start(0, 1).unwrap();
            let reply = hs(&mut b, 0, &init).unwrap().send.remove(0);
            hs(&mut a, 0, &reply).unwrap();
            (init, reply, a.seal(0, 1, Stream::Datagram, 0, 0, Stamp::default(), b"x").unwrap())
        };
        assert_eq!(run(), run());
    }
}
