//! The simulator's harness: five nodes running the real [`NodeCore`], with simulated time,
//! network and disks, and seeded faults, generic over the application on top ([`App`]).
//!
//! The harness owns everything below the application:
//!
//! * **time**, as a min-heap of events, popped earliest first (ties first in, first out),
//!   so a seed fully determines a run;
//! * **the network**: real signed (or encrypted) frames through each node's real [`Link`],
//!   with random latency, lost and duplicated datagrams, TCP refused by dead nodes, and
//!   links cut by the fault schedule;
//! * **disks**, written as `storage.rs` writes them and read back on restart by the same
//!   recovery code, with kills part-way through a batch of outputs and torn lines;
//! * **nodes** started, killed and restarted by the fault schedule ([`super::Action`]),
//!   each node's applied entries (`SimNode::applied`), its blobs, and its state
//!   digests;
//! * **the protocol's checks**: every decision agrees with every earlier one, one leader
//!   proposal per node and slot, no reused nonce, floor promises and agreed time (P1),
//!   no command applied twice, logs that never diverge, every decided blob held
//!   somewhere, and state digests that agree.
//!
//! The application decides what clients do and what applying an entry means. haplak-consensus's
//! own simulation ([`super::run`]) is one application (a toy whose state is the log
//! itself); haplak-db's simulation is another.

use super::{Action, SimConfig, SimReport, CRASH_WAIT_MS, END_MS, EPOCH_MS, NODES, SECRET};
use crate::core::dedupe::{self, Dup};
use crate::core::digest::{Digests, Verdict};
use crate::core::base::Base;
use crate::core::compaction::{choose_base, Keep};
use crate::core::durable::{self, LogLoader, Wal, WalLine, WalWrite};
use crate::core::floor::Promise;
use crate::core::frame;
use crate::core::isr::Isr;
use crate::core::link::{Inbound, Link, LinkParams, Out};
use crate::core::log::Log;
use crate::core::msg::Msg;
use crate::core::node::{CoreParams, NodeCore, Note, Output};
use crate::core::rng::Rng;
use crate::core::blob::Commitment;
use crate::core::types::{CmdId, Entry, NodeId, Slot, LEADER_PRIORITY};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::net::SocketAddr;

/// An application on top of the simulated nodes. Every hook gets the harness, to read the
/// nodes and to act on them (submit to a node's core, then [`Harness::execute`] its
/// outputs).
pub trait App: Sized {
    /// The application's own events, scheduled with [`Harness::push_app`].
    type Event;

    /// Schedules the application's first events (called once, after the nodes start and
    /// the fault schedule is queued).
    fn init(&mut self, h: &mut Harness<Self::Event>);

    /// Node `i` started (or restarted) and recovered `h.nodes[i].applied` from its disk.
    fn started(&mut self, _h: &mut Harness<Self::Event>, _i: usize) {}

    /// Node `i` is dead (killed); its core is gone, its disk is as the crash left it.
    fn crashed(&mut self, _h: &mut Harness<Self::Event>, _i: usize) {}

    /// Node `i` applied `entry` at `slot` (already pushed onto `h.nodes[i].applied`);
    /// its first command has global index `index`, and `superseded[k]` marks command `k`
    /// as a repeat that must not be applied.
    fn applied(&mut self, h: &mut Harness<Self::Event>, i: usize, slot: Slot, index: u64, entry: &Entry, superseded: &[Option<Dup>]);

    /// Node `i` answered its read-index request `nonce` (`None`: it expired).
    fn read_index(&mut self, _h: &mut Harness<Self::Event>, _i: usize, _nonce: u64, _high: Option<Slot>) {}

    fn event(&mut self, h: &mut Harness<Self::Event>, ev: Self::Event);

    /// Whether the application is settled too (the harness already requires every node
    /// alive, idle and with identical logs before the run ends early).
    fn quiescent(&self, _h: &Harness<Self::Event>) -> bool {
        true
    }

    /// The application's checks and counts at the end, before the harness's last checks.
    fn finish(&mut self, _h: &mut Harness<Self::Event>) {}

    /// The slot below which node `i`'s application state is durable (the
    /// log may be compacted up to here).  By default everything applied.
    fn covered(&self, h: &Harness<Self::Event>, i: usize) -> Slot {
        h.nodes[i].applied.len() as Slot
    }

    /// Whether the application can take a snapshot of one node's state and
    /// install it on another.  Without, the harness never compacts past any
    /// node's log, so none needs one.
    fn snapshots(&self) -> bool {
        false
    }

    /// Node `i` installs a snapshot of node `donor`'s state at `slot` (the
    /// harness has already set `h.nodes[i].applied` to the donor's first
    /// `slot` entries).
    fn install(&mut self, _h: &mut Harness<Self::Event>, _i: usize, _donor: usize, _slot: Slot) {}
}

enum Ev<E> {
    /// A frame arriving at `to`, sent by `from` over UDP or TCP.
    Deliver { to: usize, from: usize, bytes: Vec<u8>, tcp: bool },
    Tick { node: usize, inc: u32 },
    /// A snapshot, wanted from `from` on, arrives at `node` (if still the
    /// same incarnation).
    Snapshot { node: usize, inc: u32, from: Slot },
    Script(Action),
    App(E),
    End,
    Check,
}

struct Item<E> {
    at: u64,
    seq: u64,
    ev: Ev<E>,
}

// Reverse ordering on (at, seq) turns std's max-heap into a min-heap; `seq`
// breaks ties first-in-first-out, which keeps runs deterministic.
impl<E> Ord for Item<E> {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.at, other.seq).cmp(&(self.at, self.seq))
    }
}
impl<E> PartialOrd for Item<E> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<E> PartialEq for Item<E> {
    fn eq(&self, other: &Self) -> bool {
        (self.at, self.seq) == (other.at, other.seq)
    }
}
impl<E> Eq for Item<E> {}

/// The address node `i` is configured at (only the link's address check
/// uses it).
fn addr(i: usize) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, i as u8 + 1], 7000))
}

