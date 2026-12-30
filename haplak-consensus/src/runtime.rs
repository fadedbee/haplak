//! Real-world runtime: drives a [`NodeCore`] with UDP, TCP, files and the clock.
//!
//! Threads:
//!
//! * one protocol and IO loop, which owns the core, the storage, the UDP
//!   socket, the peer TCP listener, the client listeners (on 127.0.0.1 and
//!   ::1, when `client_port` is set) and every inbound connection (peers'
//!   persistent connections and clients), multiplexed with `poll(2)`.  A
//!   client waiting for its command is a little connection state, not a
//!   blocked thread, and is answered when the command is applied or after 60 s;
//! * one sender thread per peer, holding a persistent TCP connection for
//!   messages too large for a UDP datagram, fed through a bounded queue.
//!   When the peer is unreachable the queue fills and further large messages
//!   are dropped, which is what UDP would have done to small ones;
//! * a second sender thread per peer, with its own connection and queue, for
//!   the bulk stream (files, in 1 MiB pieces: see [`crate::pure::bulk`]), so
//!   files never queue behind or ahead of consensus messages.  A piece
//!   dropped from a full queue is sent again when the peer asks for it.
//!
//! Files kept beside the log (blobs) are in the [`Blobs`] store: the loop
//! promotes the uploads a decided slot names before its log line, and
//! fetches missing ones from peers.
//!
//! Peer traffic goes through a [`Link`]: frames of [`crate::pure::frame`]
//! (a JWS with a detached JSON payload, signed with the secret, or binary
//! and encrypted when `encrypt` is set), checked against the
//! replay windows of [`crate::pure::replay`].
//!
//! Library callers reach the loop through a channel plus a wake-up datagram.
//! Each log subscriber is a cursor into the in-memory log, fed through a
//! bounded channel without ever blocking: a slow subscriber falls behind on
//! its own, rather than stalling the node or making it run out of memory.

use crate::config::{NodeConfig, Peer};
use crate::pure::bulk::{Bulk, FetchPolicy, Fetching, SendStep, Sending};
use crate::pure::compaction::choose_base;
use crate::pure::snapshot::{hash_messages, Chunk, Receiving, SNAPSHOT_PIECE};
use crate::snapshots::{SnapshotSource, Snapshots, Want};
use crate::pure::dedupe::{flags, Dup};
use crate::pure::digest::{Digest, Digests, Verdict};
use crate::pure::frame::{Stream, FIRST_FRAME_MAX};
use crate::pure::link::{Inbound, Link, LinkParams, Out};
use crate::pure::msg::{Msg, Wire};
use crate::pure::node::{preview, NodeCore, Note, Output, Submitted};
use crate::pure::blob::{Commitment, Item, Manifest, PieceHasher, NONCE_LEN, PIECE};
use crate::pure::session::Entropy;
use crate::pure::txt::{LiveTxt, TxtRecord};
use crate::pure::types::{CmdId, Entry, NodeId, Slot};
use crate::net::{write_frame, CONNECT_TIMEOUT, MAX_FRAME};
use crate::poll::{self, PollFd, POLLIN, POLLOUT};
use crate::blobs::{Blobs, FinishReply, BlobCounts};
use crate::storage::Storage;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// How long an inbound client connection waits for its command to commit.
const CLIENT_WAIT: Duration = Duration::from_secs(60);
/// Events taken from the queue and run through the core before their
/// outputs are carried out together (one flush, one set of sends).
const BATCH: usize = 256;
/// Large messages queued per peer before further ones are dropped.
const OUTBOUND_QUEUE: usize = 256;
/// Bulk frames (pieces of up to 1 MiB) queued per peer before further ones
/// are dropped; the peer asks again for what it lacks.
const BULK_QUEUE: usize = 48;
/// How often bulk work is looked at: finishes sent again, missing items
/// fetched, old uploads expired.
const BULK_TICK: Duration = Duration::from_millis(500);
/// A peer that hasn't answered an upload's finish is sent it again this often...
const REFINISH_MS: u64 = 2000;
/// ...for this long after the upload finished.
const FINISH_KEEP_MS: u64 = 10 * 60 * 1000;
/// Missing items fetched at once.
const FETCHES: usize = 4;
/// Pieces sent at once in answer to one request for a missing item; the
/// fetcher asks again from where they end.
const PIECES_PER_ANSWER: u32 = 32;
/// How long a fetcher waits for a peer's next piece before asking another.
const FETCH_PATIENCE_MS: u64 = 5000;
/// A peer asked for a snapshot has this long to offer one, or to send the
/// next chunk.
const SNAPSHOT_PATIENCE_MS: u64 = 5000;
/// A peer writing a dump has this long to offer it.
const DUMP_WAIT_MS: u64 = 30 * 60 * 1000;
/// How often uploads older than `incoming_hours` are deleted.
const EXPIRE_EVERY: Duration = Duration::from_secs(60);

/// Log events a subscriber may have unread before the node waits for it.
const SUBSCRIBER_QUEUE: usize = 1024;
/// At most this many bytes of cold log lines are read for one subscriber at
/// a time.
const COLD_FEED_BYTES: u64 = 4 << 20;
/// Reads per connection per poll round, so one chatty peer cannot starve the rest.
const READS_PER_ROUND: usize = 16;
/// Inbound client connections open at once; further ones are closed at once.
const MAX_CLIENT_CONNS: usize = 1024;
/// A peer-port connection that has not delivered a valid frame this long
/// after it opened is closed: real peers connect only to send one.
const PEER_FIRST_FRAME: Duration = Duration::from_secs(5);
/// A stopping node says goodbye this many times, this far apart, as a datagram may be lost.
const GOODBYES: usize = 3;
const GOODBYE_GAP: Duration = Duration::from_millis(10);

/// Inbound peer connections open at once: each peer normally keeps one, so
/// this leaves room for reconnections.  Strangers are turned away before they
/// count ([`Link::may_connect`]).
fn max_peer_conns(n: usize) -> usize {
    4 * n + 16
}

pub type SubmitResult = Result<(Slot, CmdId), String>;

/// The operating system's randomness, for encryption's handshakes.
struct OsEntropy;

impl Entropy for OsEntropy {
    fn fill(&mut self, buf: &mut [u8]) {
        getrandom::fill(buf).expect("the operating system's random number generator");
    }
}

/// What a log subscription delivers, in order: decided slots, and, between
/// them, agreed time moving on while the subscriber is caught up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Feed {
    /// A decided slot.
    Slot(LogEvent),
    /// Agreed time reached `time` (ms since the Unix epoch, a whole number
    /// of `pure::floor::AGREED_TIME_UNIT_MS`) before slot `next`: every
    /// later slot's effective time is at least `time` (see `pure::floor`).
    /// Only with floor promises on.
    AgreedTime { next: Slot, time: u64 },
    /// The subscription asked for slots this node has compacted away: its
    /// log now starts at `base`.  The subscriber needs a snapshot of the
    /// application's state at or after `base` ([`NodeHandle::request_snapshot`]);
    /// slots follow once one is installed.
    Compacted { base: Slot },
    /// A snapshot of a peer's application state at `slot` (the next slot it
    /// would apply) is in `file`: install it, then call
    /// [`NodeHandle::snapshot_installed`]; slots follow from `slot`.  Sent to
    /// a subscription whose next slot is below `slot` (once per snapshot).
    Snapshot { slot: Slot, file: std::path::PathBuf },
}

/// One decided slot, as a subscription delivers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEvent {
    pub slot: Slot,
    /// Global index of the first command in `entry`.
    pub index: u64,
    /// The slot's batch of commands.
    pub entry: Entry,
    /// The slot's effective time, in ms since the Unix epoch: the largest
    /// stamp of it and every slot before it, the same on every node.
    pub time: u64,
    /// For each command, whether it repeats an earlier one (then it must
    /// not be applied).
    pub duplicates: Vec<bool>,
}

/// What the protocol loop publishes about the cluster, for [`NodeHandle`]
/// to read without a round trip through the loop.
struct Shared {
    /// The loop's clock starts here; `heard` is in ms after it.
    start: Instant,
    /// When a message last arrived from each peer (`NEVER`: not yet).
    heard: Vec<AtomicU64>,
    /// Whether each peer has said that it was stopping ([`PeerStatus::stopped`]).
    stopped: Vec<AtomicBool>,
    /// The smoothed round trip to each peer, in µs (`NEVER`: not measured).
    rtt_us: Vec<AtomicU64>,
    /// The lowest round trip to each peer in the last minute, in µs (`NEVER`: none).
    rtt_min_us: Vec<AtomicU64>,
    /// The current leader, as [`NodeCore::leader`].
    leader: AtomicU16,
    /// Whether the application can serve here, as it last said
    /// ([`NodeHandle::set_serving`]): the DNS lists this node last while not.
    serves: AtomicBool,
    /// Large frames dropped because a peer's TCP queue was full.
    dropped_large: AtomicU64,
    /// The longest log this node knows of, as [`NodeCore::known_len`].
    known: AtomicU64,
    /// The length of this node's own log of decided entries.
    decided: AtomicU64,
    /// The first slot its log still holds (0 unless compacted).
    base: AtomicU64,
    /// [`Status::log_hot`].
    hot: AtomicU64,
    /// The bytes its log's segments take on disk.
    log_bytes: AtomicU64,
    /// Compactions since it started.
    compactions: AtomicU64,
    /// The log length at which every peer had compacted past this node's
    /// log (`NEVER`: not stuck).
    needs_snapshot: AtomicU64,
    snapshots_served: AtomicU64,
    snapshots_installed: AtomicU64,
    /// [`NodeHandle::digest_agreed_through`] (`NEVER`: none yet).
    agreed_through: AtomicU64,
    snapshot: Mutex<SnapshotStatus>,
    /// What this node adds to its clock for cluster time, in ms
    /// (`i64::MIN`: not yet known).
    clock_offset_ms: AtomicI64,
    /// Cluster time at `start`, as best this node knows, in ms since the Unix epoch.
    cluster_epoch_ms: AtomicU64,
    /// Whether this node makes floor promises, so agreed time moves on while idle.
    floors: bool,
    /// This run's incarnation number.
    inc: AtomicU32,
    /// What does not change while the node runs, for [`Status`].
    cluster: String,
    peers: Vec<Peer>,
    /// A peer counts as functioning if heard from within this many ms.
    alive_ms: u64,
    /// The short-lived TXT records served (see [`crate::pure::txt`]), their
    /// expiry in ms after `start`.
    txt: RwLock<Vec<LiveTxt>>,
    /// The application's DNS records (see [`NodeHandle::set_records`]).
    #[cfg(feature = "dns")]
    records: RwLock<Arc<crate::pure::dns::records::RecordSet>>,
    /// For every node, the newest generation of this node's TXT records it
    /// has acknowledged.
    txt_acked: Vec<AtomicU64>,
    /// Items kept beside the log, for [`Status`]'s counts.
    blobs: Blobs,
    /// What the state digests say (see [`crate::pure::digest`]).
    verdict: Mutex<Verdict>,
}

const NEVER: u64 = u64::MAX;

enum Event {
    Submit { text: String, key: Option<String>, reply: Sender<SubmitResult> },
    SubmitWith { text: String, key: Option<String>, items: Vec<Item>, reply: Sender<SubmitResult> },
    /// This node's own upload `id` starts (see [`Incoming`]).
    BulkBegin { id: u64 },
    BulkPiece { id: u64, index: u32, data: Vec<u8> },
    /// The upload is complete, held here as `c`: answer once a quorum holds it.
    BulkFinish { id: u64, c: Commitment, manifest: Manifest, reply: Sender<Result<(), String>> },
    BulkAbort { id: u64 },
    GetLog(Sender<Vec<Entry>>),
    CompactLog { upto: Slot, reply: Sender<io::Result<Option<Slot>>> },
    ServeSnapshots(Arc<dyn SnapshotSource>),
    RequestSnapshot,
    SweepBlobs,
    SnapshotInstalled { slot: Slot, reply: Sender<io::Result<()>> },
    Subscribe { from: Slot, tx: SyncSender<Feed> },
    Digest(Digest),
    ReadIndex(Sender<Result<Slot, String>>),
    SetTxt { records: Vec<TxtRecord>, reply: Sender<Result<u64, String>> },
    Shutdown,
    /// Stop, without a goodbye ([`NodeHandle::crash`]).
    Crash,
}

/// A running node.  Dropping the handle does not stop the node; call [`NodeHandle::shutdown`].
pub struct NodeHandle {
    tx: Sender<Event>,
    wake: UdpSocket,
    status: Arc<Shared>,
    blobs: Blobs,
    /// This run's incarnation, and the next upload's number within it.
    inc: u32,
    next_upload: Arc<AtomicU32>,
    max_bytes: u64,
    thread: Option<JoinHandle<io::Result<()>>>,
    addr: SocketAddr,
    client_addrs: Vec<SocketAddr>,
    id: NodeId,
    /// The DNS server, when the config has a `dns` object.
    #[cfg(feature = "dns")]
    dns: Option<crate::dns::server::DnsServer>,
}

impl NodeHandle {
    pub fn id(&self) -> NodeId {
        self.id
    }

