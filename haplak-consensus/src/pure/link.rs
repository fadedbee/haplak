//! A node's peer frames, in both directions: what every message is sealed
//! with on the way out, and what every frame is checked against on the way
//! in, before the core sees it.
//!
//! * **Out.**  A message becomes a signed frame, or, when the
//!   node encrypts, an encrypted one once a session with the peer exists
//!   ([`super::session`]).  Until then it waits, up to [`HOLD_MAX`] messages
//!   for at most [`HOLD_MS`], and is then dropped, as a lost datagram is.
//!   Frames are numbered per peer and stream, from 0 in each incarnation.
//! * **In.**  A frame must be for this node in this cluster, signed with the
//!   secret or encrypted under a live session, from the address configured
//!   for the node it comes from, and not a repeat ([`super::replay`]).  Handshakes are answered.
//!
//! A node accepts signed and encrypted frames alike; `encrypt` decides only
//! what it sends.
//!
//! Every frame carries round-trip timestamps, from which the link measures
//! the round trip to each peer ([`super::rtt`]).  Its clock (`now_us`) is
//! in microseconds.

use super::frame::{self, stream_for, DataHeader, Framer, Handshake, Header, Stream, DATA_HEADER, TAG_LEN};
use super::msg::Msg;
use super::replay::Replay;
use super::clock::Clocks;
use super::digest::Digest;
use super::floor::Promise;
use super::frame::Extras;
use super::rtt::{Rtt, Stamp};
use super::session::{Entropy, Sessions};
use super::types::NodeId;
use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};

/// Messages held per peer while waiting for a session.
pub const HOLD_MAX: usize = 256;
/// How long a message waits for a session before it is dropped.
pub const HOLD_MS: u64 = 5_000;
/// A system clock this far (µs) from where this node's clock has got to has
/// been set ([`Link::set_wall`]); less is the time between two readings.
pub const STEP_US: u64 = 100_000;

/// A frame to send.  Handshakes always go by UDP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Out {
    pub to: NodeId,
    pub stream: Stream,
    pub bytes: Vec<u8>,
}

/// What an inbound frame was.
#[derive(Debug, PartialEq, Eq)]
pub enum Inbound {
    /// A message for the core.
    Message(NodeId, Msg),
    /// A handshake, with what it calls for (a reply, and perhaps messages
    /// that were waiting for the session it completed).
    Handshake(Vec<Out>),
    /// Dropped: not a valid frame for this node, or a repeat.
    Refused,
}

/// How to build a [`Link`].
pub struct LinkParams<'a> {
    pub me: NodeId,
    /// This node's incarnation.
    pub inc: u32,
    pub cluster: &'a str,
    pub secret: &'a [u8],
    /// Send encrypted frames.
    pub encrypt: bool,
    /// Each node's configured address, by node id.
    pub addrs: Vec<SocketAddr>,
    /// Frames shorter than this go by UDP.
    pub udp_limit: usize,
    /// Randomness for handshakes.
    pub entropy: Box<dyn Entropy>,
    /// Added to `now_us` for the round-trip timestamps, so that their clock
    /// carries on across restarts ([`super::rtt`]): the wall-clock time, in
    /// µs, when `now_us` was 0 (or 0, when `now_us` already does).
    pub epoch_us: u64,
}

/// Whether an address configured as `configured` matches `src`.  An IPv4
/// address is the same one written as an IPv4-mapped IPv6 address, which is
/// how a socket listening for both sees it.
fn ip_ok(configured: IpAddr, src: IpAddr) -> bool {
    configured.is_unspecified() || configured.to_canonical() == src.to_canonical()
}

/// One node's peer frames: see the module documentation.
pub struct Link {
    me: NodeId,
    inc: u32,
    addrs: Vec<SocketAddr>,
    framer: Framer,
    replay: Replay,
    /// The next counter for each peer, per stream (datagram, TCP).
    counters: Vec<[u64; 3]>,
    udp_limit: usize,
    /// Handshakes are answered whether or not this node encrypts.
    sessions: Sessions,
    encrypt: bool,
    /// Messages waiting for a session, with when they were sent.
    held: Vec<VecDeque<(u64, Msg)>>,
    /// The incarnation in which each peer said goodbye ([`frame::GOODBYE`]),
    /// until it is heard from in a later one.
    gone: Vec<Option<u32>>,
    /// Peers already warned about (they send signed frames, or speak another version).
    warned: Vec<bool>,
    /// A connection has been refused, and said so ([`Link::may_connect`]).
    refused_stranger: bool,
    notes: Vec<String>,
    /// For the round-trip timestamps, which must never jump: see
    /// [`LinkParams::epoch_us`].
    epoch_us: u64,
    /// How far, in µs, the system clock has been set since the node started:
    /// this node's clock is `epoch_us` plus this plus `now_us`.
    stepped_us: i64,
    /// Round trips to each peer.
    rtt: Vec<Rtt>,
    /// How far each peer's clock is from this node's.
    clocks: Clocks,
    /// What every frame carries besides its message.
    extras: Extras,
    /// What accepted frames carried, by sender, for the runtime.
    heard: Vec<(NodeId, Extras)>,
}