/// A node's link as incarnation `inc` starts it: fresh replay windows,
/// counters and sessions, with randomness from the seed.
fn link(cfg: &SimConfig, i: usize, inc: u32) -> Link {
    Link::new(LinkParams {
        me: i as NodeId,
        inc,
        cluster: crate::config::DEFAULT_CLUSTER,
        secret: Some(SECRET),
        encrypt: cfg.encrypt,
        addrs: (0..NODES).map(addr).collect(),
        udp_limit: cfg.udp_limit,
        entropy: Box::new(Rng::from_key(&[cfg.seed, i as u64, inc as u64, 0x5e55])),
        // The simulated clock already carries on across restarts; each
        // node's clock reads true time (from `EPOCH_MS`) plus its skew.
        epoch_us: EPOCH_MS.saturating_add_signed(cfg.clock_skew_ms.get(i).copied().unwrap_or(0)) * 1000,
    })
}

/// A node's data directory, as the bytes of its files, written as
/// `storage.rs` writes them: lines are buffered until a flush, the WAL is
/// rewritten at once when [`Wal`] says so, and a restart reads the files back
/// with the same recovery code.
pub struct Disk {
    pub inc: u32,
    /// What compaction dropped (`base.json`).
    pub base: Base,
    pub log_file: Vec<u8>,
    /// The slot of `log_file`'s first line (below the base after a
    /// compaction whose deletion "crashed").
    log_first: Slot,
    /// Log lines not yet flushed, with their slots.
    log_buf: Vec<(Vec<u8>, Slot)>,
    /// Slots whose log lines are in `log_file`.
    log_len: Slot,
    pub wal_file: Vec<u8>,
    /// WAL lines not yet flushed, with what they say.
    wal_buf: Vec<(Vec<u8>, WalLine)>,
    policy: Wal,
    /// What a restart must find again, for every slot not durably decided:
    /// the last register and the lead marks that reached the WAL file.
    must_keep: BTreeMap<Slot, Isr>,
    must_lead: BTreeSet<Slot>,
    /// The highest floor promise written (see `core::floor`), which no
    /// restart or rewrite may lose.
    must_promise: Option<Promise>,
    /// Broken rules found while writing, for the simulation to report.
    problems: Vec<String>,
}

impl Default for Disk {
    fn default() -> Disk {
        Disk {
            inc: 0,
            base: Base::default(),
            log_file: Vec::new(),
            log_first: 0,
            log_buf: Vec::new(),
            log_len: 0,
            wal_file: Vec::new(),
            wal_buf: Vec::new(),
            policy: Wal::new(BTreeMap::new(), BTreeSet::new(), 0, 0),
            must_keep: BTreeMap::new(),
            must_lead: BTreeSet::new(),
            must_promise: None,
            problems: Vec::new(),
        }
    }
}

/// What a node starts from: its log, recorder registers, lead marks and
/// floor promises.
type Recovered = (Log, BTreeMap<Slot, Isr>, BTreeSet<Slot>, Vec<Promise>);

impl Disk {
    /// The slot the next log append must be for.
    fn next_slot(&self) -> Slot {
        self.log_len + self.log_buf.len() as Slot
    }

    fn append(&mut self, slot: Slot, entry: &Entry, flags: &[bool]) {
        self.log_buf.push((durable::log_line(slot, entry, flags), slot));
        self.policy.appended(slot);
    }

    fn save_recorder(&mut self, slot: Slot, isr: Isr) {
        let w = self.policy.save_recorder(slot, &isr);
        self.write_wal(w, WalLine::Isr { slot, isr });
    }

    fn save_led(&mut self, slot: Slot) {
        let w = self.policy.save_led(slot);
        self.write_wal(w, WalLine::Led { led: slot });
    }

    fn save_promise(&mut self, promise: Promise) {
        let w = self.policy.save_promise(promise);
        self.write_wal(w, WalLine::Promise { promise });
    }

    /// Whether `promises` keep the highest floor promise written.
    fn keeps_promise(&self, promises: &[Promise]) -> bool {
        self.must_promise.is_none_or(|m| promises.iter().any(|p| p.0 >= m.0))
    }

    fn write_wal(&mut self, w: WalWrite, line: WalLine) {
        match w {
            WalWrite::Append(bytes) => self.wal_buf.push((bytes, line)),
            WalWrite::Rewrite(bytes) => self.rewrite(bytes),
        }
    }

    /// Replaces the WAL file at once; buffered lines for the old one are
    /// dropped.  The new file is durable at once, so it must still hold every
    /// register and lead mark of a slot that is not durably decided: were the
    /// process to die now, a restart would find that slot undecided.
    fn rewrite(&mut self, bytes: Vec<u8>) {
        self.wal_buf.clear();
        let (lines, _) = durable::complete_lines(&bytes).expect("rewrites are text");
        let (recorder, led) = durable::parse_wal(&lines, 0).expect("rewrites can be read");
        for slot in self.must_keep.range(self.log_len..).map(|(s, _)| *s).filter(|s| !recorder.contains_key(s)) {
            self.problems.push(format!("a WAL rewrite dropped the register for slot {slot}, which is not durably decided"));
        }
        for slot in self.must_lead.range(self.log_len..).filter(|s| !led.contains(s)) {
            self.problems.push(format!("a WAL rewrite dropped the lead mark for slot {slot}, which is not durably decided"));
        }
        if !self.keeps_promise(&durable::parse_promises(&lines)) {
            self.problems.push("a WAL rewrite dropped this node's latest floor promise".into());
        }
        self.must_keep.extend(recorder);
        self.must_lead.extend(led);
        self.wal_file = bytes;
    }

    fn keep(&mut self, line: WalLine) {
        match line {
            WalLine::Isr { slot, isr } => {
                self.must_keep.insert(slot, isr);
            }
            WalLine::Led { led } => {
                self.must_lead.insert(led);
            }
            WalLine::Promise { promise } => {
                if self.must_promise.is_none_or(|m| promise.0 > m.0) {
                    self.must_promise = Some(promise);
                }
            }
        }
    }

    /// Makes every buffered line durable (the WAL first, then the log, as
    /// `Storage::flush` does), then lets the policy forget decided slots.
    fn flush(&mut self) {
        for (bytes, line) in std::mem::take(&mut self.wal_buf) {
            self.wal_file.extend(bytes);
            self.keep(line);
        }
        for (bytes, slot) in std::mem::take(&mut self.log_buf) {
            self.log_file.extend(bytes);
            self.log_len = slot + 1;
        }
        self.must_keep = self.must_keep.split_off(&self.log_len);
        self.must_lead = self.must_lead.split_off(&self.log_len);
        if let Some(bytes) = self.policy.log_durable() {
            self.rewrite(bytes);
        }
    }