    /// How many nodes the cluster has (this one included).
    pub fn cluster_size(&self) -> usize {
        self.status.peers.len()
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Where clients on this host may submit (empty without `client_port`).
    pub fn client_addrs(&self) -> &[SocketAddr] {
        &self.client_addrs
    }

    /// Says whether the application can serve on this node (as its health
    /// check judges, say), or is stopping: while it can't, the cluster's DNS,
    /// as this node answers it, lists this node last rather than first.  A
    /// node serves until told otherwise.
    pub fn set_serving(&self, serves: bool) {
        self.status.serves.store(serves, Ordering::SeqCst);
    }

    /// Where this node serves DNS (empty without a `dns` config).
    #[cfg(feature = "dns")]
    pub fn dns_addrs(&self) -> &[SocketAddr] {
        self.dns.as_ref().map_or(&[], |d| d.addrs())
    }

    /// This node's view of the cluster (the leader, when each peer was last
    /// heard from, how far the log is known to be decided): a cheap,
    /// cloneable reader that other threads can keep, and that does not keep
    /// the node running.
    pub fn status(&self) -> NodeStatus {
        NodeStatus { status: self.status.clone(), id: self.id }
    }

    fn send(&self, ev: Event) -> bool {
        let ok = self.tx.send(ev).is_ok();
        let _ = self.wake.send(&[1]);
        ok
    }

    /// Submits `text`; the receiver yields the committed slot once it is decided.
    pub fn submit(&self, text: impl Into<String>) -> Receiver<SubmitResult> {
        self.submit_keyed(text, None)
    }

    /// Like [`NodeHandle::submit`], with an idempotency key: a key that was
    /// already committed (even before a restart, or by a command forwarded
    /// through another node) yields the original slot instead of a second
    /// entry, so a retry after a timeout is safe.
    pub fn submit_keyed(&self, text: impl Into<String>, key: Option<String>) -> Receiver<SubmitResult> {
        let (reply, rx) = mpsc::channel();
        if !self.send(Event::Submit { text: text.into(), key, reply: reply.clone() }) {
            let _ = reply.send(Err("node has stopped".into()));
        }
        rx
    }

    /// Submits `text` with the items it refers to: uploads a quorum already
    /// holds ([`Incoming::finish`]).
    pub fn submit_with(&self, text: impl Into<String>, items: Vec<Item>) -> Receiver<SubmitResult> {
        self.submit_with_keyed(text, None, items)
    }

    /// [`submit_with`](Self::submit_with), with an idempotency key (as
    /// [`submit_keyed`](Self::submit_keyed)).
    pub fn submit_with_keyed(&self, text: impl Into<String>, key: Option<String>, items: Vec<Item>) -> Receiver<SubmitResult> {
        let (reply, rx) = mpsc::channel();
        if !self.send(Event::SubmitWith { text: text.into(), key, items, reply: reply.clone() }) {
            let _ = reply.send(Err("node has stopped".into()));
        }
        rx
    }

    /// [`submit_with_keyed`](Self::submit_with_keyed), waiting up to `timeout` for the outcome.
    pub fn submit_wait_with_keyed(&self, text: impl Into<String>, key: Option<String>, items: Vec<Item>, timeout: Duration) -> SubmitResult {
        self.submit_with_keyed(text, key, items).recv_timeout(timeout).map_err(wait_error)?
    }

    /// The items kept beside the log, to read them.
    pub fn blobs(&self) -> &Blobs {
        &self.blobs
    }

    /// Starts an upload: write the file into the [`Incoming`], then
    /// [`finish`](Incoming::finish) it, which returns once a quorum holds
    /// it.  Refused when this node is short of disk.
    pub fn receive(&self) -> io::Result<Incoming> {
        let id = (self.inc as u64) << 32 | self.next_upload.fetch_add(1, Ordering::SeqCst) as u64;
        self.blobs.part_begin(self.id, id).map_err(io::Error::other)?;
        let file = std::fs::OpenOptions::new().append(true).open(self.blobs.own_part(self.id, id))?;
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
        self.send(Event::BulkBegin { id });
        Ok(Incoming {
            id,
            me: self.id,
            file,
            hasher: Some(PieceHasher::new(nonce)),
            piece: Vec::new(),
            next: 0,
            tx: self.tx.clone(),
            wake: self.wake.try_clone()?,
            blobs: self.blobs.clone(),
            max: self.max_bytes,
            done: false,
        })
    }

    /// A handle for publishing state digests and reading the verdict, for
    /// another thread (the application's applier).
    pub fn digest_handle(&self) -> io::Result<DigestHandle> {
        Ok(DigestHandle { tx: self.tx.clone(), wake: Arc::new(self.wake.try_clone()?), status: self.status.clone() })
    }

    /// Submits `text` and blocks until it is committed or `timeout` passes.
    pub fn submit_wait(&self, text: impl Into<String>, timeout: Duration) -> SubmitResult {
        self.submit(text).recv_timeout(timeout).map_err(wait_error)?
    }

    /// [`NodeHandle::submit_keyed`], blocking until committed or `timeout` passes.
    pub fn submit_wait_keyed(&self, text: impl Into<String>, key: Option<String>, timeout: Duration) -> SubmitResult {
        self.submit_keyed(text, key).recv_timeout(timeout).map_err(wait_error)?
    }

    /// A copy of the decided commands (the strings, in order, including any
    /// that repeat an idempotency key).
    pub fn log(&self) -> Vec<String> {
        self.entries().into_iter().flat_map(|e| e.cmds.into_iter().map(|c| c.text)).collect()
    }

    /// A copy of every log entry held, from the log's base (slot 0 unless
    /// compacted).
    pub fn entries(&self) -> Vec<Entry> {
        let (tx, rx) = mpsc::channel();
        if !self.send(Event::GetLog(tx)) {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    /// Publishes the application's state digest after applying `slots`
    /// slots: frames carry it to every peer, and [`digest_verdict`](Self::digest_verdict)
    /// compares it with theirs (see [`crate::pure::digest`]).
    pub fn publish_digest(&self, slots: Slot, digest: u64) {
        self.send(Event::Digest((slots, digest)));
    }

    /// What the state digests say: whether this node's application agrees
    /// with its peers', or was outvoted (and should stop).
    pub fn digest_verdict(&self) -> Verdict {
        *self.status.verdict.lock().expect("verdict lock")
    }

    /// The highest slot count at which this node's published digest matched
    /// a quorum's (this node included): its application's state after that
    /// many slots is confirmed, so an application that compacts only below
    /// it never drops the log it would need if its state had silently
    /// diverged.  `None`: none yet, in this run.
    pub fn digest_agreed_through(&self) -> Option<Slot> {
        Some(self.status.agreed_through.load(Ordering::SeqCst)).filter(|&s| s != NEVER)
    }

    /// Drops the log below `upto`, less the tail `NodeConfig::compaction`
    /// keeps: the application says its own state after every slot below
    /// `upto` is durable (and, for safety, agreed with its peers'), so it
    /// will never ask for those slots again, even after a restart.  Peers
    /// that fall further behind than the tail then need a snapshot.
    /// Returns the new base, or `None` if the tail leaves nothing to drop.
    /// haplak-consensus never compacts on its own.
    pub fn compact_log(&self, upto: Slot) -> io::Result<Option<Slot>> {
        let (reply, rx) = mpsc::channel();
        if !self.send(Event::CompactLog { upto, reply }) {
            return Err(io::Error::other("node has stopped"));
        }
        rx.recv().unwrap_or_else(|_| Err(io::Error::other("node has stopped")))
    }

    /// Serves snapshots of the application's state to peers that need one
    /// (every node of an application that compacts should): `source`
    /// writes a dump when a peer asks and no recent one will do.  Without
    /// it, peers asking are told this node has none.
    pub fn serve_snapshots(&self, source: Arc<dyn SnapshotSource>) {
        self.send(Event::ServeSnapshots(source));
    }

    /// Asks peers for a snapshot at or after the log's base, for an
    /// application that has lost its state (or never had it) and finds the
    /// log compacted past where it must start: a [`Feed::Snapshot`] follows
    /// on its subscription.  A node every peer has compacted past asks on
    /// its own.
    pub fn request_snapshot(&self) {
        self.send(Event::RequestSnapshot);
    }

    /// Starts a pass of the blobs' background sweep now, rather than
    /// at its next turn (every ten minutes): it deletes items no longer live
    /// (once past `blobs.orphan_grace_minutes`), and finds live ones
    /// missing.  `Blobs::counts` says when it has finished.
    pub fn sweep_blobs_now(&self) {
        self.send(Event::SweepBlobs);
    }

    /// The application has installed the snapshot at `slot` from
    /// [`Feed::Snapshot`] (durably): the log carries on from `slot`, and the
    /// file is deleted.  If the log was behind `slot`, it now starts there.
    pub fn snapshot_installed(&self, slot: Slot) -> io::Result<()> {
        let (reply, rx) = mpsc::channel();
        if !self.send(Event::SnapshotInstalled { slot, reply }) {
            return Err(io::Error::other("node has stopped"));
        }
        rx.recv().unwrap_or_else(|_| Err(io::Error::other("node has stopped")))
    }

    /// Streams the log from slot `from`: those slots already decided, then
    /// each new one as it is applied.  Every slot from `from` onwards is
    /// delivered, unless the log has been compacted past `from` (see
    /// [`compact_log`](Self::compact_log)): then the subscription gets
    /// [`Feed::Compacted`], and then a [`Feed::Snapshot`] once one has been
    /// requested and received.  The channel is bounded: while
    /// a subscriber is more than `SUBSCRIBER_QUEUE` events behind, the node
    /// simply sends it nothing more (it never waits for one), and carries on
    /// from where it stopped once there is room.
    pub fn subscribe(&self, from: Slot) -> Receiver<Feed> {
        let (tx, rx) = mpsc::sync_channel(SUBSCRIBER_QUEUE);
        self.send(Event::Subscribe { from, tx });
        rx
    }

    /// Asks a quorum how far the log has been decided (see
    /// [`NodeCore::read_index`]): every slot decided before this call is
    /// below the returned slot.  Once this node's log (or a subscriber's
    /// applied state) reaches it, a read reflects every write acknowledged
    /// before the call, so it is linearisable.  Nothing is added to the log.
    pub fn read_index(&self, timeout: Duration) -> Result<Slot, String> {
        let (reply, rx) = mpsc::channel();
        if !self.send(Event::ReadIndex(reply)) {
            return Err("node has stopped".into());
        }
        rx.recv_timeout(timeout).map_err(wait_error)?
    }

    /// Replaces this node's short-lived TXT records (see [`crate::pure::txt`]):
    /// every node's DNS serves them (and its peers' own) until they expire.
    /// The answer is their generation: [`NodeStatus::txt_acked`] tells when
    /// each peer holds it.  Nothing enters the log.
    pub fn set_txt(&self, records: Vec<TxtRecord>) -> Result<u64, String> {
        set_txt(&self.tx, &self.wake, records)
    }

    /// Replaces the application's records in this node's zone: MX, TXT and SRV,
    /// served beside the generated ones until the next call or a restart.
    ///
    /// They aren't sent to peers, unlike [`set_txt`](Self::set_txt)'s: derive
    /// them from replicated state and call this on every node, at its start
    /// and whenever that state changes, and every node serves the same.
    /// Without a `dns` config they're checked, and served to nobody.
    #[cfg(feature = "dns")]
    pub fn set_records(&self, records: &[crate::AppRecord]) -> Result<(), String> {
        let apex = match &self.dns {
            Some(dns) => dns.apex().clone(),
            None => crate::pure::dns::wire::Name::parse(crate::dns::DEFAULT_ZONE)?,
        };
        let set = crate::pure::dns::records::RecordSet::new(&apex, records)?;
        *self.status.records.write().expect("records lock") = Arc::new(set);
        Ok(())
    }

    /// A cloneable handle that sets this node's TXT records from other
    /// threads (as [`NodeHandle::set_txt`]).
    pub fn txt_handle(&self) -> io::Result<TxtHandle> {
        Ok(TxtHandle { tx: self.tx.clone(), wake: Arc::new(self.wake.try_clone()?), status: self.status() })
    }

    /// Stops the node (its DNS server first) and waits for its protocol loop to finish.
    pub fn shutdown(mut self) -> io::Result<()> {
        self.stop_dns();
        self.send(Event::Shutdown);
        self.join_inner()
    }

    /// Stops the node (as [`NodeHandle::shutdown`] does, after flushing its log) and waits
    /// for its protocol loop to finish, from a shared handle: for a program that stops a node
    /// whose database others still hold (`haplak::Running::stop`). Once it returns, the node
    /// votes for nothing more. Its DNS server, if any, stops when the handle is dropped.
    pub fn stop(&self) -> io::Result<()> {
        self.end(Event::Shutdown)
    }

    /// Stops the node as a crash would, as far as the others can tell: it says no goodbye, so
    /// they find out from its silence.  For tests.
    pub fn crash(&self) -> io::Result<()> {
        self.end(Event::Crash)
    }

    fn end(&self, how: Event) -> io::Result<()> {
        self.send(how);
        let asked = Instant::now();
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) {
            if asked.elapsed() > Duration::from_secs(10) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "the node did not stop"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// Waits for the node to stop (it only stops on error or shutdown), then
    /// stops its DNS server.
    pub fn join(mut self) -> io::Result<()> {
        let r = self.join_inner();
        self.stop_dns();
        r
    }

    fn stop_dns(&mut self) {
        #[cfg(feature = "dns")]
        if let Some(dns) = self.dns.take() {
            dns.shutdown();
        }
    }

    fn join_inner(&mut self) -> io::Result<()> {
        match self.thread.take() {
            Some(t) => t.join().unwrap_or_else(|_| Err(io::Error::other("node thread panicked"))),
            None => Ok(()),
        }
    }
}

fn set_txt(tx: &Sender<Event>, wake: &UdpSocket, records: Vec<TxtRecord>) -> Result<u64, String> {
    let (reply, rx) = mpsc::channel();
    if tx.send(Event::SetTxt { records, reply }).is_err() {
        return Err("node has stopped".into());
    }
    let _ = wake.send(&[1]);
    rx.recv_timeout(Duration::from_secs(10)).map_err(wait_error)?
}

/// Sets a node's short-lived TXT records from any thread; see
/// [`NodeHandle::set_txt`].  Like [`NodeStatus`], it does not keep the node
/// running: once the node stops, setting fails.
#[derive(Clone)]
pub struct TxtHandle {
    tx: Sender<Event>,
    wake: Arc<UdpSocket>,
    status: NodeStatus,
}

impl TxtHandle {
    /// As [`NodeHandle::set_txt`].
    pub fn set(&self, records: Vec<TxtRecord>) -> Result<u64, String> {
        set_txt(&self.tx, &self.wake, records)
    }

    /// The node's status, as [`NodeHandle::status`].
    pub fn status(&self) -> &NodeStatus {
        &self.status
    }
}

/// Why waiting for the protocol loop's answer failed.
fn wait_error(e: mpsc::RecvTimeoutError) -> String {
    match e {
        mpsc::RecvTimeoutError::Timeout => "timed out".into(),
        mpsc::RecvTimeoutError::Disconnected => "node has stopped".into(),
    }
}

/// How long a peer may be silent and still count as functioning: the DNS
/// config's `alive_ms`, or 2.5 heartbeats (so that one lost heartbeat does
/// not count against an idle node).
fn alive_ms(cfg: &NodeConfig) -> u64 {
    #[cfg(feature = "dns")]
    if let Some(ms) = cfg.dns.as_ref().and_then(|d| d.alive_ms) {
        return ms;
    }
    cfg.timing.heartbeat_ms.saturating_mul(5) / 2
}

/// What the cluster looks like from one node, at one moment: a snapshot
/// from [`NodeStatus::snapshot`], for status pages and monitoring
/// (it serialises to JSON).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Status {
    /// This node.
    pub id: NodeId,
    /// Its name besides `node{id}`, if its peer has one.
    pub name: Option<String>,
    pub cluster: String,
    /// This run's incarnation number (it grows with every restart).
    pub incarnation: u32,
    /// How long this node has been running.
    pub uptime_ms: u64,
    /// The leader as this node sees it (where it forwards submissions).
    pub leader: NodeId,
    /// The length of this node's own log: slots below it are decided, and
    /// held here.
    pub log_len: Slot,
    /// The longest log this node knows to exist (its own or a peer's).
    pub known_decided: Slot,
    /// The first slot its log still holds: 0 unless the application has
    /// compacted it (see [`NodeHandle::compact_log`]).
    pub log_base: Slot,
    /// The first slot held in memory (the last two log segments): slots
    /// from `log_base` up to it are read from disk when wanted.
    pub log_hot: Slot,
    /// The bytes the log's segments take on disk.
    pub log_bytes: u64,
    /// Compactions since this node started.
    pub compactions: u64,
    /// Set when every peer has compacted past this node's log, which is
    /// stuck at this length: only a snapshot can bring it up to date.
    pub needs_snapshot: Option<Slot>,
    /// Snapshots offered to peers, and installed here, since this node started.
    pub snapshots_served: u64,
    pub snapshots_installed: u64,
    /// A snapshot wanted, being received, or waiting to be installed, and
    /// the dumps served.
    pub snapshot: SnapshotStatus,
    /// Large frames dropped because a peer's TCP queue was full.
    pub dropped_large: u64,
    /// A node counts as functioning if heard from within this many ms.
    pub alive_ms: u64,
    /// What this node adds to its clock for cluster time, in ms: the median
    /// of how far the cluster's clocks are from its own (see
    /// [`crate::pure::clock`]); `None` until it has heard a quorum's clocks.
    pub clock_offset_ms: Option<i64>,
    /// This node knows cluster time, and its clock is within a minute of
    /// it.  Otherwise it proposes nothing until it is.
    pub clock_in_step: bool,
    /// What the state digests say (see [`crate::pure::digest`]).
    pub digests: Verdict,
    /// Every node of the cluster, by id, this one included.
    pub nodes: Vec<PeerStatus>,
    /// The items this node keeps beside the log.
    pub blobs: BlobCounts,
}

/// Snapshots at one node, for [`Status`].
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct SnapshotStatus {
    /// It wants a snapshot at or after this slot.
    pub wanted_from: Option<Slot>,
    /// One arriving.
    pub receiving: Option<SnapshotProgress>,
    /// One received, waiting for the application to install it, at this slot.
    pub ready: Option<Slot>,
    /// The slots of the dumps it serves.
    pub serving: Vec<Slot>,
    /// Why the last peer asked had none, or the last transfer failed.
    pub last_refusal: Option<String>,
}

/// A snapshot arriving.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SnapshotProgress {
    pub peer: NodeId,
    pub slot: Slot,
    pub len: u64,
    pub received: u64,
}

/// One node of the cluster, as [`Status`] sees it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PeerStatus {
    pub id: NodeId,
    pub name: Option<String>,
    pub addr: SocketAddr,
    /// How long ago a message last arrived from it (always 0 for the node
    /// itself); `None`: not since this node started.
    pub last_heard_ms: Option<u64>,
    /// Heard from within `alive_ms`, and not `stopped` (the node itself always is functioning).
    pub functioning: bool,
    /// It said that it was stopping (as a node does when it's stopped, but not when it's
    /// killed), and hasn't been heard from since it started again.
    pub stopped: bool,
    /// The smoothed round trip to it, in µs, measured from the timestamps
    /// every frame carries (see [`crate::pure::rtt`]); `None`: not yet
    /// measured, or the node itself.
    pub rtt_us: Option<u64>,
    /// The lowest round trip to it in the last minute (30 to 60 s), in µs:
    /// the path's own delay, without queueing.
    pub rtt_min_us: Option<u64>,
}

impl Status {
    /// How many nodes are functioning, this one included.
    pub fn functioning(&self) -> usize {
        self.nodes.iter().filter(|n| n.functioning).count()
    }