impl Link {
    pub fn new(p: LinkParams) -> Link {
        let n = p.addrs.len();
        Link {
            me: p.me,
            inc: p.inc,
            framer: Framer::new(p.secret, p.cluster, p.me),
            replay: Replay::new(n),
            counters: vec![[0; 3]; n],
            udp_limit: p.udp_limit,
            sessions: Sessions::new(p.me, n, p.inc, p.cluster, p.secret, p.entropy),
            encrypt: p.encrypt,
            held: vec![VecDeque::new(); n],
            gone: vec![None; n],
            warned: vec![false; n],
            refused_stranger: false,
            notes: Vec::new(),
            epoch_us: p.epoch_us,
            stepped_us: 0,
            rtt: vec![Rtt::default(); n],
            clocks: Clocks::new(p.me, n),
            extras: Extras::default(),
            heard: Vec::new(),
            addrs: p.addrs,
        }
    }

    /// The frames that carry `msg` to `to`: one frame, or, while an
    /// encrypting node waits for a session, perhaps a handshake.
    pub fn send(&mut self, now_us: u64, to: NodeId, msg: &Msg) -> Vec<Out> {
        if to == self.me || to as usize >= self.addrs.len() {
            return Vec::new();
        }
        let now = now_us / 1000;
        if !self.encrypt {
            let stamp = self.stamp(now_us, to);
            let (stream, bytes) = self.framer.seal_for(to, self.inc, self.counters[to as usize], stamp, msg, self.udp_limit);
            self.counters[to as usize][stream as usize] += 1;
            return vec![Out { to, stream, bytes }];
        }
        if self.sessions.ready(now, to) {
            return self.seal(now_us, to, msg).into_iter().collect();
        }
        let held = &mut self.held[to as usize];
        if held.len() < HOLD_MAX {
            held.push_back((now, msg.clone()));
        }
        self.sessions.start(now, to).map(|bytes| Out { to, stream: Stream::Datagram, bytes }).into_iter().collect()
    }

    /// The frame that carries `msg` to `to` on the bulk stream (files), or
    /// none while an encrypting node has no session with `to` yet: bulk
    /// traffic is never held for a handshake, as its sender sends again.
    pub fn send_bulk(&mut self, now_us: u64, to: NodeId, msg: &Msg) -> Option<Out> {
        if to == self.me || to as usize >= self.addrs.len() {
            return None;
        }
        let bytes = self.seal_on(now_us, to, Stream::Bulk, msg)?;
        Some(Out { to, stream: Stream::Bulk, bytes })
    }

    /// The frames that tell every peer that this node is stopping: a
    /// heartbeat, with the length of this node's log, marked as its last
    /// frame ([`frame::GOODBYE`]).  Nothing else may be sent after them but
    /// more of the same, as they may be lost.  A peer that an encrypting
    /// node has no session with is not told: it has heard nothing lately.
    pub fn goodbyes(&mut self, now_us: u64, len: u64) -> Vec<Out> {
        let msg = Msg::Status { len, hello: false };
        let mut out = Vec::new();
        let me = self.me;
        for to in (0..self.addrs.len() as NodeId).filter(|&to| to != me) {
            let stamp = self.stamp(now_us, to);
            let ctr = self.counters[to as usize][Stream::Datagram as usize];
            let bytes = if self.encrypt {
                let (flags, plain) = frame::pack(&self.extras, &msg);
                self.sessions.seal(now_us / 1000, to, Stream::Datagram, ctr, flags | frame::GOODBYE, stamp, &plain)
            } else {
                Some(self.framer.seal_last(to, self.inc, ctr, stamp, &msg))
            };
            if let Some(bytes) = bytes {
                self.counters[to as usize][Stream::Datagram as usize] += 1;
                out.push(Out { to, stream: Stream::Datagram, bytes });
            }
        }
        out
    }

    /// Whether a peer has said that it was stopping, and has not been heard
    /// from since it started again.
    pub fn has_gone(&self, peer: NodeId) -> bool {
        self.gone.get(peer as usize).is_some_and(Option::is_some)
    }

    /// Notes whether an accepted frame was its sender's last, or shows that
    /// it has started again.  One from before its goodbye, which has only
    /// now arrived, shows nothing.
    fn note_goodbye(&mut self, h: &Header) {
        let gone = &mut self.gone[h.from as usize];
        if h.last {
            if gone.replace(h.inc) != Some(h.inc) {
                self.notes.push(format!("n{} has stopped", h.from));
            }
        } else if gone.is_some_and(|inc| h.inc > inc) {
            *gone = None;
        }
    }

    /// A small frame to send first if `next`, a frame for a TCP connection,
    /// is the first on a new one and is large ([`frame::FIRST_FRAME_MAX`]):
    /// a heartbeat, with the length of this node's log.  A connection that
    /// is already open doesn't need it.
    pub fn opener(&mut self, now_us: u64, next: &Out, len: u64) -> Option<Vec<u8>> {
        if next.stream == Stream::Datagram || next.bytes.len() <= frame::FIRST_FRAME_MAX {
            return None;
        }
        self.seal_on(now_us, next.to, next.stream, &Msg::Status { len, hello: false })
    }

    /// The frame carrying `msg` to `to` on `stream`, whatever its size; none
    /// while an encrypting node has no session with `to`.
    fn seal_on(&mut self, now_us: u64, to: NodeId, stream: Stream, msg: &Msg) -> Option<Vec<u8>> {
        let stamp = self.stamp(now_us, to);
        let ctr = self.counters[to as usize][stream as usize];
        let bytes = if self.encrypt {
            let (flags, plain) = frame::pack(&self.extras, msg);
            self.sessions.seal(now_us / 1000, to, stream, ctr, flags, stamp, &plain)?
        } else {
            self.framer.seal(to, self.inc, stream, ctr, stamp, msg)
        };
        self.counters[to as usize][stream as usize] += 1;
        Some(bytes)
    }