    /// The process dies: of each file's buffered lines, some first part
    /// reached the file (perhaps with the next line torn), and the rest is
    /// lost.  Returns how many lines were lost.
    fn crash(&mut self, rng: &mut Rng) -> u64 {
        fn survive<T>(buf: Vec<(Vec<u8>, T)>, file: &mut Vec<u8>, rng: &mut Rng) -> (Vec<T>, u64) {
            let n = buf.len();
            let m = rng.below(n as u64 + 1) as usize;
            let mut kept = Vec::new();
            for (k, (bytes, what)) in buf.into_iter().enumerate() {
                if k < m {
                    file.extend(bytes);
                    kept.push(what);
                } else if k == m && rng.chance(0.5) {
                    file.extend(&bytes[..1 + rng.below(bytes.len() as u64 - 1) as usize]);
                }
            }
            (kept, (n - m) as u64)
        }
        let (lines, lost_wal) = survive(std::mem::take(&mut self.wal_buf), &mut self.wal_file, rng);
        for line in lines {
            self.keep(line);
        }
        let (slots, lost_log) = survive(std::mem::take(&mut self.log_buf), &mut self.log_file, rng);
        if let Some(&slot) = slots.last() {
            self.log_len = slot + 1;
        }
        lost_wal + lost_log
    }

    /// Compacts as `Storage::compact` does: everything buffered is made
    /// durable, the base written, and then (unless `crash`, as if the process
    /// died first) the lines below it dropped.
    fn compact(&mut self, base: Base, crash: bool) {
        self.flush();
        if base.slot > self.log_len {
            // A snapshot's base, beyond the log: every line goes.
            self.log_file.clear();
            (self.log_first, self.log_len) = (base.slot, base.slot);
            self.policy.appended(base.slot - 1);
            self.must_keep = self.must_keep.split_off(&base.slot);
            self.must_lead = self.must_lead.split_off(&base.slot);
            self.base = base;
            self.flush();
            return;
        }
        if !crash {
            let drop = (base.slot - self.log_first) as usize;
            let cut = self.log_file.iter().enumerate().filter(|(_, b)| **b == b'\n').nth(drop.wrapping_sub(1)).map_or(0, |(k, _)| k + 1);
            self.log_file.drain(..if drop == 0 { 0 } else { cut });
            self.log_first = base.slot;
        }
        self.base = base;
    }

    /// Reads the files back as `Storage::open` does (dropping torn final
    /// lines), checking that nothing a restart needs was forgotten.
    fn recover(&mut self, problems: &mut Vec<String>) -> Recovered {
        let read = |file: &mut Vec<u8>| {
            let (lines, end) = durable::complete_lines(file).expect("files are text");
            file.truncate(end);
            lines
        };
        let log_lines = read(&mut self.log_file);
        let mut loader = LogLoader::new(self.base.clone());
        loader.segment(self.log_first).expect("the log starts at or below its base");
        for line in &log_lines {
            loader.line(line).expect("the log can be read");
        }
        let log = loader.finish();
        if let Err(e) = crate::core::learner::check_dups(&log) {
            problems.push(e);
        }
        let wal_lines = read(&mut self.wal_file);
        let (recorder, led) = durable::parse_wal(&wal_lines, log.len()).expect("the WAL can be read");
        for (slot, isr) in self.must_keep.range(log.len()..) {
            if recorder.get(slot) != Some(isr) {
                problems.push(format!("a restart lost the recorder register for slot {slot}, which is not durably decided"));
            }
        }
        for slot in self.must_lead.range(log.len()..) {
            if !led.contains(slot) {
                problems.push(format!("a restart lost the lead mark for slot {slot}, which is not durably decided"));
            }
        }
        let promises = durable::parse_promises(&wal_lines);
        if !self.keeps_promise(&promises) {
            problems.push("a restart lost this node's latest floor promise".into());
        }
        self.log_len = log.len();
        self.must_keep = recorder.clone();
        self.must_lead = led.clone();
        self.policy = Wal::new(recorder.clone(), led.clone(), wal_lines.len(), log.len()).with_promises(promises.clone());
        if let Some(bytes) = self.policy.maybe_rewrite() {
            self.rewrite(bytes);
        }
        (log, recorder, led, promises)
    }
}

/// A simulated node.
pub struct SimNode {
    /// The running protocol, or `None` while the node is dead.
    pub core: Option<NodeCore>,
    /// Seals and checks frames, as the runtime's does; renewed by each start.
    link: Link,
    pub disk: Disk,
    /// Every entry this node has applied, in slot order (recovered from its log on a
    /// restart): what the application has been given.
    pub applied: Vec<Entry>,
    /// The applied entries the application's durable state covered when the
    /// log was last compacted: a restart recovers those below the base from
    /// here, as an application recovers its state, and the rest from the log.
    pub covered: Vec<Entry>,
    /// Its state digests, as published by the application, and those heard from peers.
    digests: Digests,
    /// The blobs kept beside the log (on disk: they survive a crash),
    /// with their content.
    items: BTreeMap<Commitment, Vec<u8>>,
    /// A kill is due: it takes effect during the node's next batch of outputs
    /// that writes to disk, or during any batch once this time has passed.
    crashing: Option<u64>,
    /// The log's base at each slot its hot window started at, as the
    /// runtime's segment checkpoints (for bases among cold slots).
    checkpoints: BTreeMap<Slot, Base>,
}

/// The simulation's state, below the application.
pub struct Harness<E> {
    pub cfg: SimConfig,
    /// Simulated time, in ms from the start.
    pub now: u64,
    seq: u64,
    heap: BinaryHeap<Item<E>>,
    /// The seeded generator every random choice comes from, the application's included.
    pub rng: Rng,
    pub nodes: Vec<SimNode>,
    schedule: Vec<(u64, Action)>,
    /// `links[from][to]` is false while that link is cut.
    links: Vec<Vec<bool>>,
    /// Every decision any node, in any incarnation, ever applied, with the
    /// commands that were superseded (repeats of earlier ones).
    pub decided: BTreeMap<Slot, (Entry, Vec<bool>)>,
    /// The value each node sent at leader priority for each slot.  The fast
    /// path is only safe if there is one such value per node and slot, across
    /// all of the node's incarnations.
    led: BTreeMap<(usize, Slot), Vec<CmdId>>,
    /// Every (session, stream, counter) an encrypted frame was sent with.
    nonces: BTreeSet<([u8; frame::SESSION_ID], u8, u64)>,
    /// Every blob uploaded, with its content (the application records them).
    pub contents: BTreeMap<Commitment, Vec<u8>>,
    pub report: SimReport,
    /// Every quorum floor promise any node held (with floors on), checked
    /// against the log at the end (the bound P1, in the README).
    held: BTreeSet<Promise>,
    /// Every agreed time any node reached, with its log's length then:
    /// checked at the end against effective times (P1).
    agreed: BTreeSet<Promise>,
}