    /// Whether a majority of the nodes is functioning, so the cluster can
    /// decide (as far as this node can tell).
    pub fn quorum(&self) -> bool {
        self.functioning() > self.nodes.len() / 2
    }
}

/// This node's view of the cluster, as the protocol loop last published it.
/// Reading it never waits for the loop.
#[derive(Clone)]
pub struct NodeStatus {
    status: Arc<Shared>,
    id: NodeId,
}

impl NodeStatus {
    /// The longest log this node knows to exist (its own or a peer's, from
    /// heartbeats): entries below this slot have been decided.
    pub fn known_decided(&self) -> Slot {
        self.status.known.load(Ordering::SeqCst)
    }

    /// The current leader as this node sees it: the leader of its first
    /// undecided slot, which is where it forwards submissions.  It may be a
    /// node that is not functioning.
    pub fn leader(&self) -> NodeId {
        self.status.leader.load(Ordering::SeqCst)
    }

    /// Whether the application last said it can serve here
    /// ([`NodeHandle::set_serving`]); true until it says otherwise.
    pub fn serves(&self) -> bool {
        self.status.serves.load(Ordering::SeqCst)
    }

    /// Cluster time now, in ms since the Unix epoch: this node's clock, corrected by the
    /// median of how far the cluster's clocks are from it (see [`crate::pure::clock`]). While
    /// no quorum is heard from it keeps the last correction, and before the first it is this
    /// node's own clock, so it always answers, at once. It can step back a little as
    /// corrections change.
    pub fn cluster_ms(&self) -> u64 {
        self.status.cluster_epoch_ms.load(Ordering::SeqCst) + self.status.start.elapsed().as_millis() as u64
    }

    /// Whether agreed time moves on while the cluster is idle ([`Feed::AgreedTime`]): not
    /// with `timing.floor_margin_ms` at 0.
    pub fn agreed_time_while_idle(&self) -> bool {
        self.status.floors
    }

    /// For every node, by id, how long ago this node last received a message
    /// from it (a working peer sends something at least every
    /// `heartbeat_ms`, a heartbeat if nothing else).  `None`: not since
    /// this node started.  This node's own entry is always `Some(0)`.
    pub fn last_heard(&self) -> Vec<Option<Duration>> {
        let now = self.status.start.elapsed();
        self.status
            .heard
            .iter()
            .enumerate()
            .map(|(i, h)| match h.load(Ordering::SeqCst) {
                _ if i == self.id as usize => Some(Duration::ZERO),
                NEVER => None,
                ms => Some(now.saturating_sub(Duration::from_millis(ms))),
            })
            .collect()
    }

    /// A snapshot of all of it, as a [`Status`].
    pub fn snapshot(&self) -> Status {
        let s = &self.status;
        let heard = self.last_heard();
        let stopped = self.stopped();
        let alive = Duration::from_millis(s.alive_ms);
        let read = |v: &[AtomicU64], i: usize| v.get(i).map(|a| a.load(Ordering::SeqCst)).filter(|&x| x != NEVER);
        let nodes = s
            .peers
            .iter()
            .zip(&heard)
            .zip(&stopped)
            .enumerate()
            .map(|(i, ((p, h), &stopped))| PeerStatus {
                id: p.id,
                name: p.name.clone(),
                addr: p.addr,
                last_heard_ms: h.map(|d| d.as_millis() as u64),
                functioning: !stopped && h.is_some_and(|d| d <= alive),
                stopped,
                rtt_us: read(&s.rtt_us, i),
                rtt_min_us: read(&s.rtt_min_us, i),
            })
            .collect();
        Status {
            id: self.id,
            name: s.peers.get(self.id as usize).and_then(|p| p.name.clone()),
            cluster: s.cluster.clone(),
            incarnation: s.inc.load(Ordering::SeqCst),
            uptime_ms: s.start.elapsed().as_millis() as u64,
            leader: self.leader(),
            log_len: s.decided.load(Ordering::SeqCst),
            known_decided: self.known_decided(),
            log_base: s.base.load(Ordering::SeqCst),
            log_hot: s.hot.load(Ordering::SeqCst),
            log_bytes: s.log_bytes.load(Ordering::SeqCst),
            compactions: s.compactions.load(Ordering::SeqCst),
            needs_snapshot: Some(s.needs_snapshot.load(Ordering::SeqCst)).filter(|&x| x != NEVER),
            snapshots_served: s.snapshots_served.load(Ordering::SeqCst),
            snapshots_installed: s.snapshots_installed.load(Ordering::SeqCst),
            snapshot: s.snapshot.lock().expect("snapshot lock").clone(),
            dropped_large: self.dropped_large(),
            alive_ms: s.alive_ms,
            clock_offset_ms: Some(s.clock_offset_ms.load(Ordering::SeqCst)).filter(|&o| o != i64::MIN),
            clock_in_step: crate::pure::clock::in_step(Some(s.clock_offset_ms.load(Ordering::SeqCst)).filter(|&o| o != i64::MIN)),
            digests: *s.verdict.lock().expect("verdict lock"),
            nodes,
            blobs: s.blobs.counts(),
        }
    }

    /// For every node, by id, whether it was heard from within `window`
    /// and hasn't said that it was stopping (this node always counts as functioning).
    pub fn functioning(&self, window: Duration) -> Vec<bool> {
        self.last_heard().into_iter().zip(self.stopped()).map(|(h, stopped)| !stopped && h.is_some_and(|ago| ago <= window)).collect()
    }

    /// For every node, by id, whether it has said that it was stopping ([`PeerStatus::stopped`]).
    fn stopped(&self) -> Vec<bool> {
        self.status.stopped.iter().map(|s| s.load(Ordering::SeqCst)).collect()
    }

    /// Large frames dropped so far because a peer's TCP queue was full
    /// (the peer was unreachable or slow), as UDP would drop small ones.
    pub fn dropped_large(&self) -> u64 {
        self.status.dropped_large.load(Ordering::SeqCst)
    }

    /// For every node, by id, whether it holds generation `generation` (or
    /// a newer one) of this node's TXT records, so that its DNS serves them
    /// (this node always does).
    pub fn txt_acked(&self, generation: u64) -> Vec<bool> {
        self.status.txt_acked.iter().map(|g| g.load(Ordering::SeqCst) >= generation).collect()
    }

    /// The TXT records this node's DNS serves now (its own and its peers'),
    /// as (name, value), names lower-cased without a trailing dot.
    pub fn txt_records(&self) -> Vec<(String, String)> {
        let now = self.status.start.elapsed().as_millis() as u64;
        let live = self.status.txt.read().expect("txt lock");
        live.iter().filter(|r| r.expires > now).map(|r| (r.name.clone(), r.value.clone())).collect()
    }
}

/// Starts a node with the given configuration (missing fields take defaults).
pub fn spawn(cfg: NodeConfig) -> io::Result<NodeHandle> {
    let cfg = cfg.normalise().map_err(io::Error::other)?;
    let addr = cfg.addr();
    let data_dir = cfg.data_dir.clone().expect("normalise sets data_dir");
    // Before anything is opened, so a missing secret file changes nothing.
    let secret = cfg.secret_bytes().map_err(io::Error::other)?;
    // DNS sockets first: a failure to bind them (port 53 needs privilege)
    // then starts nothing, not even a new incarnation.
    #[cfg(feature = "dns")]
    let dns = match &cfg.dns {
        Some(d) => {
            let zone = d.zone(&cfg.peers, cfg.id).map_err(io::Error::other)?;
            Some((crate::dns::server::bind(&d.listen)?, zone, Duration::from_millis(d.alive_ms.expect("normalise sets alive_ms"))))
        }
        None => None,
    };
    let (storage, rec) = Storage::open(&data_dir, cfg.fsync, cfg.compaction.segment_bytes)?;
    // The items the log names: those below its base, and those it holds.
    // (Below the hot window, the checkpoint at its start names them.)
    let named: Vec<Item> = rec.log.hot_base().items.iter().cloned().chain(rec.log.held().iter().flat_map(|e| e.items().copied())).collect();
    let blobs = Blobs::open(&data_dir, cfg.fsync, &named, &cfg.blobs)?;
    crate::pure::learner::check_dups(&rec.log)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", data_dir.join("log").display())))?;

    let udp = UdpSocket::bind(addr)?;
    udp.set_nonblocking(true)?;
    let listener = TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    let clients = match cfg.client_port {
        Some(port) => bind_clients(port)?,
        None => Vec::new(),
    };
    let client_addrs = clients.iter().map(TcpListener::local_addr).collect::<io::Result<Vec<_>>>()?;
    // Library callers wake the loop by sending a datagram to this socket.
    let wake = UdpSocket::bind((IpAddr::from([127, 0, 0, 1]), 0))?;
    wake.set_nonblocking(true)?;
    let waker = UdpSocket::bind((IpAddr::from([127, 0, 0, 1]), 0))?;
    waker.connect(wake.local_addr()?)?;

    let (tx, rx) = mpsc::channel();
    // The loop's clock starts here; the link's round-trip timestamps add the
    // wall-clock time, so that their clock carries on across restarts.
    let start = Instant::now();
    let epoch_us = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64);
    let link = Link::new(LinkParams {
        me: cfg.id,
        inc: rec.incarnation,
        cluster: &cfg.cluster,
        secret: &secret,
        encrypt: cfg.encrypt,
        addrs: cfg.peers.iter().map(|p| p.addr).collect(),
        udp_limit: cfg.udp_limit,
        entropy: Box::new(OsEntropy),
        epoch_us,
    });