    /// The timestamps for a frame to `to`: the round trip's, and this node's clock.
    fn stamp(&mut self, now_us: u64, to: NodeId) -> Stamp {
        let clock = self.wall_ms(now_us);
        Stamp { clock, ..self.rtt[to as usize].stamp(self.epoch_us + now_us) }
    }

    /// An encrypted frame carrying `msg` to `to`, which has a ready session.
    fn seal(&mut self, now_us: u64, to: NodeId, msg: &Msg) -> Option<Out> {
        let (flags, plain) = frame::pack(&self.extras, msg);
        let stream = stream_for(DATA_HEADER + plain.len() + TAG_LEN, self.udp_limit);
        let stamp = self.stamp(now_us, to);
        let ctrs = &mut self.counters[to as usize];
        let bytes = self.sessions.seal(now_us / 1000, to, stream, ctrs[stream as usize], flags, stamp, &plain)?;
        ctrs[stream as usize] += 1;
        Some(Out { to, stream, bytes })
    }

    /// Sends what was waiting for a session with `to`.
    fn flush(&mut self, now_us: u64, to: NodeId) -> Vec<Out> {
        let held = std::mem::take(&mut self.held[to as usize]);
        let now = now_us / 1000;
        held.into_iter().filter(|(at, _)| now - at < HOLD_MS).filter_map(|(_, msg)| self.seal(now_us, to, &msg)).collect()
    }

    /// Keeps what an accepted frame carried besides its message.
    fn heard_from(&mut self, from: NodeId, extras: Extras) {
        if extras != Extras::default() {
            self.heard.push((from, extras));
        }
    }

    /// Notes the timestamps of a frame accepted from `from`.
    fn stamped(&mut self, now_us: u64, from: NodeId, stream: Stream, stamp: Stamp) {
        if stream == Stream::Datagram {
            self.rtt[from as usize].on_stamp(self.epoch_us + now_us, stamp);
        }
        // From every frame, so a pair exchanging only large frames still
        // knows each other's clocks; half the round trip measured over UDP is
        // how long a frame takes (a TCP frame may have queued, by far less
        // than the clock guard's minute).
        let delay_ms = self.rtt[from as usize].smoothed_us().map_or(0, |us| us as u64 / 2000);
        self.clocks.heard(from, stamp.clock, self.wall_ms(now_us), delay_ms);
    }

    /// The floor promises every frame sent from now on carries: call it only
    /// once they are durable (see [`super::floor`]).
    pub fn set_promises(&mut self, promises: &[Promise]) {
        if self.extras.promises != promises {
            self.extras.promises = promises.to_vec();
            self.framer.set_extras(&self.extras);
        }
    }

    /// The state digests every frame sent from now on carries (see [`super::digest`]).
    pub fn set_digests(&mut self, digests: Vec<Digest>) {
        if self.extras.digests != digests {
            self.extras.digests = digests;
            self.framer.set_extras(&self.extras);
        }
    }

    /// What frames accepted since the last call carried, by sender: their
    /// promises for the core ([`super::node::NodeCore::heard_promises`]), and
    /// their digests.
    pub fn take_heard(&mut self) -> Vec<(NodeId, Extras)> {
        std::mem::take(&mut self.heard)
    }

    /// The system clock reads `wall_us` (since the Unix epoch) at `now_us`.
    /// If it has been set since the last call, by a time service or by hand,
    /// this node's clock follows it.  The round-trip timestamps don't: they
    /// count time passing, whatever the clock says.
    pub fn set_wall(&mut self, now_us: u64, wall_us: u64) {
        let by = wall_us as i64 - self.wall_us(now_us) as i64;
        if by.unsigned_abs() < STEP_US {
            return;
        }
        self.stepped_us += by;
        self.clocks.stepped(by / 1000);
        let way = if by > 0 { "forward" } else { "back" };
        self.notes.push(format!("the system clock was set {way} by {:.1} s", by.unsigned_abs() as f64 / 1e6));
    }

    /// This node's clock when its loop clock (`now_us`) read 0, in ms.
    pub fn epoch_ms(&self) -> u64 {
        self.wall_ms(0)
    }

    /// This node's clock, in µs since the Unix epoch.
    fn wall_us(&self, now_us: u64) -> u64 {
        (self.epoch_us + now_us).saturating_add_signed(self.stepped_us)
    }

    /// This node's clock, in ms since the Unix epoch.
    pub fn wall_ms(&self, now_us: u64) -> u64 {
        self.wall_us(now_us) / 1000
    }

    /// What to add to this node's clock for cluster time (see
    /// [`super::clock`]); `None` until it has heard a quorum's clocks.
    pub fn clock_offset_ms(&self, now_us: u64) -> Option<i64> {
        self.clocks.offset_ms(self.wall_ms(now_us))
    }

    /// The best guess at cluster time when this node's loop clock (`now_us`) read 0, in ms:
    /// add the loop clock for the time now. It keeps the last correction known (see
    /// [`super::clock::Clocks::last_offset_ms`]).
    pub fn cluster_epoch_ms(&self, now_us: u64) -> u64 {
        super::clock::cluster_ms(self.epoch_ms(), self.clocks.last_offset_ms(self.wall_ms(now_us)))
    }

    /// The smoothed round trip to each peer, by node id, in µs, once measured.
    pub fn rtt_us(&self) -> Vec<Option<u32>> {
        self.rtt.iter().map(Rtt::smoothed_us).collect()
    }

    /// The lowest round trip to each peer in the last minute, by node id, in µs.
    pub fn rtt_min_us(&self, now_us: u64) -> Vec<Option<u32>> {
        self.rtt.iter().map(|r| r.min_us(self.epoch_us + now_us)).collect()
    }