/// Runs the simulation `cfg` describes, with `app` on top.
pub fn run_with<A: App>(cfg: &SimConfig, app: &mut A) -> SimReport {
    let mut rng = Rng::from_key(&[cfg.seed, 0x5157]);
    let schedule = match cfg.schedule {
        super::Schedule::Fixed => super::fixed_schedule(),
        super::Schedule::Random => super::random_schedule(&mut rng),
    };
    let mut h = Harness {
        cfg: cfg.clone(),
        now: 0,
        seq: 0,
        heap: BinaryHeap::new(),
        rng,
        nodes: (0..NODES)
            .map(|i| SimNode {
                core: None,
                link: link(cfg, i, 0),
                disk: Disk::default(),
                applied: Vec::new(),
                covered: Vec::new(),
                digests: Digests::new(i as NodeId, NODES),
                items: BTreeMap::new(),
                crashing: None,
                checkpoints: BTreeMap::new(),
            })
            .collect(),
        schedule,
        links: vec![vec![true; NODES]; NODES],
        decided: BTreeMap::new(),
        led: BTreeMap::new(),
        nonces: BTreeSet::new(),
        contents: BTreeMap::new(),
        report: SimReport::default(),
        held: BTreeSet::new(),
        agreed: BTreeSet::new(),
    };
    for i in 0..NODES {
        h.start(app, i);
    }
    for (at, action) in h.schedule.clone() {
        h.push(at, Ev::Script(action));
    }
    app.init(&mut h);
    h.push(END_MS, Ev::End);

    while let Some(Item { at, ev, .. }) = h.heap.pop() {
        h.now = at;
        h.report.events += 1;
        match ev {
            Ev::Deliver { to, from, bytes, tcp } => {
                let node = &mut h.nodes[to];
                let Some(core) = node.core.as_mut() else {
                    h.report.dropped_dead += 1;
                    continue;
                };
                let src = addr(from);
                match node.link.accept(at * 1000, src.ip(), (!tcp).then_some(src.port()), &bytes) {
                    Inbound::Message(from, msg) => {
                        core.set_clock(node.link.epoch_ms(), node.link.clock_offset_ms(at * 1000));
                        for (peer, extras) in node.link.take_heard() {
                            core.heard_promises(peer, extras.promises);
                            for d in extras.digests {
                                node.digests.heard(peer, d);
                            }
                        }
                        let outs = core.on_message(at, from, msg);
                        h.held.extend(core.quorum_floor());
                        // Agreed time: no later slot's effective time is before it (P1).
                        h.agreed.extend(core.agreed_ms().map(|t| (t, core.log().len())));
                        h.execute(app, to, outs);
                    }
                    Inbound::Handshake(frames) => h.transmit(to, frames),
                    Inbound::Refused => h.report.frames_refused += 1,
                }
            }
            Ev::Tick { node, inc } => {
                let n = &mut h.nodes[node];
                if n.disk.inc == inc
                    && let Some(core) = n.core.as_mut()
                {
                    if h.cfg.clocks_set_ms != 0 && at >= h.cfg.clocks_set_ms {
                        n.link.set_wall(at * 1000, (EPOCH_MS + at) * 1000);
                    }
                    core.set_clock(n.link.epoch_ms(), n.link.clock_offset_ms(at * 1000));
                    let outs = core.on_tick(at);
                    h.held.extend(core.quorum_floor());
                    h.agreed.extend(core.agreed_ms().map(|t| (t, core.log().len())));
                    h.execute(app, node, outs);
                    h.maybe_cool(node);
                    h.maybe_compact(app, node);
                    let handshakes = h.nodes[node].link.tick(at * 1000);
                    h.transmit(node, handshakes);
                    h.push(at + h.cfg.timing.tick_ms, Ev::Tick { node, inc });
                }
            }
            Ev::Snapshot { node, inc, from } => h.snapshot(app, node, inc, from),
            Ev::Script(action) => h.script(app, action),
            Ev::App(ev) => app.event(&mut h, ev),
            Ev::End => {
                h.note("scenario over, draining".into());
                h.push(at, Ev::Check);
            }
            Ev::Check => {
                if h.quiescent() && app.quiescent(&h) {
                    h.report.drain_used_ms = Some(at - END_MS);
                    break;
                }
                if at >= END_MS + h.cfg.drain_ms {
                    break;
                }
                h.push(at + 10, Ev::Check);
            }
        }
    }
    h.finish(app)
}

impl<E> Harness<E> {
    fn push(&mut self, at: u64, ev: Ev<E>) {
        self.seq += 1;
        self.heap.push(Item { at, seq: self.seq, ev });
    }

    /// Schedules one of the application's events.
    pub fn push_app(&mut self, at: u64, ev: E) {
        self.push(at, Ev::App(ev));
    }

    /// Adds a line to the timeline (printed at once with `verbose`).
    pub fn note(&mut self, text: String) {
        let line = format!("{:>8.3}s  {text}", self.now as f64 / 1000.0);
        if self.cfg.verbose {
            println!("{line}");
        }
        self.report.timeline.push(line);
    }

    /// Reports a broken rule.
    pub fn problem(&mut self, text: String) {
        self.note(format!("PROBLEM: {text}"));
        self.report.problems.push(text);
    }

    /// All nodes alive and idle, with identical logs.
    fn quiescent(&self) -> bool {
        let first = &self.nodes[0].applied;
        self.nodes.iter().all(|n| n.core.as_ref().is_some_and(|c| c.is_idle()) && n.crashing.is_none() && n.applied == *first)
    }

    /// The nodes that are running.
    pub fn alive(&self) -> Vec<usize> {
        (0..NODES).filter(|&i| self.nodes[i].core.is_some()).collect()
    }

    /// Node `i`'s current incarnation (bumped at every start).
    pub fn inc(&self, i: usize) -> u32 {
        self.nodes[i].disk.inc
    }