    // Connections to peers leave from this node's own address, which peers
    // check frames against: not the host's default, which differs on a
    // host with several addresses (a demo's loopback addresses, a
    // multi-homed server).
    let own_ip = cfg.peers.get(cfg.id as usize).map(|p| p.addr.ip());
    let senders: Vec<Option<SyncSender<Queued>>> = cfg
        .peers
        .iter()
        .map(|p| {
            if p.id == cfg.id {
                return None;
            }
            let (stx, srx) = mpsc::sync_channel(OUTBOUND_QUEUE);
            let (from, to) = (own_ip, p.addr);
            std::thread::spawn(move || sender_loop(from, to, srx));
            Some(stx)
        })
        .collect();
    let bulk_senders: Vec<Option<SyncSender<Queued>>> = cfg
        .peers
        .iter()
        .map(|p| {
            if p.id == cfg.id {
                return None;
            }
            let (stx, srx) = mpsc::sync_channel(BULK_QUEUE);
            let (from, to) = (own_ip, p.addr);
            std::thread::spawn(move || sender_loop(from, to, srx));
            Some(stx)
        })
        .collect();

    let id = cfg.id;
    let never = || cfg.peers.iter().map(|_| AtomicU64::new(NEVER)).collect();
    let status = Arc::new(Shared {
        start,
        heard: never(),
        stopped: cfg.peers.iter().map(|_| AtomicBool::new(false)).collect(),
        rtt_us: never(),
        rtt_min_us: never(),
        serves: AtomicBool::new(true),
        leader: AtomicU16::new(0),
        dropped_large: AtomicU64::new(0),
        known: AtomicU64::new(rec.log.len()),
        decided: AtomicU64::new(rec.log.len()),
        base: AtomicU64::new(rec.log.first()),
        hot: AtomicU64::new(rec.log.hot()),
        log_bytes: AtomicU64::new(storage.log_bytes()),
        compactions: AtomicU64::new(0),
        needs_snapshot: AtomicU64::new(NEVER),
        agreed_through: AtomicU64::new(NEVER),
        snapshots_served: AtomicU64::new(0),
        snapshots_installed: AtomicU64::new(0),
        snapshot: Mutex::new(SnapshotStatus::default()),
        clock_offset_ms: AtomicI64::new(i64::MIN),
        cluster_epoch_ms: AtomicU64::new(epoch_us / 1000),
        floors: cfg.timing.floor_margin_ms > 0,
        inc: AtomicU32::new(0),
        cluster: cfg.cluster.clone(),
        peers: cfg.peers.clone(),
        alive_ms: alive_ms(&cfg),
        txt: RwLock::new(Vec::new()),
        #[cfg(feature = "dns")]
        records: RwLock::default(),
        txt_acked: cfg.peers.iter().map(|_| AtomicU64::new(0)).collect(),
        blobs: blobs.clone(),
        verdict: Mutex::new(Verdict::Agree),
    });
    let status_loop = status.clone();
    #[cfg(feature = "dns")]
    let dns = match dns {
        Some((bound, zone, window)) => {
            let apex = zone.apex().to_string();
            let reader = NodeStatus { status: status.clone(), id };
            let view = move || crate::pure::dns::zone::View {
                functioning: reader.functioning(window),
                // The path's own delay, without queueing: the nearest by distance.
                rtt_us: reader.status.rtt_min_us.iter().map(|a| Some(a.load(Ordering::SeqCst)).filter(|&x| x != NEVER)).collect(),
                serves: reader.status.serves.load(Ordering::SeqCst),
                leader: reader.leader(),
                records: reader.status.records.read().expect("records lock").clone(),
                txt: reader.txt_records().into_iter().filter_map(|(n, v)| Some((crate::pure::dns::wire::Name::parse(&n).ok()?, v))).collect(),
            };
            let server = bound.serve(zone, view)?;
            if !cfg.quiet {
                let addrs: Vec<String> = server.addrs().iter().map(|a| a.to_string()).collect();
                println!("[{}] serving DNS for {apex} on {}", cfg.tag(), addrs.join(", "));
            }
            Some(server)
        }
        None => None,
    };
    let clients_note = match client_addrs.as_slice() {
        [] => String::new(),
        a => format!(" (clients on {})", a.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(" and ")),
    };
    let max_bytes = cfg.blobs.max_bytes;
    let snapshots = Snapshots::open(&data_dir, cfg.fsync, Duration::from_secs(cfg.compaction.snapshot_keep_minutes.saturating_mul(60)), rec.incarnation)?;
    let blobs_loop = blobs.clone();
    let live_source: crate::blobs::LiveSource = Arc::new(Mutex::new(None));
    let sweeper = crate::blobs::Sweeper::spawn(blobs.clone(), live_source.clone(), Duration::from_secs(cfg.blobs.orphan_grace_minutes.saturating_mul(60)))?;
    let thread = std::thread::spawn(move || {
        let mut core = NodeCore::new(cfg.core_params(), rec.incarnation, rec.log, rec.recorder, rec.led, 0);
        if cfg.timing.floor_margin_ms > 0 {
            core.enable_floors(cfg.timing.floor_margin_ms, rec.promises);
        }
        let fetch_policy = FetchPolicy { me: cfg.id, n: cfg.peers.len(), patience_ms: FETCH_PATIENCE_MS };
        let digests = Digests::new(cfg.id, cfg.peers.len());
        let mut node = Loop {
            cfg,
            core,
            storage,
            udp,
            listener,
            clients,
            wake,
            senders,
            bulk_senders,
            blobs: blobs_loop,
            uploads: BTreeMap::new(),
            fetching: BTreeMap::new(),
            fetch_policy,
            next_bulk: Instant::now(),
            next_expire: Instant::now() + EXPIRE_EVERY,
            link,
            start,
            conns: BTreeMap::new(),
            next_conn: 0,
            waiting: BTreeMap::new(),
            reads: BTreeMap::new(),
            subscribers: Vec::new(),
            digests,
            status: status_loop,
            txt_version: None,
            snapshots,
            live_source,
            sweeper,
            items_tracked: false,
            silent: false,
        };
        node.publish();
        if !node.cfg.quiet {
            println!(
                "{} started incarnation {} on {}{clients_note} with {} log entries{}",
                node.tag(),
                rec.incarnation,
                addr,
                node.core.log().len(),
                if node.cfg.encrypt { ", encrypting peer frames" } else { "" }
            );
        }
        // However it ends, this node votes for nothing more, so the others needn't wait to notice.
        let ended = node.run(rx);
        if !node.silent {
            node.say_goodbye();
        }
        ended
    });
    Ok(NodeHandle {
        tx,
        wake: waker,
        status,
        blobs,
        inc: rec.incarnation,
        next_upload: Arc::new(AtomicU32::new(0)),
        max_bytes,
        thread: Some(thread),
        addr,
        client_addrs,
        id,
        #[cfg(feature = "dns")]
        dns,
    })
}

/// The client listeners: 127.0.0.1 and, where the host has IPv6, ::1.
/// Binding to loopback means the kernel refuses connections from elsewhere.
fn bind_clients(port: u16) -> io::Result<Vec<TcpListener>> {
    let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .map_err(|e| io::Error::new(e.kind(), format!("client port 127.0.0.1:{port}: {e}")))?;
    // With port 0, use the same (ephemeral) port for both.
    let port = v4.local_addr()?.port();
    let mut out = vec![v4];
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(v6) => out.push(v6),
        // No IPv6 on this host (EAFNOSUPPORT is 97 on Linux).
        Err(e) if e.kind() == io::ErrorKind::AddrNotAvailable || e.raw_os_error() == Some(97) => {}
        Err(e) => return Err(io::Error::new(e.kind(), format!("client port [::1]:{port}: {e}"))),
    }
    for l in &out {
        l.set_nonblocking(true)?;
    }
    Ok(out)
}

/// A frame for a peer's TCP connection, with the small one that goes before
/// it on a new connection if it is large ([`Link::opener`]).
struct Queued {
    opener: Option<Vec<u8>>,
    frame: Vec<u8>,
}

/// A TCP connection to `to`, from address `from` (any port) when it is a
/// specific address of the same family.
fn connect_from(from: Option<IpAddr>, to: SocketAddr) -> io::Result<TcpStream> {
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    let s = Socket::new(Domain::for_address(to), Type::STREAM, Some(Protocol::TCP))?;
    if let Some(ip) = from.filter(|ip| !ip.is_unspecified() && ip.is_ipv4() == to.is_ipv4()) {
        s.bind(&SockAddr::from(SocketAddr::new(ip, 0)))?;
    }
    s.connect_timeout(&SockAddr::from(to), CONNECT_TIMEOUT)?;
    Ok(s.into())
}

/// Keeps one connection to a peer and writes every queued frame to it.
fn sender_loop(from: Option<IpAddr>, to: SocketAddr, rx: Receiver<Queued>) {
    let mut conn: Option<TcpStream> = None;
    for Queued { opener, frame } in rx {
        for _attempt in 0..2 {
            if conn.is_none() {
                conn = connect_from(from, to).ok().and_then(|s| {
                    s.set_nodelay(true).ok()?;
                    s.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
                    Some(s)
                });
                if let (Some(s), Some(first)) = (conn.as_mut(), &opener)
                    && write_frame(s, first).is_err()
                {
                    conn = None;
                }
            }
            let Some(s) = conn.as_mut() else { break }; // unreachable: the frame is lost, like a datagram
            if write_frame(s, &frame).is_ok() {
                break;
            }
            conn = None; // broken: reconnect once, then give the frame up
        }
    }
}

/// The node's side of an application's applier, for another thread:
/// publishes state digests and reads what they say (see
/// [`crate::pure::digest`]; [`NodeHandle::publish_digest`] and
/// [`NodeHandle::digest_verdict`]), and compacts the log and installs
/// snapshots ([`NodeHandle::compact_log`] and the others of that name).
#[derive(Clone)]
pub struct DigestHandle {
    tx: Sender<Event>,
    wake: Arc<UdpSocket>,
    status: Arc<Shared>,
}

impl DigestHandle {
    /// The application's state digest after applying `slots` slots.
    pub fn publish(&self, slots: Slot, digest: u64) {
        if self.tx.send(Event::Digest((slots, digest))).is_ok() {
            let _ = self.wake.send(&[1]);
        }
    }

    /// What the state digests say.
    pub fn verdict(&self) -> Verdict {
        *self.status.verdict.lock().expect("verdict lock")
    }

    fn send(&self, ev: Event) -> bool {
        let ok = self.tx.send(ev).is_ok();
        let _ = self.wake.send(&[1]);
        ok
    }

    /// The bytes of log on disk (every retained segment), as [`Status::log_bytes`].
    pub fn log_bytes(&self) -> u64 {
        self.status.log_bytes.load(Ordering::SeqCst)
    }

    /// As [`NodeHandle::digest_agreed_through`].
    pub fn agreed_through(&self) -> Option<Slot> {
        Some(self.status.agreed_through.load(Ordering::SeqCst)).filter(|&s| s != NEVER)
    }

    /// As [`NodeHandle::compact_log`].
    pub fn compact_log(&self, upto: Slot) -> io::Result<Option<Slot>> {
        let (reply, rx) = mpsc::channel();
        if !self.send(Event::CompactLog { upto, reply }) {
            return Err(io::Error::other("node has stopped"));
        }
        rx.recv().unwrap_or_else(|_| Err(io::Error::other("node has stopped")))
    }

    /// As [`NodeHandle::request_snapshot`].
    pub fn request_snapshot(&self) {
        self.send(Event::RequestSnapshot);
    }

    /// As [`NodeHandle::snapshot_installed`].
    pub fn snapshot_installed(&self, slot: Slot) -> io::Result<()> {
        let (reply, rx) = mpsc::channel();
        if !self.send(Event::SnapshotInstalled { slot, reply }) {
            return Err(io::Error::other("node has stopped"));
        }
        rx.recv().unwrap_or_else(|_| Err(io::Error::other("node has stopped")))
    }
}

/// An upload to this node (see [`NodeHandle::receive`]): written as it
/// arrives, forwarded to every peer a piece at a time, and finished once a
/// quorum holds it.  Dropped unfinished, it is abandoned everywhere.
pub struct Incoming {
    id: u64,
    me: NodeId,
    file: File,
    hasher: Option<PieceHasher>,
    /// The current piece, until it is full.
    piece: Vec<u8>,
    next: u32,
    tx: Sender<Event>,
    wake: UdpSocket,
    blobs: Blobs,
    max: u64,
    done: bool,
}

impl Incoming {
    fn send(&self, ev: Event) {
        let _ = self.tx.send(ev);
        let _ = self.wake.send(&[1]);
    }