    /// Whether a frame from `src` (and `src_port`, for UDP; `None` for TCP,
    /// whose connections come from ephemeral ports) may be from `from`.  An
    /// unspecified configured address (0.0.0.0) matches any source.
    fn from_ok(addrs: &[SocketAddr], from: NodeId, src: IpAddr, src_port: Option<u16>) -> bool {
        addrs.get(from as usize).is_some_and(|a| ip_ok(a.ip(), src) && src_port.is_none_or(|p| p == a.port()))
    }

    /// Whether to keep a connection to the peer port from `src`: only if it
    /// is a peer's address, as any frame from another is refused.  This
    /// node's own address will do too: a client that has mistaken the port
    /// is told so.  The first refusal is noted, as the "stranger" may be a
    /// peer whose address is wrong in the config.
    pub fn may_connect(&mut self, src: IpAddr) -> bool {
        // An unspecified address of this node's own says nothing of its peers'.
        let own = self.addrs[self.me as usize].ip();
        let ok = (0..).zip(&self.addrs).any(|(id, a)| if id == self.me { !own.is_unspecified() && ip_ok(own, src) } else { ip_ok(a.ip(), src) });
        if !ok && !self.refused_stranger {
            self.refused_stranger = true;
            self.notes.push(format!("refused a connection to the peer port from {}, which is no peer's address (said once)", src.to_canonical()));
        }
        ok
    }

    fn warn_once(&mut self, from: NodeId, note: String) {
        if let Some(w) = self.warned.get_mut(from as usize)
            && !*w
        {
            *w = true;
            self.notes.push(note);
        }
    }

    /// Checks and opens a frame from `src`.
    pub fn accept(&mut self, now_us: u64, src: IpAddr, src_port: Option<u16>, bytes: &[u8]) -> Inbound {
        if frame::is_binary(bytes) {
            return self.accept_binary(now_us, src, src_port, bytes);
        }
        let Some((h, extras, msg)) = self.framer.open(bytes) else { return Inbound::Refused };
        // Last, so that only frames that are valid in every other way use up a counter.
        if !Self::from_ok(&self.addrs, h.from, src, src_port) || !self.replay.accept(&h) {
            return Inbound::Refused;
        }
        if self.encrypt {
            self.warn_once(h.from, format!("n{} sends signed frames, not encrypted ones: it does not have encrypt set", h.from));
        }
        self.note_goodbye(&h);
        self.stamped(now_us, h.from, h.stream, h.stamp);
        self.heard_from(h.from, extras);
        Inbound::Message(h.from, msg)
    }

    fn accept_binary(&mut self, now_us: u64, src: IpAddr, src_port: Option<u16>, bytes: &[u8]) -> Inbound {
        let now = now_us / 1000;
        if bytes[0] == frame::DATA {
            let (me, addrs, replay) = (self.me, &self.addrs, &self.replay);
            let header = |from, inc, h: &DataHeader| Header { from, to: me, inc, stream: h.stream, ctr: h.ctr, stamp: h.stamp, last: h.flags & frame::GOODBYE != 0 };
            let admit = |from, inc, h: &DataHeader| Self::from_ok(addrs, from, src, src_port) && replay.would_accept(&header(from, inc, h));
            let Some(o) = self.sessions.open(now, bytes, admit) else { return Inbound::Refused };
            let Some((extras, msg)) = frame::unpack(o.header.flags, &o.plain) else {
                self.notes.push(format!("n{} sent an encrypted frame that is not a message (another version of haplak-consensus?)", o.from));
                return Inbound::Refused;
            };
            let h = header(o.from, o.inc, &o.header);
            if !self.replay.accept(&h) {
                return Inbound::Refused;
            }
            self.note_goodbye(&h);
            self.stamped(now_us, o.from, o.header.stream, o.header.stamp);
            self.heard_from(o.from, extras);
            return Inbound::Message(o.from, msg);
        }
        let Some(h) = Handshake::parse(bytes) else {
            // Perhaps another format version: say so, once per peer.
            if bytes.len() >= 8 && bytes[1] != frame::VERSION as u8 {
                let from = u16::from_le_bytes([bytes[4], bytes[5]]);
                if Self::from_ok(&self.addrs, from, src, src_port) {
                    self.warn_once(from, format!("n{from} uses frame format version {}, not {}: its frames are dropped", bytes[1], frame::VERSION));
                }
            }
            return Inbound::Refused;
        };
        if !Self::from_ok(&self.addrs, h.from, src, src_port) {
            return Inbound::Refused;
        }
        let Some(done) = self.sessions.on_handshake(now, &h) else { return Inbound::Refused };
        let mut out: Vec<Out> = done.send.into_iter().map(|bytes| Out { to: h.from, stream: Stream::Datagram, bytes }).collect();
        if done.ready {
            out.extend(self.flush(now_us, h.from));
        }
        Inbound::Handshake(out)
    }

    /// Drops messages that have waited too long, and runs the sessions'
    /// timers: the handshakes to send.
    pub fn tick(&mut self, now_us: u64) -> Vec<Out> {
        let now = now_us / 1000;
        for held in &mut self.held {
            held.retain(|(at, _)| now - at < HOLD_MS);
        }
        let held = &self.held;
        self.sessions.tick(now, |p| !held[p as usize].is_empty()).into_iter().map(|(to, bytes)| Out { to, stream: Stream::Datagram, bytes }).collect()
    }