    /// Publishes node `i`'s application state digest (see `core::digest`): every frame it
    /// sends from now on carries it.
    pub fn publish_digest(&mut self, i: usize, digest: (Slot, u64)) {
        let n = &mut self.nodes[i];
        n.digests.publish(digest);
        n.link.set_digests(n.digests.recent());
    }

    fn start<A: App<Event = E>>(&mut self, app: &mut A, i: usize) {
        let mut problems = Vec::new();
        let node = &mut self.nodes[i];
        node.disk.inc += 1;
        let (log, recorder, led, promises) = node.disk.recover(&mut problems);
        // The whole log is held again.
        node.checkpoints.clear();
        node.link = link(&self.cfg, i, node.disk.inc);
        let params = CoreParams {
            id: i as NodeId,
            n: NODES,
            seed: self.cfg.seed,
            timing: self.cfg.timing.clone(),
        };
        // The application recovers what its state covered, replays the log
        // from there, and its digests start again.
        node.applied = node.covered[..log.first() as usize].to_vec();
        node.applied.extend(log.held().iter().cloned());
        node.digests = Digests::new(i as NodeId, NODES);
        // The global index carries on across a base as if nothing were dropped.
        let expected: u64 = self.decided.range(..log.first()).map(|(_, (e, _))| e.cmds.len() as u64).sum();
        if log.index_of(log.first()) != Some(expected) {
            problems.push(format!("its log starts at slot {} with index {:?}, but the commands before it number {expected}", log.first(), log.index_of(log.first())));
        }
        let mut core = NodeCore::new(params, node.disk.inc, log, recorder, led, self.now);
        if self.cfg.timing.floor_margin_ms > 0 {
            core.enable_floors(self.cfg.timing.floor_margin_ms, promises);
        }
        node.core = Some(core);
        let node = &mut self.nodes[i];
        node.crashing = None;
        let inc = node.disk.inc;
        let offset = self.rng.below(self.cfg.timing.tick_ms.max(1));
        self.push(self.now + offset, Ev::Tick { node: i, inc });
        if inc > 1 {
            self.report.restarts += 1;
        }
        for p in problems {
            self.problem(format!("n{i}: {p}"));
        }
        let applied: Vec<Entry> = self.nodes[i].applied.clone();
        self.check_history(i, &applied);
        app.started(self, i);
    }

    /// Requests a kill.  With clean kills it happens now; otherwise it takes
    /// effect during the node's next batch of outputs.
    fn kill<A: App<Event = E>>(&mut self, app: &mut A, i: usize) {
        if self.nodes[i].core.is_none() || self.nodes[i].crashing.is_some() {
            return;
        }
        if self.cfg.clean_kills {
            self.crash(app, i);
        } else {
            self.nodes[i].crashing = Some(self.now + CRASH_WAIT_MS);
        }
    }

    /// Adds a core's floor counts to the report (at a kill, and at the end).
    fn count_floors(&mut self, core: &NodeCore) {
        let s = &core.stats;
        for (total, n) in self.report.floors.iter_mut().zip([s.floor_ignored, s.floor_filtered, s.floor_catchups_ignored, s.floor_restarts]) {
            *total += n;
        }
    }

    fn crash<A: App<Event = E>>(&mut self, app: &mut A, i: usize) {
        if let Some(core) = self.nodes[i].core.take() {
            self.count_floors(&core);
            self.report.kills += 1;
            self.nodes[i].crashing = None;
            self.note(format!("kill n{i}"));
            app.crashed(self, i);
        }
    }

    fn restart<A: App<Event = E>>(&mut self, app: &mut A, i: usize) {
        if self.nodes[i].crashing.is_some() {
            self.crash(app, i);
        }
        if self.nodes[i].core.is_none() {
            self.start(app, i);
            self.note(format!("restart n{i} (log {} entries)", self.nodes[i].applied.len()));
        }
    }

    /// The leader of the next slot, as the node with the longest log sees it.
    fn leader(&self) -> Option<usize> {
        let longest = self.alive().into_iter().max_by_key(|&i| self.nodes[i].applied.len())?;
        self.nodes[longest].core.as_ref().map(|c| c.leader_of(c.log().len() as Slot) as usize)
    }

    fn script<A: App<Event = E>>(&mut self, app: &mut A, action: Action) {
        match action {
            Action::Kill(ids) => ids.iter().for_each(|&i| self.kill(app, i)),
            Action::Restart(ids) => ids.iter().for_each(|&i| self.restart(app, i)),
            Action::KillLeader => {
                if let Some(l) = self.leader() {
                    self.note(format!("leader is n{l}"));
                    self.kill(app, l);
                }
            }
            Action::FlapLeader { restart_ms, cut_ms } => {
                if let Some(l) = self.leader() {
                    let hedger = (l + 1) % NODES;
                    self.note(format!("flap leader n{l}: restart in {restart_ms} ms, n{hedger} -> n{l} cut for {cut_ms} ms"));
                    self.kill(app, l);
                    self.links[hedger][l] = false;
                    self.push(self.now + restart_ms, Ev::Script(Action::Restart(vec![l])));
                    self.push(self.now + cut_ms, Ev::Script(Action::HealAll));
                }
            }
            Action::RestartDead => {
                for i in 0..NODES {
                    self.restart(app, i);
                }
            }
            Action::Cut { a, b, one_way } => {
                for &x in &a {
                    for &y in &b {
                        self.links[x][y] = false;
                        if !one_way {
                            self.links[y][x] = false;
                        }
                    }
                }
                self.note(format!("cut {:?} {} {:?}", a, if one_way { "->" } else { "<->" }, b));
            }
            Action::HealAll => {
                if self.links.iter().flatten().any(|l| !l) {
                    self.note("heal all links".into());
                }
                self.links = vec![vec![true; NODES]; NODES];
            }
        }
        let live: Vec<usize> = self.alive().into_iter().filter(|&i| self.nodes[i].crashing.is_none()).collect();
        let q = crate::core::types::quorum(NODES);
        self.note(format!("live: {:?} ({})", live, if live.len() >= q { "quorum" } else { "BELOW QUORUM" }));
    }

    /// Records that `i` applied `entry` at `slot` and checks it against every
    /// earlier decision for that slot.
    fn check_decision(&mut self, i: usize, slot: Slot, entry: &Entry, superseded: Vec<bool>) {
        match self.decided.get(&slot) {
            Some((e, s)) if e != entry || (!s.is_empty() && !superseded.is_empty() && *s != superseded) => {
                self.problem(format!("n{i} applied {:?} at slot {slot}, but {:?} was decided there earlier", ids(entry), ids(e)));
            }
            Some((_, s)) if s.is_empty() && !superseded.is_empty() => {
                self.decided.insert(slot, (entry.clone(), superseded));
            }
            Some(_) => {}
            None => {
                self.report.batch_hist_add(entry.cmds.len());
                self.decided.insert(slot, (entry.clone(), superseded));
            }
        }
    }