    /// Bytes written so far.
    pub fn len(&self) -> u64 {
        self.hasher.as_ref().map_or(0, PieceHasher::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Writes the next bytes.  Fails past `blobs.max_bytes`, or once
    /// the upload has been abandoned.
    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        if self.blobs.part_dead(self.me, self.id) {
            return Err(io::Error::other("the upload was abandoned"));
        }
        if self.len() + data.len() as u64 > self.max {
            return Err(io::Error::other(format!("the file is larger than the {}-byte limit", self.max)));
        }
        self.file.write_all(data)?;
        self.hasher.as_mut().expect("until finished").update(data);
        self.piece.extend_from_slice(data);
        while self.piece.len() >= PIECE {
            let rest = self.piece.split_off(PIECE);
            let full = std::mem::replace(&mut self.piece, rest);
            self.send(Event::BulkPiece { id: self.id, index: self.next, data: full });
            self.next += 1;
        }
        Ok(())
    }

    /// The upload is complete: holds it here, and waits (up to `timeout`)
    /// for a quorum to hold it.  Returns its commitment and length, to put
    /// in an [`Item`] (made by [`Item::new`]), with the fact naming it.
    pub fn finish(mut self, timeout: Duration) -> io::Result<(Commitment, u64)> {
        if !self.piece.is_empty() {
            let last = std::mem::take(&mut self.piece);
            self.send(Event::BulkPiece { id: self.id, index: self.next, data: last });
        }
        self.file.flush()?;
        let manifest = self.hasher.take().expect("once").finish();
        let len = manifest.len;
        let c = self.blobs.own_finished(self.me, self.id, &manifest)?;
        let (reply, rx) = mpsc::channel();
        self.done = true;
        self.send(Event::BulkFinish { id: self.id, c, manifest, reply });
        match rx.recv_timeout(timeout) {
            Ok(Ok(())) => Ok((c, len)),
            Ok(Err(why)) => Err(io::Error::other(why)),
            Err(_) => {
                self.send(Event::BulkAbort { id: self.id });
                Err(io::Error::other("a quorum of nodes did not hold the file in time"))
            }
        }
    }

    /// Abandons the upload, here and on every peer.
    pub fn abort(mut self) {
        self.abandon();
    }

    fn abandon(&mut self) {
        if !self.done {
            self.done = true;
            self.blobs.part_abort(self.me, self.id);
            self.send(Event::BulkAbort { id: self.id });
        }
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        self.abandon();
    }
}

/// One of this node's uploads, as its peers acknowledge it.
struct Upload {
    sending: Sending,
    /// The caller of [`Incoming::finish`], until answered.
    reply: Option<Sender<Result<(), String>>>,
    /// When it was blobs (ms on the loop's clock).
    finished_at: u64,
}

/// A log subscription: a cursor into the (in-memory) log.
struct Subscriber {
    tx: SyncSender<Feed>,
    /// The next slot to send.
    next: Slot,
    /// The last agreed time sent.
    agreed_time: u64,
    /// Told that its next slot was compacted away.
    told_compacted: bool,
    /// The slot of the last snapshot offered to it.
    offered: Option<Slot>,
}

/// Someone waiting for a command to be committed.
enum Waiter {
    Chan(Sender<SubmitResult>),
    Conn { id: usize, deadline: Instant },
}

/// An inbound TCP connection: a peer's persistent one, or a client's.
struct Conn {
    stream: TcpStream,
    ip: IpAddr,
    /// Accepted by a client listener (otherwise by the peer listener).
    client: bool,
    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
    /// A client request is outstanding; further frames wait.
    busy: bool,
    /// Close once `outbuf` has been written.
    closing: bool,
    opened: Instant,
    /// A valid peer frame has arrived on it.
    valid: bool,
}

struct Loop {
    cfg: NodeConfig,
    core: NodeCore,
    storage: Storage,
    udp: UdpSocket,
    listener: TcpListener,
    clients: Vec<TcpListener>,
    wake: UdpSocket,
    senders: Vec<Option<SyncSender<Queued>>>,
    /// Per peer, the bulk stream's sender (files).
    bulk_senders: Vec<Option<SyncSender<Queued>>>,
    blobs: Blobs,
    /// This node's uploads, by id.
    uploads: BTreeMap<u64, Upload>,
    /// Missing items being fetched.
    fetching: BTreeMap<Commitment, Fetching>,
    fetch_policy: FetchPolicy,
    next_bulk: Instant,
    next_expire: Instant,
    link: Link,
    start: Instant,
    conns: BTreeMap<usize, Conn>,
    next_conn: usize,
    waiting: BTreeMap<CmdId, Vec<Waiter>>,
    /// Library callers waiting for a read index, by nonce.
    reads: BTreeMap<u64, Sender<Result<Slot, String>>>,
    subscribers: Vec<Subscriber>,
    /// This node's state digests, and its peers'.
    digests: Digests,
    status: Arc<Shared>,
    /// The TXT records' version last published (`None`: never).
    txt_version: Option<u64>,
    /// Snapshots served to peers, and one being received.
    snapshots: Snapshots,
    /// The application's source, shared with the blobs' sweep.
    live_source: crate::blobs::LiveSource,
    /// The background sweep of blobs (stopped with the loop).
    sweeper: crate::blobs::Sweeper,
    /// Whether the application tracks its live blobs: then bases and
    /// checkpoints list none.
    items_tracked: bool,
    /// It ends without a goodbye.
    silent: bool,
}

/// The time, in ms since the Unix epoch: effective times are cluster time,
/// which the node's clock is within a minute of.
fn unix_ms() -> u64 {
    SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// What a base leaves out of its items: all of them once the application
/// tracks its live items itself.
fn left_out(tracked: bool) -> impl Fn(&Commitment) -> bool {
    move |_| tracked
}

impl Loop {
    /// How old the open log segment may grow before it's closed.
    fn segment_max_ms(&self) -> u64 {
        self.cfg.compaction.segment_max_minutes.saturating_mul(60_000)
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// The link's clock: the same, in µs.
    fn now_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    fn tag(&self) -> String {
        format!("[{} {:>8.3}s]", self.cfg.tag(), self.start.elapsed().as_secs_f64())
    }

    fn run(&mut self, rx: Receiver<Event>) -> io::Result<()> {
        let tick = Duration::from_millis(self.cfg.timing.tick_ms);
        let mut next_tick = Instant::now();
        let mut buf = vec![0u8; 65536];
        loop {
            // Wait for any socket, or the next tick.
            let mut fds = vec![
                PollFd::new(self.udp.as_raw_fd(), POLLIN),
                PollFd::new(self.wake.as_raw_fd(), POLLIN),
                PollFd::new(self.listener.as_raw_fd(), POLLIN),
            ];
            fds.extend(self.clients.iter().map(|l| PollFd::new(l.as_raw_fd(), POLLIN)));
            let first_conn = fds.len();
            let ids: Vec<usize> = self.conns.keys().copied().collect();
            for id in &ids {
                let c = &self.conns[id];
                fds.push(PollFd::new(c.stream.as_raw_fd(), if c.outbuf.is_empty() { POLLIN } else { POLLIN | POLLOUT }));
            }
            // poll's timeout is in whole milliseconds; round up, as rounding
            // down makes the last fraction of every tick a busy loop.
            let wait = next_tick.saturating_duration_since(Instant::now());
            poll::wait(&mut fds, wait.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32)?;

            let mut outs = Vec::new();
            // The system clock, in case it was set (ntpd correcting it, say).
            if let Ok(wall) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) {
                self.link.set_wall(self.now_us(), wall.as_micros() as u64);
            }
            // The core stamps proposals with cluster time, and proposes
            // nothing while this node's clock is out of step with it.
            self.core.set_clock(self.link.epoch_ms(), self.link.clock_offset_ms(self.now_us()));

            // Datagrams from peers.
            if fds[0].readable() {
                for _ in 0..BATCH {
                    match self.udp.recv_from(&mut buf) {
                        Ok((n, src)) => {
                            let inbound = self.link.accept(self.now_us(), src.ip(), Some(src.port()), &buf[..n]);
                            self.inbound(inbound, &mut outs);
                        }
                        Err(_) => break,
                    }
                }
            }
            // Library callers.
            if fds[1].readable() {
                while self.wake.recv(&mut buf).is_ok() {}
            }
            let mut events = 0;
            while events < BATCH
                && let Ok(ev) = rx.try_recv()
            {
                events += 1;
                match ev {
                    Event::Shutdown => {
                        self.execute(std::mem::take(&mut outs))?;
                        return self.storage.flush();
                    }
                    Event::Crash => {
                        self.silent = true;
                        return Ok(());
                    }
                    Event::Submit { text, key, reply } => {
                        let (submitted, o) = self.core.submit(self.now(), text, key);
                        self.waiter(submitted, reply);
                        outs.extend(o);
                    }
                    Event::SubmitWith { text, key, items, reply } => {
                        let (submitted, o) = self.core.submit_with(self.now(), text, key, items);
                        self.waiter(submitted, reply);
                        outs.extend(o);
                    }
                    Event::GetLog(reply) => {
                        // The cold slots from disk, then those held.
                        let log = self.core.log();
                        let mut all: Vec<Entry> = match self.storage.read_cold(log.first(), log.hot(), u64::MAX) {
                            Ok(cold) => cold.into_iter().map(|c| c.entry).collect(),
                            Err(e) => {
                                eprintln!("{} reading the log's cold slots: {e}", self.tag());
                                Vec::new()
                            }
                        };
                        all.extend(log.held().iter().cloned());
                        let _ = reply.send(all);
                    }
                    Event::CompactLog { upto, reply } => {
                        self.execute(std::mem::take(&mut outs))?;
                        let _ = reply.send(self.compact_log(upto));
                    }
                    Event::Subscribe { from, tx } => self.subscribers.push(Subscriber { tx, next: from, agreed_time: 0, told_compacted: false, offered: None }),
                    Event::ServeSnapshots(source) => {
                        if source.tracks_items() {
                            self.blobs.forget_named();
                            self.items_tracked = true;
                        }
                        *self.live_source.lock().expect("source lock") = Some(source.clone());
                        self.snapshots.source = Some(source);
                    }
                    Event::RequestSnapshot => {
                        let first = self.core.log().first();
                        self.want_snapshot(first);
                    }
                    Event::SweepBlobs => self.sweeper.again(),
                    Event::SnapshotInstalled { slot, reply } => {
                        self.execute(std::mem::take(&mut outs))?;
                        let _ = reply.send(self.install_snapshot(slot));
                    }
                    Event::Digest(d) => {
                        self.digests.publish(d);
                        self.link.set_digests(self.digests.recent());
                        self.judge_digests();
                    }
                    Event::ReadIndex(reply) => {
                        let (nonce, o) = self.core.read_index(self.now());
                        self.reads.insert(nonce, reply);
                        outs.extend(o);
                    }
                    Event::SetTxt { records, reply } => {
                        let (generation, o) = self.core.set_txt(self.now(), records);
                        let _ = reply.send(generation);
                        outs.extend(o);
                    }
                    Event::BulkBegin { id } => {
                        let sending = Sending::new(id, self.cfg.id, self.cfg.peers.len());
                        for to in sending.peers().collect::<Vec<_>>() {
                            self.send_bulk(to, Bulk::Begin { id });
                        }
                        self.uploads.insert(id, Upload { sending, reply: None, finished_at: 0 });
                    }
                    Event::BulkPiece { id, index, data } => {
                        if let Some(up) = self.uploads.get(&id) {
                            for to in up.sending.peers().collect::<Vec<_>>() {
                                self.send_bulk(to, Bulk::Piece { id, index, data: data.clone() });
                            }
                        }
                    }
                    Event::BulkFinish { id, c, manifest, reply } => {
                        let now = self.now();
                        if let Some(up) = self.uploads.get_mut(&id) {
                            up.sending.finished = Some((c, manifest.clone()));
                            up.sending.retry_at = now + REFINISH_MS;
                            up.reply = Some(reply);
                            up.finished_at = now;
                            let bytes = manifest.bytes();
                            for to in up.sending.peers().collect::<Vec<_>>() {
                                self.send_bulk(to, Bulk::Finish { id, manifest: bytes.clone() });
                            }
                            self.check_upload(id);
                        } else {
                            let _ = reply.send(Err("the upload was abandoned".into()));
                        }
                    }
                    Event::BulkAbort { id } => {
                        if let Some(up) = self.uploads.remove(&id) {
                            for to in up.sending.peers().collect::<Vec<_>>() {
                                self.send_bulk(to, Bulk::Abort { id });
                            }
                        }
                    }
                }
            }
            // New connections: peers', then clients'.
            if fds[2].readable() {
                self.accept_conns(None);
            }
            for k in 0..self.clients.len() {
                if fds[3 + k].readable() {
                    self.accept_conns(Some(k));
                }
            }
            // Existing connections.
            for (k, id) in ids.iter().enumerate() {
                let fd = fds[first_conn + k];
                if fd.writable() {
                    self.write_conn(*id);
                }
                if fd.readable() {
                    self.read_conn(*id, &mut buf, &mut outs);
                }
            }
            if Instant::now() >= next_tick {
                outs.extend(self.core.on_tick(self.now()));
                let handshakes = self.link.tick(self.now_us());
                self.transmit(handshakes);
                next_tick += tick;
                if next_tick < Instant::now() {
                    next_tick = Instant::now() + tick;
                }
                self.expire_clients();
                self.close_strangers();
            }
            if Instant::now() >= self.next_bulk {
                self.next_bulk = Instant::now() + BULK_TICK;
                self.bulk_tick();
            }
            self.execute(std::mem::take(&mut outs))?;
            for note in self.link.take_notes() {
                if !self.cfg.quiet {
                    println!("{} {note}", self.tag());
                }
            }
            self.feed_subscribers();
            self.conns.retain(|_, c| !(c.closing && c.outbuf.is_empty()));
        }
    }

    /// Remembers who waits for a submission, or answers at once.
    fn waiter(&mut self, submitted: Submitted, reply: Sender<SubmitResult>) {
        match submitted {
            Submitted::New(id) | Submitted::Pending(id) => self.waiting.entry(id).or_default().push(Waiter::Chan(reply)),
            Submitted::Decided(k) => {
                let _ = reply.send(Ok((k.slot, k.id)));
            }
            Submitted::Refused(why) => {
                let _ = reply.send(Err(why));
            }
        }
    }

    /// Sends a bulk message (files) to `to`, on its own stream.
    fn send_bulk(&mut self, to: NodeId, b: Bulk) {
        if let Some(out) = self.link.send_bulk(self.now_us(), to, &Msg::Bulk(b)) {
            self.transmit(vec![out]);
        }
    }

    /// Answers [`Incoming::finish`] once a quorum holds the upload, or no
    /// quorum can.
    fn check_upload(&mut self, id: u64) {
        let Some(up) = self.uploads.get_mut(&id) else { return };
        match up.sending.step() {
            SendStep::Wait => {}
            SendStep::Quorum => {
                if let Some(reply) = up.reply.take() {
                    let _ = reply.send(Ok(()));
                }
            }
            SendStep::Impossible(why) => {
                if let Some(reply) = up.reply.take() {
                    let _ = reply.send(Err(format!("too few nodes can hold the file: {}", why.join("; "))));
                }
                let up = self.uploads.remove(&id).expect("present");
                for to in up.sending.peers().collect::<Vec<_>>() {
                    self.send_bulk(to, Bulk::Abort { id });
                }
            }
        }
    }

    /// A bulk message from a peer.
    fn on_bulk(&mut self, from: NodeId, b: Bulk) {
        match b {
            Bulk::SnapshotWanted { .. } | Bulk::SnapshotOffer { .. } | Bulk::SnapshotHashes { .. } | Bulk::SnapshotGet { .. } | Bulk::SnapshotChunk { .. } | Bulk::NoSnapshot { .. } => {
                self.on_snapshot_bulk(from, b)
            }
            Bulk::Begin { id } => {
                if let Err(reason) = self.blobs.part_begin(from, id) {
                    self.send_bulk(from, Bulk::Refused { id, reason });
                }
            }
            Bulk::Piece { id, index, data } => {
                if let Err(reason) = self.blobs.part_piece(from, id, index, &data) {
                    self.send_bulk(from, Bulk::Refused { id, reason });
                }
            }
            Bulk::Finish { id, manifest } => {
                let reply = match Manifest::from_bytes(&manifest) {
                    None => Bulk::Refused { id, reason: "not a manifest".into() },
                    Some(m) => match self.blobs.part_finish(from, id, &m) {
                        FinishReply::Held(c) => Bulk::Held { id, c },
                        FinishReply::Want { pieces, restart } => Bulk::Want { id, pieces, restart },
                        FinishReply::Refused(reason) => Bulk::Refused { id, reason },
                    },
                };
                self.send_bulk(from, reply);
            }
            Bulk::Held { id, c } => {
                if let Some(up) = self.uploads.get_mut(&id) {
                    up.sending.on_held(from, &c);
                    self.check_upload(id);
                }
            }
            Bulk::Want { id, pieces, restart } => {
                let Some(up) = self.uploads.get(&id) else { return };
                let Some((c, manifest)) = up.sending.finished.clone() else { return };
                if restart {
                    self.send_bulk(from, Bulk::Begin { id });
                }
                for index in pieces {
                    if let Ok(Some((_, data))) = self.blobs.piece(&c, index) {
                        self.send_bulk(from, Bulk::Piece { id, index, data });
                    }
                }
                self.send_bulk(from, Bulk::Finish { id, manifest: manifest.bytes() });
            }
            Bulk::Refused { id, reason } => {
                if let Some(up) = self.uploads.get_mut(&id) {
                    up.sending.on_refused(from, reason);
                    self.check_upload(id);
                }
            }
            Bulk::Abort { id } => self.blobs.part_abort(from, id),
            Bulk::Wanted { c, from: first } => {
                let Some(n) = self.blobs.piece_count(&c) else {
                    return self.send_bulk(from, Bulk::NoItem { c });
                };
                let end = (n as u32).min(first.saturating_add(PIECES_PER_ANSWER));
                for index in first..end {
                    match self.blobs.piece(&c, index) {
                        Ok(Some((m, data))) => self.send_bulk(from, Bulk::ItemPiece { c, manifest: m.bytes(), index, data }),
                        _ => return self.send_bulk(from, Bulk::NoItem { c }),
                    }
                }
            }
            Bulk::ItemPiece { c, manifest, index, data } => {
                let now = self.now();
                let Some(f) = self.fetching.get_mut(&c) else { return };
                if f.peer != from {
                    return;
                }
                if let Some(last) = self.fetch_policy.accept(f, &c, &manifest, index, &data, now) {
                    let m = f.manifest.clone().expect("accepted");
                    let done = self.blobs.fetched(&c, &m, index, &data, last);
                    if last && done.is_ok() {
                        self.fetching.remove(&c);
                        self.fetch_missing();
                    } else if last || done.is_err() {
                        // Not at once, or a disk that fails would be tried without a pause.
                        self.fetching.remove(&c);
                    } else if f.next.is_multiple_of(PIECES_PER_ANSWER) {
                        let next = f.next;
                        self.send_bulk(from, Bulk::Wanted { c, from: next });
                    }
                }
            }
            Bulk::NoItem { c } => {
                let now = self.now();
                if let Some(f) = self.fetching.get_mut(&c) {
                    // Ask the next peer at the next bulk tick, but not each time that another item arrives.
                    f.until = now + BULK_TICK.as_millis() as u64 / 2;
                }
            }
        }
    }

    /// The bulk stream's housekeeping: finishes sent again to peers that have
    /// not answered, missing items fetched, old uploads expired.
    fn bulk_tick(&mut self) {
        let now = self.now();
        let ids: Vec<u64> = self.uploads.keys().copied().collect();
        for id in ids {
            let up = &self.uploads[&id];
            let Some((_, manifest)) = up.sending.finished.clone() else { continue };
            let unanswered = up.sending.unanswered();
            if unanswered.is_empty() || now.saturating_sub(up.finished_at) > FINISH_KEEP_MS {
                // Answered by all (or long enough): what's left fetches it.
                if up.reply.is_none() {
                    self.uploads.remove(&id);
                }
                continue;
            }
            if up.sending.retry_at <= now {
                for to in unanswered {
                    self.send_bulk(to, Bulk::Finish { id, manifest: manifest.bytes() });
                }
                self.uploads.get_mut(&id).expect("present").sending.retry_at = now + REFINISH_MS;
            }
        }
        self.fetch_missing();
        if Instant::now() >= self.next_expire {
            self.next_expire = Instant::now() + EXPIRE_EVERY;
            let _ = self.blobs.expire();
        }
        self.snapshot_tick();
    }

    /// Asks for missing items, a few at once: at each bulk tick, and whenever one has arrived.
    /// Only peers that are up are asked, and one that goes is given up at once.
    fn fetch_missing(&mut self) {
        let now = self.now();
        let blobs = &self.blobs;
        self.fetching.retain(|c, _| blobs.is_missing(c));
        for c in blobs.some_missing(FETCHES.saturating_sub(self.fetching.len()), |c| self.fetching.contains_key(c)) {
            self.fetching.insert(c, Fetching { peer: self.fetch_policy.me, until: 0, next: 0, manifest: None });
        }
        let alive_ms = self.status.alive_ms;
        let up: Vec<bool> = (0..)
            .zip(self.core.last_heard())
            .map(|(id, heard)| !self.link.has_gone(id) && heard.is_some_and(|t| now.saturating_sub(t) <= alive_ms))
            .collect();
        let is_up = |id: NodeId| up.get(id as usize).is_some_and(|&u| u);
        let mut wanted = Vec::new();
        for (c, f) in &mut self.fetching {
            if f.until > now && is_up(f.peer) {
                continue;
            }
            // With nobody to ask, the next tick looks again.
            let Some(peer) = self.fetch_policy.next_peer_up(Some(f.peer), is_up) else { continue };
            f.peer = peer;
            f.until = now + self.fetch_policy.patience_ms;
            wanted.push((peer, Bulk::Wanted { c: *c, from: f.next }));
        }
        for (peer, b) in wanted {
            self.send_bulk(peer, b);
        }
    }

    /// This node wants a snapshot at or after `from` (asked for at the
    /// next bulk tick).
    fn want_snapshot(&mut self, from: Slot) {
        match &mut self.snapshots.want {
            Some(w) => w.from = w.from.max(from),
            None => self.snapshots.want = Some(Want { from, peer: None, until: 0 }),
        }
    }

    /// Offers dump `id` to `to`: the offer, with this node's base at its
    /// slot, then the streamed manifest.
    fn offer(&mut self, to: NodeId, id: u64) {
        let Some(s) = self.snapshots.served.iter().find(|s| s.id == id) else { return };
        let (slot, len, hashes) = (s.slot, s.len, s.hashes.clone());
        let log = self.core.log();
        if slot < log.first() || slot > log.len() {
            return self.send_bulk(to, Bulk::NoSnapshot { reason: format!("its dump at slot {slot} no longer meets its log"), wait: false });
        }
        let base = if slot >= log.hot() { Ok(log.base_at(slot, left_out(self.items_tracked))) } else { self.storage.base_at(slot, left_out(self.items_tracked)) };
        let base = match base {
            Ok(b) => serde_json::to_vec(&b).expect("a base serialises"),
            Err(e) => return self.send_bulk(to, Bulk::NoSnapshot { reason: format!("reading its log: {e}"), wait: false }),
        };
        self.send_bulk(to, Bulk::SnapshotOffer { id, slot, len, piece_bytes: SNAPSHOT_PIECE, base });
        for (first, hashes) in hash_messages(&hashes) {
            self.send_bulk(to, Bulk::SnapshotHashes { id, first, hashes });
        }
        if !self.cfg.quiet {
            println!("{} offering n{to} a snapshot at slot {slot} ({len} bytes)", self.tag());
        }
        self.status.snapshots_served.fetch_add(1, Ordering::SeqCst);
    }

    /// Asks the peer sending a snapshot for its next chunks, if due (`again`:
    /// whatever is outstanding, after a bad piece).
    fn ask_chunks(&mut self, again: bool) {
        let Some((r, _)) = self.snapshots.receiving.as_mut() else { return };
        if r.is_done() {
            return self.snapshot_received();
        }
        if let Some((offset, count)) = r.want(again) {
            let (peer, id) = (r.peer, r.id);
            self.send_bulk(peer, Bulk::SnapshotGet { id, offset, count });
        }
    }

    /// The snapshot is complete: it waits for the application.
    fn snapshot_received(&mut self) {
        match self.snapshots.finish() {
            Ok(ready) => {
                let slot = ready.slot;
                if !self.cfg.quiet {
                    println!("{} received a snapshot at slot {slot}: waiting for the application to install it", self.tag());
                }
            }
            Err(e) => self.snapshot_failed(e.to_string()),
        }
    }

    /// The transfer failed here: the next tick asks another peer.
    fn snapshot_failed(&mut self, why: String) {
        self.snapshots.receiving = None;
        if let Some(w) = self.snapshots.want.as_mut() {
            w.until = 0;
        }
        if !self.cfg.quiet {
            println!("{} a snapshot transfer failed: {why}", self.tag());
        }
        self.snapshots.last_refusal = Some(why);
    }

    /// A snapshot message from a peer.
    fn on_snapshot_bulk(&mut self, from: NodeId, b: Bulk) {
        let now = self.now();
        match b {
            Bulk::SnapshotWanted { from: want } => {
                let (first, len) = (self.core.log().first(), self.core.log().len());
                if let Some(id) = self.snapshots.usable(want, first, len).map(|s| s.id) {
                    self.offer(from, id);
                } else if self.snapshots.start_writing(from, want) {
                    self.send_bulk(from, Bulk::NoSnapshot { reason: "writing a dump".into(), wait: true });
                } else {
                    self.send_bulk(from, Bulk::NoSnapshot { reason: "this node serves no snapshots".into(), wait: false });
                }
            }
            Bulk::SnapshotOffer { id, slot, len, piece_bytes, base } => {
                let Some(w) = self.snapshots.want.as_mut() else { return };
                if w.peer != Some(from) || self.snapshots.receiving.is_some() || self.snapshots.ready.is_some() || slot < w.from {
                    return;
                }
                let need = len.saturating_add(self.cfg.blobs.min_free_bytes);
                if crate::disk::free_bytes(self.snapshots.dir()).is_ok_and(|free| free < need) {
                    return self.snapshot_failed(format!("too little disk for a snapshot of {len} bytes"));
                }
                if let Err(e) = self.snapshots.begin(Receiving::new(from, id, slot, base, len, piece_bytes, now + SNAPSHOT_PATIENCE_MS)) {
                    self.snapshot_failed(e.to_string());
                }
            }
            Bulk::SnapshotHashes { id, first, hashes } => {
                let Some((r, _)) = self.snapshots.receiving.as_mut().filter(|(r, _)| r.id == id && r.peer == from) else { return };
                if !r.on_hashes(first, hashes) {
                    return;
                }
                r.until = now + SNAPSHOT_PATIENCE_MS;
                if r.has_manifest() {
                    match self.snapshots.manifest_complete() {
                        Ok(()) => self.ask_chunks(false),
                        Err(e) => self.snapshot_failed(e.to_string()),
                    }
                }
            }
            Bulk::SnapshotGet { id, mut offset, count } => {
                for k in 0..count {
                    match self.snapshots.chunk(id, offset) {
                        Ok(Some(data)) => {
                            let n = data.len() as u64;
                            self.send_bulk(from, Bulk::SnapshotChunk { id, offset, data });
                            offset += n;
                        }
                        Ok(None) if k > 0 => break,
                        Ok(None) => return self.send_bulk(from, Bulk::NoSnapshot { reason: "that dump has gone".into(), wait: false }),
                        Err(e) => return self.send_bulk(from, Bulk::NoSnapshot { reason: format!("reading the dump: {e}"), wait: false }),
                    }
                }
            }
            Bulk::SnapshotChunk { id, offset, data } => {
                let Some((r, _)) = self.snapshots.receiving.as_mut().filter(|(r, _)| r.id == id && r.peer == from) else { return };
                r.until = now + SNAPSHOT_PATIENCE_MS;
                let step = r.accept(offset, &data);
                let written = match step {
                    Chunk::Ignore => return,
                    Chunk::Bad { piece } => {
                        if !self.cfg.quiet {
                            println!("{} piece {piece} of a snapshot from n{from} didn't match its hash: asking again", self.tag());
                        }
                        return self.ask_chunks(true);
                    }
                    Chunk::Write { offset, checked } => self.snapshots.write(offset, &data, checked),
                    Chunk::Done { offset } => self.snapshots.write(offset, &data, None),
                };
                match written {
                    Err(e) => self.snapshot_failed(e.to_string()),
                    Ok(()) if matches!(step, Chunk::Done { .. }) => self.snapshot_received(),
                    Ok(()) => self.ask_chunks(false),
                }
            }
            Bulk::NoSnapshot { reason, wait } => {
                let Some(w) = self.snapshots.want.as_mut().filter(|w| w.peer == Some(from)) else { return };
                w.until = if wait { now + DUMP_WAIT_MS } else { 0 };
                if self.snapshots.receiving.as_ref().is_some_and(|(r, _)| r.peer == from) {
                    self.snapshots.receiving = None;
                }
                self.snapshots.last_refusal = Some(format!("n{from}: {reason}"));
            }
            _ => {}
        }
    }

    /// Snapshots' housekeeping: dumps written are offered, old ones deleted,
    /// and a node that wants one asks a peer (another, if the last went quiet).
    fn snapshot_tick(&mut self) {
        let now = self.now();
        match self.snapshots.take_written() {
            Some(Ok((k, waiting))) => {
                let (id, slot) = (self.snapshots.served[k].id, self.snapshots.served[k].slot);
                for (peer, from) in waiting {
                    if slot >= from {
                        self.offer(peer, id);
                    } else {
                        self.send_bulk(peer, Bulk::NoSnapshot { reason: format!("its state is at slot {slot}, before {from}"), wait: false });
                    }
                }
            }
            Some(Err((why, waiting))) => {
                for (peer, _) in waiting {
                    self.send_bulk(peer, Bulk::NoSnapshot { reason: why.clone(), wait: false });
                }
            }
            None => {}
        }
        self.snapshots.expire();
        // A snapshot no subscriber needs (each is already at or past it: the
        // application installed it, and the node stopped before the log
        // caught up) is installed for the log alone.
        if let Some(slot) = self.snapshots.ready.as_ref().map(|r| r.slot)
            && !self.subscribers.is_empty()
            && self.subscribers.iter().all(|s| s.next >= slot)
        {
            let _ = self.install_snapshot(slot);
        }
        self.publish_snapshots();
        if self.snapshots.ready.is_some() {
            return;
        }
        if let Some((r, _)) = &self.snapshots.receiving {
            if r.until > now {
                return;
            }
            // The sender went quiet: what has been checked is kept, to resume.
            self.snapshots.receiving = None;
        }
        let Some(w) = self.snapshots.want.as_mut() else { return };
        if w.until > now {
            return;
        }
        let Some(peer) = self.fetch_policy.next_peer(w.peer) else { return };
        (w.peer, w.until) = (Some(peer), now + SNAPSHOT_PATIENCE_MS);
        let from = w.from;
        self.send_bulk(peer, Bulk::SnapshotWanted { from });
    }

    /// The application installed the snapshot at `slot`: see
    /// [`NodeHandle::snapshot_installed`].
    fn install_snapshot(&mut self, slot: Slot) -> io::Result<()> {
        let Some(ready) = self.snapshots.ready.take_if(|r| r.slot == slot) else {
            return Err(io::Error::other(format!("no snapshot at slot {slot} is waiting to be installed")));
        };
        if slot > self.core.log().len() {
            let base = ready.base;
            self.blobs.named(&base.items)?;
            self.storage.compact(&base, self.cfg.compaction.archive_dir.as_deref())?;
            let now = self.now();
            let outs = self.core.compact(now, base);
            self.execute(outs)?;
            self.status.base.store(slot, Ordering::SeqCst);
            self.status.decided.store(self.core.log().len(), Ordering::SeqCst);
        }
        let _ = std::fs::remove_file(&ready.path);
        for sub in &mut self.subscribers {
            sub.next = sub.next.max(slot);
            sub.told_compacted = false;
        }
        self.status.snapshots_installed.fetch_add(1, Ordering::SeqCst);
        // Its state names items this node may lack: look for them at once.
        self.sweeper.again();
        self.status.needs_snapshot.store(NEVER, Ordering::SeqCst);
        if !self.cfg.quiet {
            println!("{} installed the snapshot at slot {slot}: the log carries on from there", self.tag());
        }
        Ok(())
    }

    /// Publishes the snapshot transfer's progress, for [`Status`].
    fn publish_snapshots(&self) {
        let s = &self.snapshots;
        let receiving = s.receiving.as_ref().map(|(r, _)| SnapshotProgress { peer: r.peer, slot: r.slot, len: r.len, received: r.next });
        let now = SnapshotStatus {
            wanted_from: s.want.as_ref().map(|w| w.from),
            receiving,
            ready: s.ready.as_ref().map(|r| r.slot),
            serving: s.served.iter().map(|d| d.slot).collect(),
            last_refusal: s.last_refusal.clone(),
        };
        *self.status.snapshot.lock().expect("snapshot lock") = now;
    }

    /// Accepts what is waiting on the peer listener (`None`) or a client listener.
    fn accept_conns(&mut self, client: Option<usize>) {
        for _ in 0..BATCH {
            let accepted = match client {
                None => self.listener.accept(),
                Some(k) => self.clients[k].accept(),
            };
            let Ok((stream, src)) = accepted else { break };
            if client.is_none() && !self.link.may_connect(src.ip()) {
                continue; // dropped, which closes it, before it takes a peer's place
            }
            let open = self.conns.values().filter(|c| c.client == client.is_some()).count();
            let cap = if client.is_some() { MAX_CLIENT_CONNS } else { max_peer_conns(self.cfg.peers.len()) };
            if open >= cap {
                continue; // dropped, which closes it
            }
            if stream.set_nonblocking(true).is_ok() {
                let _ = stream.set_nodelay(true);
                let id = self.next_conn;
                self.next_conn += 1;
                let conn = Conn {
                    stream,
                    ip: src.ip(),
                    client: client.is_some(),
                    inbuf: Vec::new(),
                    outbuf: Vec::new(),
                    busy: false,
                    closing: false,
                    opened: Instant::now(),
                    valid: false,
                };
                self.conns.insert(id, conn);
            }
        }
    }

    /// Reads what a connection has to offer and handles every complete frame.
    fn read_conn(&mut self, id: usize, buf: &mut [u8], outs: &mut Vec<Output>) {
        let mut closed = false;
        for _ in 0..READS_PER_ROUND {
            let Some(c) = self.conns.get_mut(&id) else { return };
            match c.stream.read(buf) {
                Ok(0) => {
                    closed = true;
                    break;
                }
                Ok(n) => {
                    c.inbuf.extend_from_slice(&buf[..n]);
                    // Handle what is complete before judging what is left,
                    // so a stream of valid frames never looks too large.
                    if self.take_frames(id, outs) {
                        closed = true;
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    closed = true;
                    break;
                }
            }
        }
        if closed {
            self.close_conn(id);
        }
    }

    /// Handles every complete frame in a connection's input.  True if the
    /// connection must be closed: a frame declared too large (for a peer's
    /// first, larger than [`FIRST_FRAME_MAX`]), or more input
    /// held back (behind a client request still waiting) than a frame may be.
    fn take_frames(&mut self, id: usize, outs: &mut Vec<Output>) -> bool {
        loop {
            let Some(c) = self.conns.get_mut(&id) else { return false };
            if c.busy || c.inbuf.len() < 4 {
                return c.inbuf.len() > MAX_FRAME + 4;
            }
            let len = u32::from_be_bytes([c.inbuf[0], c.inbuf[1], c.inbuf[2], c.inbuf[3]]) as usize;
            // Until a peer has shown who it is, it may send only something small.
            if len > if c.client || c.valid { MAX_FRAME } else { FIRST_FRAME_MAX } {
                return true;
            }
            if c.inbuf.len() < 4 + len {
                return false;
            }
            let frame: Vec<u8> = c.inbuf.drain(..4 + len).skip(4).collect();
            let (ip, client) = (c.ip, c.client);
            if client {
                self.handle_client(id, &frame, outs);
            } else {
                self.handle_peer(id, ip, &frame, outs);
            }
        }
    }

    /// Forgets a connection.  Anything queued for it is lost; a client
    /// simply sees the connection drop.
    fn close_conn(&mut self, id: usize) {
        self.conns.remove(&id);
        for waiters in self.waiting.values_mut() {
            waiters.retain(|w| !matches!(w, Waiter::Conn { id: w_id, .. } if *w_id == id));
        }
    }

    /// Closes peer-port connections that have not sent a valid frame in time.
    fn close_strangers(&mut self) {
        let stale: Vec<usize> =
            self.conns.iter().filter(|(_, c)| !c.client && !c.valid && c.opened.elapsed() > PEER_FIRST_FRAME).map(|(id, _)| *id).collect();
        for id in stale {
            self.close_conn(id);
        }
    }

    /// A frame from a client connection: a JSON `Submit`.
    fn handle_client(&mut self, id: usize, frame: &[u8], outs: &mut Vec<Output>) {
        let Ok(Wire::Submit { text, key }) = Wire::decode(frame) else {
            self.reply_conn(id, &Wire::Error { reason: "expected a Submit request".into() });
            return;
        };
        let (submitted, o) = self.core.submit(self.now(), text, key);
        outs.extend(o);
        match submitted {
            Submitted::New(cmd) | Submitted::Pending(cmd) => {
                if let Some(c) = self.conns.get_mut(&id) {
                    c.busy = true;
                }
                self.waiting.entry(cmd).or_default().push(Waiter::Conn { id, deadline: Instant::now() + CLIENT_WAIT });
            }
            Submitted::Decided(k) => self.reply_conn(id, &Wire::Committed { slot: k.slot, id: k.id }),
            Submitted::Refused(reason) => self.reply_conn(id, &Wire::Error { reason }),
        }
    }

    /// A frame from a peer connection.
    fn handle_peer(&mut self, id: usize, ip: IpAddr, frame: &[u8], outs: &mut Vec<Output>) {
        // A TCP connection comes from an ephemeral port, so only the address is checked.
        let inbound = self.link.accept(self.now_us(), ip, None, frame);
        if self.inbound(inbound, outs) {
            if let Some(c) = self.conns.get_mut(&id) {
                c.valid = true;
            }
        } else if Wire::decode(frame).is_ok() {
            // A client at the peer port: tell it where to go, rather than leave it waiting.
            self.reply_conn(id, &Wire::Error { reason: "client requests are accepted only on a node's client port, from the same host".into() });
        }
    }

    /// Queues a reply to a client and closes the connection once it is written.
    fn reply_conn(&mut self, id: usize, wire: &Wire) {
        let Some(c) = self.conns.get_mut(&id) else { return };
        let bytes = wire.encode();
        c.outbuf.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        c.outbuf.extend_from_slice(&bytes);
        c.busy = false;
        c.closing = true;
        self.write_conn(id);
    }

    /// Writes as much of a connection's output as it will take right now.
    fn write_conn(&mut self, id: usize) {
        let Some(c) = self.conns.get_mut(&id) else { return };
        while !c.outbuf.is_empty() {
            match c.stream.write(&c.outbuf) {
                Ok(0) => break,
                Ok(n) => {
                    c.outbuf.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // WouldBlock: wait for POLLOUT.  Anything else: the next read fails and closes it.
                Err(_) => break,
            }
        }
    }

    /// Answers clients whose wait has run out.
    fn expire_clients(&mut self) {
        let now = Instant::now();
        let mut expired = Vec::new();
        for waiters in self.waiting.values_mut() {
            waiters.retain(|w| match w {
                Waiter::Conn { id, deadline } if *deadline <= now => {
                    expired.push(*id);
                    false
                }
                _ => true,
            });
        }
        self.waiting.retain(|_, w| !w.is_empty());
        for id in expired {
            self.reply_conn(id, &Wire::Error { reason: "not committed in time".into() });
        }
    }

    /// Compacts the log below `upto` (less the tail to keep): see
    /// [`NodeHandle::compact_log`].
    fn compact_log(&mut self, upto: Slot) -> io::Result<Option<Slot>> {
        // An open segment this old is closed first, however small, so that a
        // quiet log can be compacted past it.
        if self.storage.old(unix_ms(), self.segment_max_ms()) {
            let next = self.core.log().len();
            let checkpoint = self.core.log().base_at(next, left_out(self.items_tracked));
            let closed = self.storage.rotate(&checkpoint)?;
            self.core.cool(closed, left_out(self.items_tracked));
        }
        // The WAL holds only what is undecided: stale lines (decided slots' values) go too.
        self.storage.rewrite_wal_now()?;
        let log = self.core.log();
        let upto = upto.min(log.len());
        let keep = self.cfg.compaction.keep();
        let storage = &self.storage;
        let time_of = |s: Slot| if s + 1 >= log.hot() { log.time_of(s) } else { storage.time_of(s) };
        let Some(slot) = choose_base(log.first(), upto, &keep, time_of, storage.segments(), unix_ms()) else { return Ok(None) };
        let base = if slot >= log.hot() { log.base_at(slot, left_out(self.items_tracked)) } else { storage.base_at(slot, left_out(self.items_tracked))? };
        self.storage.compact(&base, self.cfg.compaction.archive_dir.as_deref())?;
        let now = self.now();
        let outs = self.core.compact(now, base);
        self.execute(outs)?;
        self.status.base.store(slot, Ordering::SeqCst);
        self.status.log_bytes.store(self.storage.log_bytes(), Ordering::SeqCst);
        self.status.compactions.fetch_add(1, Ordering::SeqCst);
        if !self.cfg.quiet {
            println!("{} compacted the log: it now starts at slot {slot}", self.tag());
        }
        Ok(Some(slot))
    }

    /// Answers peer `to`'s fetch from `start` (at most `max` entries) with
    /// cold slots, read from disk ([`Output::ServeFetch`]).
    fn serve_cold(&mut self, to: NodeId, start: Slot, max: u64) {
        let log = self.core.log();
        if start < log.first() {
            return; // compacted meanwhile: the peer asks again, and hears so
        }
        let end = log.hot().min(start.saturating_add(max));
        match self.storage.read_cold(start, end, crate::pure::types::MAX_MESSAGE_BYTES as u64) {
            Ok(cold) => {
                let entries = crate::pure::node::fetch_reply(cold.into_iter().map(|c| c.entry));
                if !entries.is_empty() {
                    let msg = Msg::Entries { start, entries };
                    self.send_peer(to, &msg);
                }
            }
            Err(e) => eprintln!("{} reading slot {start} for n{to}: {e}", self.tag()),
        }
    }

    /// Sends each subscriber the slots it has not had yet, as far as its
    /// channel has room, and forgets those that have gone away.  Never waits.
    fn feed_subscribers(&mut self) {
        let log = self.core.log();
        let (storage, tag) = (&self.storage, self.tag());
        let agreed = self.core.agreed_ms();
        let ready = self.snapshots.ready.as_ref().map(|r| (r.slot, r.path.clone()));
        self.subscribers.retain_mut(|sub| {
            if let Some((slot, file)) = &ready
                && sub.next < *slot
                && sub.offered != Some(*slot)
            {
                match sub.tx.try_send(Feed::Snapshot { slot: *slot, file: file.clone() }) {
                    Ok(()) => sub.offered = Some(*slot),
                    Err(TrySendError::Full(_)) => return true,
                    Err(TrySendError::Disconnected(_)) => return false,
                }
            }
            if sub.next < log.first() {
                if !sub.told_compacted {
                    match sub.tx.try_send(Feed::Compacted { base: log.first() }) {
                        Ok(()) => sub.told_compacted = true,
                        Err(TrySendError::Full(_)) => return true,
                        Err(TrySendError::Disconnected(_)) => return false,
                    }
                }
                return true;
            }
            // Cold slots, from disk: a batch at a time.
            if sub.next < log.hot() {
                let cold = match storage.read_cold(sub.next, log.hot(), COLD_FEED_BYTES) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("{tag} reading slot {} for a subscriber: {e}", sub.next);
                        return true;
                    }
                };
                for c in cold {
                    let n = c.entry.cmds.len();
                    let duplicates = (0..n).map(|k| c.dups.get(k).copied().unwrap_or(false)).collect();
                    let ev = LogEvent { slot: c.slot, index: c.index, entry: c.entry, time: c.time, duplicates };
                    match sub.tx.try_send(Feed::Slot(ev)) {
                        Ok(()) => sub.next += 1,
                        Err(TrySendError::Full(_)) => return true,
                        Err(TrySendError::Disconnected(_)) => return false,
                    }
                }
                if sub.next < log.hot() {
                    return true;
                }
            }
            while let Some(entry) = log.get(sub.next) {
                let slot = sub.next;
                let ev = LogEvent {
                    slot,
                    index: log.index_of(slot).unwrap_or(0),
                    entry: entry.clone(),
                    time: log.time_of(slot).unwrap_or(0),
                    duplicates: log.flags(slot),
                };
                match sub.tx.try_send(Feed::Slot(ev)) {
                    Ok(()) => sub.next += 1,
                    Err(TrySendError::Full(_)) => return true,
                    Err(TrySendError::Disconnected(_)) => return false,
                }
            }
            // Caught up: agreed time, if it has moved on.
            if let Some(time) = agreed.filter(|&t| t > sub.agreed_time) {
                match sub.tx.try_send(Feed::AgreedTime { next: sub.next, time }) {
                    Ok(()) => sub.agreed_time = time,
                    Err(TrySendError::Full(_)) => return true,
                    Err(TrySendError::Disconnected(_)) => return false,
                }
            }
            true
        });
    }

    /// Hands an accepted frame's message to the core, or sends what a
    /// handshake calls for.  False if the frame was refused.
    /// Hands the core the floor promises that came with accepted frames,
    /// and notes the digests.
    fn take_promises(&mut self) {
        let mut digests = false;
        for (from, extras) in self.link.take_heard() {
            self.core.heard_promises(from, extras.promises);
            for d in extras.digests {
                self.digests.heard(from, d);
                digests = true;
            }
        }
        if digests {
            self.judge_digests();
        }
    }

    /// Publishes what the digests say, and says so when it changes.
    fn judge_digests(&mut self) {
        if let Some(a) = self.digests.agreed_through() {
            let held = self.status.agreed_through.load(Ordering::SeqCst);
            if held == NEVER || a > held {
                self.status.agreed_through.store(a, Ordering::SeqCst);
            }
        }
        let v = self.digests.verdict();
        let mut shared = self.status.verdict.lock().expect("verdict lock");
        if *shared != v {
            *shared = v;
            if !self.cfg.quiet {
                match v {
                    Verdict::Agree => println!("{} state digests agree again", self.tag()),
                    Verdict::Disagree { slots } => println!("{} state digests disagree after {slots} slots, with no quorum against this node", self.tag()),
                    Verdict::Outvoted { slots, .. } => println!("{} STATE DIVERGED: after {slots} slots, a quorum of peers agree on a digest this node's differs from", self.tag()),
                }
            }
        }
    }

    fn inbound(&mut self, inbound: Inbound, outs: &mut Vec<Output>) -> bool {
        match inbound {
            Inbound::Message(from, Msg::Bulk(b)) => {
                self.take_promises();
                self.on_bulk(from, b)
            }
            Inbound::Message(from, msg) => {
                self.take_promises();
                outs.extend(self.core.on_message(self.now(), from, msg))
            }
            Inbound::Handshake(frames) => self.transmit(frames),
            Inbound::Refused => return false,
        }
        true
    }

    /// Tells every peer that this node has stopped: only once its loop has ended, so that it's
    /// true.  A peer that hears none of it finds out from the silence.
    fn say_goodbye(&mut self) {
        for n in 0..GOODBYES {
            let frames = self.link.goodbyes(self.now_us(), self.core.log().len());
            if frames.is_empty() {
                return;
            }
            if n > 0 {
                std::thread::sleep(GOODBYE_GAP);
            }
            self.transmit(frames);
        }
    }

    /// Frames a message for `to` and sends it (see [`Self::transmit`]).
    fn send_peer(&mut self, to: NodeId, msg: &Msg) {
        let frames = self.link.send(self.now_us(), to, msg);
        self.transmit(frames);
    }

    /// Sends frames by UDP or, when they are `udp_limit` bytes or more, over
    /// the peer's TCP connection.
    fn transmit(&mut self, frames: Vec<Out>) {
        for out in frames {
            let Some(peer) = self.cfg.peers.get(out.to as usize) else { continue };
            let opener = self.link.opener(self.now_us(), &out, self.core.log().len());
            let Out { to, stream, bytes } = out;
            if stream == Stream::Datagram {
                // Datagrams to dead peers are simply lost, as UDP intends.
                let _ = self.udp.send_to(&bytes, peer.addr);
            } else if stream == Stream::Bulk {
                // A full queue drops the piece; the peer asks again.
                if let Some(Some(tx)) = self.bulk_senders.get(to as usize) {
                    let _ = tx.try_send(Queued { opener, frame: bytes });
                }
            } else if let Some(Some(tx)) = self.senders.get(to as usize)
                && let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) = tx.try_send(Queued { opener, frame: bytes })
            {
                self.status.dropped_large.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    /// Publishes what [`NodeHandle`] reads without asking the loop.
    fn publish(&mut self) {
        self.status.known.store(self.core.known_len(), Ordering::SeqCst);
        self.status.decided.store(self.core.log().len(), Ordering::SeqCst);
        self.status.log_bytes.store(self.storage.log_bytes(), Ordering::SeqCst);
        self.status.hot.store(self.core.log().hot(), Ordering::SeqCst);
        if self.status.needs_snapshot.load(Ordering::SeqCst) < self.core.log().len() {
            self.status.needs_snapshot.store(NEVER, Ordering::SeqCst);
        }
        self.status.clock_offset_ms.store(self.core.clock_offset_ms().unwrap_or(i64::MIN), Ordering::SeqCst);
        self.status.cluster_epoch_ms.store(self.link.cluster_epoch_ms(self.now_us()), Ordering::SeqCst);
        self.status.inc.store(self.core.inc(), Ordering::SeqCst);
        self.status.leader.store(self.core.leader(), Ordering::SeqCst);
        for (slot, heard) in self.status.heard.iter().zip(self.core.last_heard()) {
            slot.store(heard.unwrap_or(NEVER), Ordering::SeqCst);
        }
        for (id, stopped) in (0..).zip(&self.status.stopped) {
            stopped.store(self.link.has_gone(id), Ordering::SeqCst);
        }
        let now_us = self.now_us();
        for (slots, rtts) in [(&self.status.rtt_us, self.link.rtt_us()), (&self.status.rtt_min_us, self.link.rtt_min_us(now_us))] {
            for (slot, rtt) in slots.iter().zip(rtts) {
                slot.store(rtt.map_or(NEVER, u64::from), Ordering::SeqCst);
            }
        }
        let txt = self.core.txt();
        for (slot, g) in self.status.txt_acked.iter().zip(txt.acked_by()) {
            slot.store(g, Ordering::SeqCst);
        }
        if self.txt_version != Some(txt.version()) {
            self.txt_version = Some(txt.version());
            *self.status.txt.write().expect("txt lock") = txt.live(self.now());
        }
    }

    /// Carries out a batch of outputs: every disk write first, in order, then
    /// one flush, then everything that may depend on those writes (sends and
    /// replies), in order.  Moving a write earlier never breaks the rule that
    /// persistence precedes the messages that depend on it.
    fn execute(&mut self, outs: Vec<Output>) -> io::Result<()> {
        self.publish();
        // A decision that disagrees with the log means safety has been lost
        // somewhere: stop at once (fail-stop), before anything of this batch
        // is written or sent, rather than carry on with a log that may differ.
        if let Some(note @ Note::Conflict { .. }) = outs.iter().find_map(|o| match o {
            Output::Note(n @ Note::Conflict { .. }) => Some(n),
            _ => None,
        }) {
            eprintln!("{} {note}: stopping", self.tag());
            return Err(io::Error::other(format!("{note}")));
        }
        // The start of the hot window, if a segment closes.
        let mut cool_to = None;
        for out in &outs {
            match out {
                Output::Applied { slot, entry, superseded, .. } => {
                    // Items first, so the log never names one this node
                    // wrote no copy of when it could have.
                    self.blobs.decided(entry)?;
                    if self.storage.full() || self.storage.old(unix_ms(), self.segment_max_ms()) {
                        let checkpoint = self.core.log().base_at(*slot, left_out(self.items_tracked));
                        cool_to = Some(self.storage.rotate(&checkpoint)?);
                    }
                    self.storage.append(*slot, entry, &flags(superseded))?
                }
                Output::SaveRecorder { slot, isr } => self.storage.save_recorder(*slot, isr)?,
                Output::SaveLead { slot } => self.storage.save_led(*slot)?,
                Output::SavePromise { promise } => self.storage.save_promise(*promise)?,
                _ => {}
            }
        }
        self.storage.flush()?;
        if let Some(slot) = cool_to {
            // The segment before the one just closed is now cold: on disk only.
            self.core.cool(slot, left_out(self.items_tracked));
        }
        // Durable now, so every frame may carry them.
        self.link.set_promises(&self.core.own_promises());
        for out in outs {
            match out {
                Output::SaveRecorder { .. } | Output::SaveLead { .. } | Output::SavePromise { .. } => {}
                Output::Send { to, msg } => {
                    self.send_peer(to, &msg)
                }
                Output::Applied { slot, index, entry, superseded } => {
                    for (cmd, dup) in entry.cmds.iter().zip(&superseded) {
                        let outcome = Dup::outcome(*dup, slot, cmd.id);
                        for waiter in self.waiting.remove(&cmd.id).unwrap_or_default() {
                            match waiter {
                                Waiter::Chan(reply) => {
                                    let _ = reply.send(outcome.clone());
                                }
                                Waiter::Conn { id, .. } => {
                                    let wire = match &outcome {
                                        Ok((slot, id)) => Wire::Committed { slot: *slot, id: *id },
                                        Err(reason) => Wire::Error { reason: reason.clone() },
                                    };
                                    self.reply_conn(id, &wire);
                                }
                            }
                        }
                    }
                    if !self.cfg.quiet {
                        let n = entry.cmds.len();
                        let first = entry.cmds.first().map(|c| preview(&c.text)).unwrap_or_else(|| "(empty)".into());
                        let dup = superseded.iter().filter(|s| s.is_some()).count();
                        let more = if n > 1 { format!(" and {} more", n - 1) } else { String::new() };
                        let dups = if dup > 0 { format!(" ({dup} repeat an earlier command: not applied)") } else { String::new() };
                        println!("{} applied slot {slot} (by n{}, index {index}): {first}{more}{dups}", self.tag(), entry.by);
                    }
                }
                Output::ServeFetch { to, start, max } => self.serve_cold(to, start, max),
                Output::NeedSnapshot { from } => {
                    self.status.needs_snapshot.store(from, Ordering::SeqCst);
                    self.want_snapshot(from);
                    if !self.cfg.quiet {
                        println!("{} every peer has compacted past this node's log at slot {from}: it needs a snapshot", self.tag());
                    }
                }
                Output::ReadIndex { nonce, high } => {
                    if let Some(reply) = self.reads.remove(&nonce) {
                        let _ = reply.send(high.ok_or_else(|| "read index not answered by a quorum".to_string()));
                    }
                }
                Output::Note(note) => {
                    if !self.cfg.quiet {
                        println!("{} {note}", self.tag());
                    }
                }
            }
        }
        Ok(())
    }
}