    /// Things worth telling the operator, once each.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pure::rng::Rng;

    fn addrs() -> Vec<SocketAddr> {
        (0..3).map(|i| SocketAddr::from(([10, 0, 0, i as u8 + 1], 7000))).collect()
    }

    fn link(me: NodeId, inc: u32, secret: &[u8], encrypt: bool) -> Link {
        Link::new(LinkParams {
            me,
            inc,
            cluster: "c",
            secret,
            encrypt,
            addrs: addrs(),
            udp_limit: 1232,
            entropy: Box::new(Rng::from_key(&[me as u64, inc as u64])),
            epoch_us: 0,
        })
    }

    fn status(len: u64) -> Msg {
        Msg::Status { len, hello: false }
    }

    /// Delivers `outs` from node `from` to the links in `nodes`, and what
    /// that calls for in turn, until nothing is left: the messages each
    /// node received.
    fn deliver(nodes: &mut [Link], from: NodeId, outs: Vec<Out>) -> Vec<(NodeId, NodeId, Msg)> {
        let mut queue: VecDeque<(NodeId, Out)> = outs.into_iter().map(|o| (from, o)).collect();
        let mut got = Vec::new();
        while let Some((from, o)) = queue.pop_front() {
            let src = addrs()[from as usize];
            let port = (o.stream == Stream::Datagram).then_some(src.port());
            match nodes[o.to as usize].accept(0, src.ip(), port, &o.bytes) {
                Inbound::Message(f, m) => got.push((o.to, f, m)),
                Inbound::Handshake(more) => queue.extend(more.into_iter().map(|m| (o.to, m))),
                Inbound::Refused => {}
            }
        }
        got
    }

    #[test]
    fn drops_replays_spoofed_sources_and_frames_for_others() {
        let addrs = addrs();
        let mut g = link(0, 1, b"k", false);
        let mut sender = link(1, 4, b"k", false);
        let frame = sender.send(0, 0, &status(3)).remove(0).bytes;
        let src = addrs[1];
        assert_eq!(g.accept(0, src.ip(), Some(src.port()), &frame), Inbound::Message(1, status(3)));
        assert_eq!(g.accept(0, src.ip(), Some(src.port()), &frame), Inbound::Refused, "a replay over UDP");
        assert_eq!(g.accept(0, src.ip(), None, &frame), Inbound::Refused, "the same frame replayed over TCP");
        let next = sender.send(0, 0, &status(3)).remove(0).bytes;
        assert_eq!(g.accept(0, addrs[2].ip(), Some(7000), &next), Inbound::Refused, "from another peer's address");
        assert_eq!(g.accept(0, src.ip(), Some(7001), &next), Inbound::Refused, "from another UDP port");
        assert!(matches!(g.accept(0, src.ip(), Some(7000), &next), Inbound::Message(..)), "a refused frame does not use up its counter");
        let for_2 = sender.send(0, 2, &status(3)).remove(0).bytes;
        assert_eq!(g.accept(0, src.ip(), Some(7000), &for_2), Inbound::Refused, "a frame for node 2, replayed to node 0");
    }