    /// A history recovered from disk on restart: entries only (which commands
    /// were superseded is checked when a live node applies them).
    fn check_history(&mut self, i: usize, applied: &[Entry]) {
        for (slot, e) in applied.iter().enumerate() {
            self.check_decision(i, slot as Slot, e, Vec::new());
        }
    }

    /// A snapshot arrives at node `i`, which wanted one from `from` on: from
    /// a live peer whose state is far enough on and whose log continues
    /// it, as the runtime's transfer would bring.  With no such peer yet, it
    /// asks again later.
    fn snapshot<A: App<Event = E>>(&mut self, app: &mut A, i: usize, inc: u32, from: Slot) {
        if self.nodes[i].disk.inc != inc || self.nodes[i].core.is_none() || self.nodes[i].crashing.is_some() {
            return;
        }
        let len = self.nodes[i].core.as_ref().expect("alive").log().len();
        let donor = (0..NODES).filter(|&j| j != i && self.nodes[j].core.is_some()).find(|&j| {
            let log = self.nodes[j].core.as_ref().expect("alive").log();
            let a = self.nodes[j].applied.len() as Slot;
            a >= from && a > len && a >= log.first() && a <= log.len()
        });
        let Some(j) = donor else {
            let at = self.now + 200;
            self.push(at, Ev::Snapshot { node: i, inc, from });
            return;
        };
        let slot = self.nodes[j].applied.len() as Slot;
        let base = self.base_of(j, slot);
        let state = self.nodes[j].applied[..slot as usize].to_vec();
        self.note(format!("n{i} installs a snapshot of n{j} at slot {slot}"));
        let node = &mut self.nodes[i];
        node.applied = state.clone();
        node.covered = state;
        app.install(self, i, j, slot);
        self.nodes[i].disk.compact(base.clone(), false);
        let outs = self.nodes[i].core.as_mut().expect("alive").compact(self.now, base);
        self.report.snapshots += 1;
        let applied = self.nodes[i].applied.clone();
        self.check_history(i, &applied);
        self.execute(app, i, outs);
    }

    /// Uploads item `c` with `content` to every live node, as `Incoming::finish`
    /// does to a quorum before the command naming it is submitted.
    pub fn upload(&mut self, c: Commitment, content: Vec<u8>) {
        for i in self.alive() {
            self.nodes[i].items.insert(c, content.clone());
        }
        self.contents.insert(c, content);
    }

    /// Node `i`'s log's base at `slot` (from its first slot to its length):
    /// from the log itself in the hot window, and below it, as the runtime
    /// does from disk, from the checkpoint below `slot` and the slots
    /// decided after it.
    fn base_of(&self, i: usize, slot: Slot) -> Base {
        let log = self.nodes[i].core.as_ref().expect("alive").log();
        if slot >= log.hot() {
            return log.base_at(slot, |_| false);
        }
        let from = match self.nodes[i].checkpoints.range(..=slot).next_back() {
            Some((_, cp)) if cp.slot > log.first() => cp,
            _ => log.base(),
        };
        let entries: Vec<Entry> = self.decided.range(from.slot..slot).map(|(_, (e, _))| e.clone()).collect();
        from.advance(&entries, |_| false)
    }

    /// Holds only the last two stretches of `cool_every` slots of node `i`'s
    /// log in memory, as the runtime holds its last two segments.
    fn maybe_cool(&mut self, i: usize) {
        let every = self.cfg.cool_every;
        let node = &mut self.nodes[i];
        let Some(core) = node.core.as_mut().filter(|_| every > 0) else { return };
        let log = core.log();
        let target = (log.len() / every).saturating_sub(1) * every;
        if target <= log.hot() {
            return;
        }
        node.checkpoints.insert(log.hot(), log.hot_base().clone());
        core.cool(target, |_| false);
    }

    /// Compacts node `i`'s log, as an application does once its state covers
    /// enough slots: every `compact_every` slots, keeping `keep_slots`, but
    /// never beyond the shortest durable log of any node (dead ones too), so
    /// that no node ever needs a snapshot.
    fn maybe_compact<A: App<Event = E>>(&mut self, app: &mut A, i: usize) {
        let every = self.cfg.compact_every;
        let Some(core) = self.nodes[i].core.as_ref().filter(|_| every > 0 && self.nodes[i].crashing.is_none()) else { return };
        let log = core.log();
        let shortest = if app.snapshots() { Slot::MAX } else { self.nodes.iter().map(|n| n.disk.log_len).min().unwrap_or(0) };
        let upto = shortest.min(app.covered(self, i)).min(self.nodes[i].applied.len() as Slot).min(log.len());
        if upto < log.first() + every + self.cfg.keep_slots {
            return;
        }
        let keep = Keep { slots: self.cfg.keep_slots, ms: 0, bytes: u64::MAX, max_ms: u64::MAX };
        let time_of = |s: Slot| log.time_of(s).or_else(|| (s >= log.first()).then(|| self.base_of(i, s + 1).time));
        let Some(slot) = choose_base(log.first(), upto, &keep, time_of, &[], self.now) else { return };
        let base = self.base_of(i, slot);
        let crash = self.rng.chance(0.3);
        let node = &mut self.nodes[i];
        node.disk.compact(base.clone(), crash);
        node.covered = node.applied[..upto as usize].to_vec();
        let outs = node.core.as_mut().expect("running").compact(self.now, base);
        self.report.compactions += 1;
        self.execute(app, i, outs);
    }

    /// Carries out node `i`'s outputs, in order, as the runtime does (or with every disk
    /// write first): sends go to the network, writes to its disk, decisions to the
    /// application. A node due to be killed dies part-way through.
    pub fn execute<A: App<Event = E>>(&mut self, app: &mut A, i: usize, outs: Vec<Output>) {
        /// One step of carrying out the outputs.  An `Applied` is two steps,
        /// its log append and then its effect on the application and the
        /// clients, so that a kill can fall between them.
        enum Step {
            Out(Output),
            Append { slot: Slot, entry: Entry, flags: Vec<bool> },
            Apply { slot: Slot, index: u64, entry: Entry, superseded: Vec<Option<Dup>> },
            Flush,
        }
        let mut steps = Vec::new();
        for out in outs {
            match out {
                Output::Applied { slot, index, entry, superseded } => {
                    steps.push(Step::Append { slot, entry: entry.clone(), flags: dedupe::flags(&superseded) });
                    steps.push(Step::Apply { slot, index, entry, superseded });
                }
                other => steps.push(Step::Out(other)),
            }
        }
        // Half the time, carry the outputs out as the runtime does: every disk
        // write first, one flush, then the rest.  Otherwise in order, flushing
        // before anything leaves the node, which is all the core relies on.
        let is_write = |s: &Step| matches!(s, Step::Append { .. } | Step::Out(Output::SaveRecorder { .. } | Output::SaveLead { .. } | Output::SavePromise { .. }));
        if self.rng.chance(0.5) {
            let (mut w, rest): (Vec<Step>, Vec<Step>) = steps.into_iter().partition(is_write);
            w.push(Step::Flush);
            w.extend(rest);
            steps = w;
        }
        let writes: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| is_write(s))
            .map(|(k, _)| k + 1)
            .collect();
        let crashing = self.nodes[i].crashing.is_some_and(|by| !writes.is_empty() || self.now >= by);
        if crashing {
            // The process dies after carrying out a prefix of its steps, half
            // the time one ending in a disk write.
            let k = if !writes.is_empty() && self.rng.chance(0.5) {
                writes[self.rng.below(writes.len() as u64) as usize]
            } else {
                self.rng.below(steps.len() as u64 + 1) as usize
            };
            steps.truncate(k);
            self.report.mid_batch_kills += 1;
        }
        for step in steps {
            match step {
                Step::Append { slot, entry, flags } => {
                    let disk = &mut self.nodes[i].disk;
                    assert_eq!(slot, disk.next_slot(), "log appends must be in order");
                    disk.append(slot, &entry, &flags);
                }
                Step::Out(Output::SaveRecorder { slot, isr }) => self.nodes[i].disk.save_recorder(slot, isr),
                Step::Out(Output::SaveLead { slot }) => self.nodes[i].disk.save_led(slot),
                Step::Out(Output::SavePromise { promise }) => self.nodes[i].disk.save_promise(promise),
                Step::Out(Output::ServeFetch { to, start, max }) => {
                    // Cold slots, "read from disk": the decided log's.
                    self.nodes[i].disk.flush();
                    let range = self.nodes[i].core.as_ref().map(|c| (c.log().first(), c.log().hot()));
                    if let Some((first, hot)) = range.filter(|&(first, _)| start >= first) {
                        let _ = first;
                        let end = hot.min(start.saturating_add(max));
                        let entries = crate::core::node::fetch_reply(self.decided.range(start..end).map(|(_, (e, _))| e.clone()));
                        if !entries.is_empty() {
                            self.report.cold_fetches += 1;
                            self.route(i, to as usize, Msg::Entries { start, entries });
                        }
                    }
                }
                Step::Out(Output::Send { to, msg }) => {
                    // Writes are durable before anything leaves the node,
                    // promises included, which every frame then carries.
                    self.nodes[i].disk.flush();
                    if let Some(core) = self.nodes[i].core.as_mut() {
                        let promises = core.own_promises();
                        self.nodes[i].link.set_promises(&promises);
                    }
                    // A leader-priority proposal reaching recorders: the fast
                    // path is only safe if each node sends one value per slot
                    // at that priority, across all its incarnations.
                    if let Msg::Record { slot, p, .. } = &msg
                        && p.priority == LEADER_PRIORITY
                    {
                        let cmds: Vec<CmdId> = p.cmds.iter().map(|c| c.id).collect();
                        if let Some(earlier) = self.led.insert((i, *slot), cmds.clone())
                            && earlier != cmds
                        {
                            self.problem(format!(
                                "n{i} sent {cmds:?} at leader priority for slot {slot}, having already sent {earlier:?}"
                            ));
                        }
                    }
                    self.route(i, to as usize, msg);
                }
                Step::Apply { slot, index, entry, superseded } => {
                    self.nodes[i].disk.flush();
                    assert_eq!(slot, self.nodes[i].applied.len() as Slot, "entries reach the application in order");
                    let flags = dedupe::flags(&superseded);
                    self.check_decision(i, slot, &entry, flags);
                    self.nodes[i].applied.push(entry.clone());
                    app.applied(self, i, slot, index, &entry, &superseded);
                }
                Step::Out(Output::NeedSnapshot { from }) => {
                    if app.snapshots() {
                        // The transfer takes a while (and the node may die meanwhile).
                        let at = self.now + self.rng.range(20, 400);
                        let inc = self.nodes[i].disk.inc;
                        self.push(at, Ev::Snapshot { node: i, inc, from });
                    } else {
                        self.problem(format!("n{i} needs a snapshot at slot {from}, though compaction never passes any node's log"));
                    }
                }
                Step::Out(Output::ReadIndex { nonce, high }) => {
                    self.nodes[i].disk.flush();
                    app.read_index(self, i, nonce, high);
                }
                Step::Out(Output::Note(note)) => {
                    match &note {
                        Note::Decided { round, phase, .. } => {
                            if *round == 1 && *phase == 0 {
                                self.report.fast += 1;
                            } else {
                                self.report.slow += 1;
                            }
                            *self.report.rounds_hist.entry(*round).or_default() += 1;
                        }
                        Note::Proposing { hedged, .. } => {
                            *self.report.proposals.entry(i).or_default() += 1;
                            if *hedged {
                                self.report.hedged += 1;
                            }
                        }
                        Note::Conflict { slot } => self.problem(format!("n{i}: conflicting decision for slot {slot}")),
                        Note::Clock { in_step, .. } => self.report.clock_changes.push((i, *in_step)),
                    }
                    if self.cfg.verbose {
                        self.note(format!("n{i} {note}"));
                    }
                }
                Step::Flush => self.nodes[i].disk.flush(),
                Step::Out(Output::Applied { .. }) => unreachable!("split into Append and Apply"),
            }
        }
        for p in std::mem::take(&mut self.nodes[i].disk.problems) {
            self.problem(format!("n{i}: {p}"));
        }
        if crashing {
            let lost = self.nodes[i].disk.crash(&mut self.rng);
            self.report.lost_writes += lost;
            self.crash(app, i);
        } else {
            self.nodes[i].disk.flush();
        }
    }

    fn route(&mut self, from: usize, to: usize, msg: Msg) {
        // Framed and numbered exactly as the runtime does it.
        let frames = self.nodes[from].link.send(self.now * 1000, to as NodeId, &msg);
        self.transmit(from, frames);
    }

    /// Puts frames from `from` on the (simulated) network.
    fn transmit(&mut self, from: usize, frames: Vec<Out>) {
        for Out { to, stream, bytes } in frames {
            if frame::is_binary(&bytes) && bytes[0] != frame::DATA {
                self.report.handshakes += 1;
            }
            if let Some((h, _)) = frame::DataHeader::parse(&bytes)
                && !self.nonces.insert((h.session, h.stream as u8, h.ctr))
            {
                self.problem(format!("n{from} reused a key and nonce (session {:?}, stream {:?}, counter {})", h.session, h.stream, h.ctr));
            }
            self.send_frame(from, to as usize, stream, bytes);
        }
    }

    fn send_frame(&mut self, from: usize, to: usize, stream: frame::Stream, bytes: Vec<u8>) {
        let (lo, hi) = (self.cfg.latency_min_ms, self.cfg.latency_max_ms.max(self.cfg.latency_min_ms));
        let lat = self.rng.range(lo, hi);
        if !self.links[from][to] {
            self.report.cut += 1;
            return;
        }
        if stream == frame::Stream::Datagram {
            self.report.udp_sent += 1;
            if self.rng.chance(self.cfg.loss) {
                self.report.udp_lost += 1;
                return;
            }
            if self.rng.chance(self.cfg.dup) {
                self.report.udp_duplicated += 1;
                let lat2 = self.rng.range(lo, hi);
                self.push(self.now + lat2, Ev::Deliver { to, from, bytes: bytes.clone(), tcp: false });
            }
            self.push(self.now + lat, Ev::Deliver { to, from, bytes, tcp: false });
        } else {
            // The TCP path: lost if the peer is down, otherwise reliable but
            // slower than a datagram (about three one-way trips).
            self.report.tcp_sent += 1;
            if self.nodes[to].core.is_none() {
                self.report.tcp_refused += 1;
                return;
            }
            self.push(self.now + 3 * lat, Ev::Deliver { to, from, bytes, tcp: true });
        }
    }

    fn finish<A: App<Event = E>>(mut self, app: &mut A) -> SimReport {
        let logs: Vec<Vec<Entry>> = self.nodes.iter().map(|n| n.applied.clone()).collect();
        self.report.log_lens = logs.iter().map(|l| l.len()).collect();
        self.report.rtt_us = self.nodes.iter().map(|n| n.link.rtt_us()).collect();
        let longest = logs.iter().max_by_key(|l| l.len()).cloned().unwrap_or_default();
        let ats = longest.iter().map(|e| e.at as i64 - EPOCH_MS as i64);
        self.report.stamps = ats.clone().min().zip(ats.max());
        // P1: no decided slot a quorum promise covers is stamped below its floor.
        for &(floor, from) in &self.held {
            for (slot, e) in longest.iter().enumerate().skip(from as usize) {
                if e.at < floor {
                    self.report.problems.push(format!("slot {slot} is stamped {}, below the floor {floor} a quorum promised from slot {from}", e.at));
                    break;
                }
            }
        }
        // And no slot after a node reached an agreed time has an effective time before it.
        let mut effective = Vec::with_capacity(longest.len());
        for e in &longest {
            effective.push(e.at.max(effective.last().copied().unwrap_or(0)));
        }
        for &(time, len) in &self.agreed {
            if let Some((slot, t)) = effective.iter().enumerate().skip(len as usize).find(|(_, t)| **t < time) {
                self.report.problems.push(format!("slot {slot}'s effective time {t} is before the agreed time {time} a node reached after slot {}", len.saturating_sub(1)));
            }
        }
        self.report.promises_checked = self.held.len() + self.agreed.len();
        self.report.verdicts = self.nodes.iter().map(|n| n.digests.verdict()).collect();
        if self.cfg.corrupt_digests.is_empty() {
            for (i, v) in self.report.verdicts.iter().enumerate() {
                if *v != Verdict::Agree {
                    self.report.problems.push(format!("n{i}'s state digests: {v:?}"));
                }
            }
        }
        let now = (EPOCH_MS + self.now) as i64;
        self.report.agreed_lag_ms = self.nodes.iter().map(|n| n.core.as_ref().and_then(NodeCore::agreed_ms).map(|t| now - t as i64)).collect();
        let counts: Vec<[u64; 4]> = self
            .nodes
            .iter()
            .filter_map(|n| n.core.as_ref())
            .map(|c| [c.stats.floor_ignored, c.stats.floor_filtered, c.stats.floor_catchups_ignored, c.stats.floor_restarts])
            .collect();
        for c in counts {
            for (total, n) in self.report.floors.iter_mut().zip(c) {
                *total += n;
            }
        }
        for (i, l) in logs.iter().enumerate() {
            if let Some(slot) = l.iter().zip(&longest).position(|(a, b)| a != b) {
                self.report.problems.push(format!("n{i} diverges from the longest log at slot {slot}"));
            }
        }
        // A command may sit in two slots (several proposers can put it into
        // different slots), but it is *applied* at most once: every later
        // copy is marked superseded on every node.
        let mut seen = BTreeSet::new();
        for (slot, (e, sup)) in &self.decided {
            for (k, c) in e.cmds.iter().enumerate() {
                if sup.get(k).copied().unwrap_or(false) {
                    continue;
                }
                if !seen.insert(c.id) {
                    self.report.problems.push(format!("command {} was applied twice (again at slot {slot})", c.id));
                }
            }
        }
        app.finish(&mut self);
        // Blobs: each decided one is held by some node (from which the
        // others would fetch it).
        for (slot, (e, _)) in &self.decided {
            for item in e.items() {
                if !self.nodes.iter().any(|n| n.items.get(&item.c).is_some_and(|d| self.contents.get(&item.c) == Some(d))) {
                    self.report.problems.push(format!("item {} (slot {slot}) is held by no node", item.c));
                }
            }
        }
        self.report.items = self.contents.len() as u64;
        self.report.converged = self.report.drain_used_ms.is_some();
        self.report
    }
}

fn ids(e: &Entry) -> Vec<CmdId> {
    e.cmds.iter().map(|c| c.id).collect()
}