    #[test]
    fn encrypted_messages_wait_for_the_handshake_then_flow() {
        let mut nodes = vec![link(0, 1, b"k", true), link(1, 1, b"k", true), link(2, 1, b"k", false)];
        let first = nodes[0].send(0, 1, &status(1));
        assert_eq!(first.len(), 1, "a handshake, not the message");
        assert_eq!(first[0].bytes[0], frame::INIT);
        assert!(nodes[0].send(0, 1, &status(2)).is_empty(), "held, with the handshake under way");
        let got = deliver(&mut nodes, 0, first);
        assert_eq!(got, vec![(1, 0, status(1)), (1, 0, status(2))], "sent in order once the reply came");
        // From now on, one encrypted frame per message, binary and unreadable.
        let out = nodes[0].send(0, 1, &status(3));
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].bytes[0], out[0].bytes.len()), (frame::DATA, DATA_HEADER + 2 + 3 + TAG_LEN), "no promises and no digest (a byte each), then a heartbeat");
        assert_eq!(deliver(&mut nodes, 0, out.clone()), vec![(1, 0, status(3))]);
        assert!(deliver(&mut nodes, 0, out).is_empty(), "a repeat");
        // Node 2 signs only, but answers handshakes; node 1 accepts its signed frames.
        let to_2 = nodes[1].send(0, 2, &status(4));
        assert_eq!(deliver(&mut nodes, 1, to_2), vec![(2, 1, status(4))]);
        let signed = nodes[2].send(0, 1, &status(5));
        assert_eq!(deliver(&mut nodes, 2, signed), vec![(1, 2, status(5))]);
        let notes = nodes[1].take_notes();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("n2 sends signed frames"), "{notes:?}");
        let signed = nodes[2].send(0, 1, &status(6));
        deliver(&mut nodes, 2, signed);
        assert!(nodes[1].take_notes().is_empty(), "once");
    }

    #[test]
    fn large_messages_go_by_tcp_compressed() {
        let mut nodes = vec![link(0, 1, b"k", true), link(1, 1, b"k", true), link(2, 1, b"k", true)];
        let hs = nodes[0].send(0, 1, &status(0));
        deliver(&mut nodes, 0, hs);
        let cmd = |seq| crate::pure::types::Command { id: crate::pure::types::CmdId { node: 0, inc: 1, seq }, key: None, text: format!("command number {seq} {}", "x".repeat(60)), items: Vec::new() };
        let big = Msg::Forward { cmds: (0..64).map(cmd).collect() };
        let out = nodes[0].send(0, 1, &big);
        assert_eq!(out[0].bytes[2], frame::COMPRESSED);
        assert!(out[0].bytes.len() < 1232, "compression keeps it in one datagram: {}", out[0].bytes.len());
        assert_eq!(out[0].stream, Stream::Datagram);
        let noise: Vec<crate::pure::types::Command> = {
            let mut rng = Rng::from_key(&[5]);
            (0..8).map(|seq| crate::pure::types::Command { text: (0..300).map(|_| (b'!' + rng.below(90) as u8) as char).collect(), ..cmd(seq) }).collect()
        };
        let out = nodes[0].send(0, 1, &Msg::Forward { cmds: noise.clone() });
        assert_eq!(out[0].stream, Stream::Tcp);
        assert_eq!(deliver(&mut nodes, 0, out), vec![(1, 0, Msg::Forward { cmds: noise })]);
    }

    /// The sizes the README quotes: a `Record` with one 32-byte command,
    /// with timestamps as large as they usually are (an echo, held 0.5 s).
    #[test]
    fn an_encrypted_record_is_about_a_third_of_a_signed_one() {
        use crate::pure::types::{CmdId, Command, Proposal, LEADER_PRIORITY};
        let cmd = Command { id: CmdId { node: 1, inc: 3, seq: 1000 }, key: None, text: "x".repeat(32), items: Vec::new() };
        let record = Msg::Record { pid: 0, slot: 1000, step: 4, p: Proposal { priority: LEADER_PRIORITY, proposer: 1, cmds: vec![cmd], stamp: 1_764_000_000_000 } };
        let (mut a, mut b) = (link(0, 3, b"k", false), link(1, 3, b"k", false));
        (a.epoch_us, b.epoch_us) = (1_764_000_000_000_000, 1_764_000_000_000_000);
        a.send(0, 1, &status(0));
        let back = b.send(1_000, 0, &status(0)).remove(0).bytes;
        let src = addrs()[1];
        a.accept(2_000, src.ip(), Some(src.port()), &back);
        let frame = a.send(502_000, 1, &record).remove(0).bytes;
        let text = String::from_utf8_lossy(&frame);
        assert!(text.contains(r#""ts":1097459952,"echo":1096958952,"held":500000"#), "{text}");
        let signed = frame.len();
        let mut nodes = vec![link(0, 3, b"k", true), link(1, 3, b"k", true), link(2, 3, b"k", true)];
        let hs = nodes[0].send(0, 1, &status(0));
        deliver(&mut nodes, 0, hs);
        let encrypted = nodes[0].send(0, 1, &record).remove(0).bytes.len();
        assert_eq!((signed, encrypted), (452, 124));
    }

    /// The time service sets a node's clock back while it runs: its clock
    /// and offset follow at once, its peers hear the new clock in its next
    /// frame, and the round trip is measured as if nothing had happened.
    #[test]
    fn a_system_clock_set_while_running_is_followed() {
        const T: u64 = 1_764_000_000_000_000;
        const FAST: u64 = 67_000_000;
        let (mut a, mut b) = (link(0, 1, b"k", false), link(1, 1, b"k", false));
        (a.epoch_us, b.epoch_us) = (T + FAST, T);
        let (from_a, from_b) = (addrs()[0], addrs()[1]);
        // A frame each way, 20 ms apart, until each has measured the other.
        let exchange = |a: &mut Link, b: &mut Link, at: u64| {
            let f = a.send(at, 1, &status(0)).remove(0).bytes;
            b.accept(at + 20_000, from_a.ip(), Some(from_a.port()), &f);
            let f = b.send(at + 20_000, 0, &status(0)).remove(0).bytes;
            a.accept(at + 40_000, from_b.ip(), Some(from_b.port()), &f);
        };
        exchange(&mut a, &mut b, 0);
        exchange(&mut a, &mut b, 1_000_000);
        // Two clocks of three: the mean of 0 and the other's.
        assert_eq!(a.clock_offset_ms(1_040_000), Some(-33_500));
        let rtt = a.rtt_us();
        // A reading a moment late is not a clock that was set.
        a.set_wall(1_040_000, T + FAST + 1_040_000 + STEP_US - 1);
        assert_eq!((a.wall_ms(1_040_000), a.take_notes().len()), ((T + FAST + 1_040_000) / 1000, 0));

        a.set_wall(1_050_000, T + 1_050_000);
        assert_eq!(a.wall_ms(1_050_000), (T + 1_050_000) / 1000);
        assert_eq!(a.epoch_ms(), T / 1000);
        assert_eq!(a.clock_offset_ms(1_050_000), Some(0), "before hearing from anyone again");
        assert_eq!(a.cluster_epoch_ms(1_050_000), T / 1000);
        assert_eq!(a.take_notes(), ["the system clock was set back by 67.0 s"]);
        assert_eq!(b.clock_offset_ms(1_050_000), Some(33_500), "b has yet to hear");
        exchange(&mut a, &mut b, 2_000_000);
        assert_eq!((a.clock_offset_ms(2_040_000), b.clock_offset_ms(2_040_000)), (Some(0), Some(0)));
        assert_eq!(a.rtt_us(), rtt, "the round trip never saw the step");
        // Told the same clock again, nothing changes.
        a.set_wall(3_000_000, T + 3_000_000);
        assert!(a.take_notes().is_empty());
    }

    #[test]
    fn held_messages_expire_and_are_bounded() {
        let mut a = link(0, 1, b"k", true);
        let hs = a.send(0, 1, &status(0));
        assert_eq!(hs.len(), 1);
        for i in 1..HOLD_MAX as u64 + 10 {
            a.send(0, 1, &status(i));
        }
        assert_eq!(a.held[1].len(), HOLD_MAX);
        a.tick((HOLD_MS - 1) * 1000);
        assert_eq!(a.held[1].len(), HOLD_MAX);
        let retry = a.tick(HOLD_MS * 1000);
        assert!(a.held[1].is_empty(), "dropped, as lost datagrams are");
        assert!(retry.is_empty(), "nothing waiting, so no more handshakes");
    }

    #[test]
    fn handshakes_with_another_secret_or_version_are_refused() {
        let mut nodes = vec![link(0, 1, b"k", true), link(1, 1, b"another", true), link(2, 1, b"k", false)];
        let hs = nodes[0].send(0, 1, &status(0));
        assert!(deliver(&mut nodes, 0, hs).is_empty());
        let mut other = link(1, 1, b"k", false);
        let mut init = nodes[0].tick(2_000_000);
        assert_eq!(init.len(), 1, "retried");
        let mut bytes = init.remove(0).bytes;
        bytes[1] = frame::VERSION as u8 + 1;
        let src = addrs()[0];
        assert_eq!(other.accept(0, src.ip(), Some(src.port()), &bytes), Inbound::Refused);
        let notes = other.take_notes();
        assert!(notes.len() == 1 && notes[0].contains(&format!("n0 uses frame format version {}, not {}", frame::VERSION + 1, frame::VERSION)), "{notes:?}");
    }

    /// Only peers may connect, whichever way their addresses are written.
    #[test]
    fn strangers_may_not_connect() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let mut a = link(0, 1, b"k", false);
        for peer in ["10.0.0.2", "10.0.0.3", "::ffff:10.0.0.3", "10.0.0.1"] {
            assert!(a.may_connect(ip(peer)), "{peer}");
        }
        assert!(a.take_notes().is_empty());
        for stranger in ["10.0.0.4", "::ffff:10.0.0.4", "2001:db8::1"] {
            assert!(!a.may_connect(ip(stranger)), "{stranger}");
        }
        assert_eq!(a.take_notes(), ["refused a connection to the peer port from 10.0.0.4, which is no peer's address (said once)"]);
        // This node's own unspecified address lets nobody else in; a peer's lets anyone in.
        a.addrs[0] = "0.0.0.0:7000".parse().unwrap();
        assert!(!a.may_connect(ip("10.0.0.4")) && a.may_connect(ip("10.0.0.2")));
        a.addrs[2] = "[::]:7000".parse().unwrap();
        assert!(a.may_connect(ip("10.0.0.4")));
        // A frame's source is compared in the same way.
        let mut b = link(1, 1, b"k", false);
        let frame = b.send(0, 0, &status(3)).remove(0).bytes;
        assert_eq!(a.accept(0, ip("::ffff:10.0.0.2"), Some(7000), &frame), Inbound::Message(1, status(3)));
    }

    /// A goodbye says that its sender has gone, until a frame from a later
    /// incarnation: not one that was on its way, nor the goodbye sent again.
    #[test]
    fn a_goodbye_lasts_until_the_node_starts_again() {
        for encrypt in [false, true] {
            let mut nodes = vec![link(0, 1, b"k", encrypt), link(1, 1, b"k", encrypt), link(2, 1, b"k", encrypt)];
            for to in 1..3 {
                let hs = nodes[0].send(0, to, &status(0));
                deliver(&mut nodes, 0, hs);
            }
            let late = nodes[0].send(0, 1, &status(1));
            let bye = nodes[0].goodbyes(0, 7);
            assert_eq!(bye.iter().map(|o| (o.to, o.stream)).collect::<Vec<_>>(), [(1, Stream::Datagram), (2, Stream::Datagram)]);
            assert!(!nodes[1].has_gone(0));
            assert_eq!(deliver(&mut nodes, 0, bye.clone()), [(1, 0, status(7)), (2, 0, status(7))], "encrypt {encrypt}: a heartbeat too");
            assert!(nodes[1].has_gone(0) && nodes[2].has_gone(0) && !nodes[1].has_gone(2));
            let again = nodes[0].goodbyes(0, 7);
            deliver(&mut nodes, 0, again);
            assert_eq!(nodes[1].take_notes(), ["n0 has stopped"], "said once");
            // What it sent before is still a message, but brings nothing back.
            assert_eq!(deliver(&mut nodes, 0, late), [(1, 0, status(1))]);
            assert!(nodes[1].has_gone(0));
            // It starts again.
            nodes[0] = link(0, 2, b"k", encrypt);
            let hello = nodes[0].send(0, 1, &status(8));
            assert_eq!(deliver(&mut nodes, 0, hello), [(1, 0, status(8))]);
            assert!(!nodes[1].has_gone(0) && nodes[2].has_gone(0), "encrypt {encrypt}: node 2 has yet to hear");
            assert!(deliver(&mut nodes, 0, bye).is_empty());
            assert!(!nodes[1].has_gone(0), "encrypt {encrypt}: the old goodbye is refused");
        }
    }

    /// Nodes from before goodbyes drop them: they refuse a flag, and a field,
    /// that they don't know. Every other frame is as it was.
    #[test]
    fn only_a_goodbye_is_marked() {
        let mut a = link(0, 1, b"k", false);
        let frame = |o: &Out| String::from_utf8(o.bytes.clone()).unwrap();
        assert!(!frame(&a.send(0, 1, &status(1))[0]).contains("last"));
        assert!(frame(&a.goodbyes(0, 1)[0]).contains(r#","last":true,"msg":{"Status""#));
        let mut nodes = vec![link(0, 1, b"k", true), link(1, 1, b"k", true), link(2, 1, b"k", true)];
        assert!(nodes[0].goodbyes(0, 1).is_empty(), "no session, so nobody has heard from it");
        let hs = nodes[0].send(0, 1, &status(0));
        deliver(&mut nodes, 0, hs);
        assert_eq!(nodes[0].send(0, 1, &status(1))[0].bytes[2], 0);
        let bye = nodes[0].goodbyes(0, 1);
        assert_eq!((bye.len(), bye[0].to, bye[0].bytes[2]), (1, 1, frame::GOODBYE));
    }

    /// Only a large frame for a TCP connection has a small one to go before
    /// it, which the peer accepts, before the large one or without it.
    #[test]
    fn a_large_frame_has_a_small_one_to_open_a_connection_with() {
        for encrypt in [false, true] {
            let mut nodes = vec![link(0, 1, b"k", encrypt), link(1, 1, b"k", encrypt), link(2, 1, b"k", encrypt)];
            let hs = nodes[0].send(0, 1, &status(0));
            deliver(&mut nodes, 0, hs);
            let mut rng = Rng::from_key(&[7]);
            // Text that zstd can't make much smaller.
            let mut text = |len: usize| (0..len).map(|_| (b'!' + rng.below(90) as u8) as char).collect::<String>();
            let mut forward = |len| Msg::Forward { cmds: vec![crate::pure::types::Command { id: crate::pure::types::CmdId { node: 0, inc: 1, seq: len as u64 }, key: None, text: text(len), items: Vec::new() }] };
            let (small, medium, large) = (status(1), forward(20_000), forward(200_000));
            for msg in [&small, &medium] {
                let out = nodes[0].send(0, 1, msg).remove(0);
                assert_eq!(nodes[0].opener(0, &out, 9), None, "encrypt {encrypt}: {} bytes", out.bytes.len());
            }
            let tcp = nodes[0].send(0, 1, &large).remove(0);
            let bulk = nodes[0].send_bulk(0, 1, &large).unwrap();
            for (out, stream) in [(tcp, Stream::Tcp), (bulk, Stream::Bulk)] {
                assert_eq!(out.stream, stream);
                let first = nodes[0].opener(0, &out, 9).expect("an opener");
                assert!(first.len() < 1_000, "{} bytes", first.len());
                let first = Out { to: 1, stream, bytes: first };
                assert_eq!(deliver(&mut nodes, 0, vec![first]), vec![(1, 0, status(9))], "encrypt {encrypt}, {stream:?}");
                assert_eq!(deliver(&mut nodes, 0, vec![out]).len(), 1, "encrypt {encrypt}, {stream:?}: the large one is still accepted");
            }
        }
    }

    /// Two nodes measure the round trip between them from the timestamps
    /// their frames carry, signed or encrypted, from datagrams only.
    #[test]
    fn measures_round_trips_from_datagrams() {
        for encrypt in [false, true] {
            let mut nodes = vec![link(0, 1, b"k", encrypt), link(1, 1, b"k", encrypt), link(2, 1, b"k", encrypt)];
            let (a, b) = (addrs()[0], addrs()[1]);
            // Node 0 sends at 1 ms; it arrives 7 ms later; node 1 answers 50 ms after that; 7 ms back.
            if encrypt {
                // A session each way (each node sends under the one it started), then measure afresh.
                for (from, to) in [(0, 1), (1, 0)] {
                    let hs = nodes[from as usize].send(0, to, &status(0));
                    deliver(&mut nodes, from, hs);
                }
                for n in &mut nodes {
                    n.rtt = vec![Rtt::default(); 3];
                }
            }
            let out = nodes[0].send(1_000, 1, &status(0));
            assert!(matches!(nodes[1].accept(8_000, a.ip(), Some(a.port()), &out[0].bytes), Inbound::Message(..)));
            let back = nodes[1].send(58_000, 0, &status(1));
            assert!(matches!(nodes[0].accept(65_000, b.ip(), Some(b.port()), &back[0].bytes), Inbound::Message(..)));
            assert_eq!(nodes[0].rtt_us(), vec![None, Some(14_000), None], "encrypt {encrypt}");
            assert_eq!(nodes[0].rtt_min_us(65_000), vec![None, Some(14_000), None]);
            assert_eq!(nodes[1].rtt_us(), vec![None; 3], "nothing echoed to node 1 yet");
            // A frame that came by TCP is neither measured nor echoed.
            let mut tcp = nodes[0].send(70_000, 1, &Msg::Forward { cmds: Vec::new() });
            if !encrypt {
                // Resealed for TCP, as a large message would be.
                let stamp = nodes[0].stamp(70_000, 1);
                tcp[0].bytes = nodes[0].framer.seal(1, 1, Stream::Tcp, 0, stamp, &Msg::Forward { cmds: Vec::new() });
            } else {
                let stamp = nodes[0].stamp(70_000, 1);
                let (flags, plain) = frame::pack(&Extras::default(), &Msg::Forward { cmds: Vec::new() });
                tcp[0].bytes = nodes[0].sessions.seal(70, 1, Stream::Tcp, 0, flags, stamp, &plain).unwrap();
            }
            assert!(matches!(nodes[1].accept(80_000, a.ip(), None, &tcp[0].bytes), Inbound::Message(..)));
            assert_eq!(nodes[1].rtt_us(), vec![None; 3]);
        }
    }
}
