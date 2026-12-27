//! A whole QuePaxa replica as a sans-IO state machine.
//!
//! [`NodeCore`] coordinates the components, which know nothing of each other:
//!
//! * [`Recorder`]: one [`Isr`] per undecided slot;
//! * [`Proposer`]s: one per slot this node is working on, up to `PIPELINE`
//!   slots beyond the log, started when [`Hedging`] says so;
//! * [`Learner`]: the decided log, what is known to be decided, and
//!   decisions that arrived early;
//! * [`Pending`]: commands taken on but not yet decided;
//! * [`CatchUp`]: fetching entries this node is missing.
//!
//! A slot decides a batch of commands: a proposer takes as many of its
//! pending commands as fit (see `MAX_BATCH_CMDS` and `MAX_BATCH_BYTES`).
//! The leader of slot `k` is the winner of slot `k - PIPELINE`, so the
//! leader can work on `PIPELINE` slots at once, each with its own batch.
//!
//! The runtime (real sockets, or the simulator) calls [`NodeCore::submit`],
//! [`NodeCore::on_message`] and [`NodeCore::on_tick`], passing the current
//! time in milliseconds, and carries out the returned [`Output`]s *in order*.
//! Persistence outputs always precede the messages that depend on them.

use super::base::Base;
use super::catchup::CatchUp;
use super::clock::{in_step, out_of_step, GUARD_MS};
use super::floor::{Floors, Promise};
use super::dedupe::{Dup, Keyed, Recent};
use super::hedging::{Available, Hedging, Source};
use super::isr::Isr;
use super::learner::{Applied, Learned, Learner};
use super::log::Log;
use super::msg::{Answer, Msg, Reply};
use super::params::Timing;
use super::pending::Pending;
use super::proposer::{Outcome, Proposer, FIRST_STEP};
use super::recorder::Recorder;
use super::rng::Rng;
use super::blob::Item;
use super::txt::{Txt, TxtRecord};
use super::types::{
    batch_bytes, command_bytes, quorum, valid_cluster_size, wire_cost, CmdId, Command, Entry, NodeId, Proposal, Slot, CMD_OVERHEAD,
    MAX_BATCH_BYTES, MAX_BATCH_CMDS, MAX_COMMAND_BYTES, MAX_MESSAGE_BYTES, PIPELINE,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub use super::recorder::RECORDER_WINDOW;

/// Maximum number of pending commands forwarded to the leader per retry.
const FORWARD_BATCH: usize = 64;
/// A read-index request still short of a quorum after this long is given up.
pub const READ_INDEX_EXPIRY_MS: u64 = 60_000;
/// Read-index requests in flight at once; a further one fails at once.
pub const MAX_PENDING_READS: usize = 4096;

#[derive(Clone, Debug)]
pub struct CoreParams {
    pub id: NodeId,
    pub n: usize,
    pub seed: u64,
    pub timing: Timing,
}

/// Something the runtime must do, in the order given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    /// Send a message to a peer (never to self).
    Send { to: NodeId, msg: Msg },
    /// Durably save the recorder register for `slot` (needed for safety
    /// across restarts).  Registers for decided slots may be forgotten.
    SaveRecorder { slot: Slot, isr: Isr },
    /// Durably note that this node proposes `slot` at leader priority, before
    /// the proposal is sent.  A later incarnation must never do so again for
    /// a slot still marked, or two values could be decided.  Marks for
    /// decided slots may be forgotten.
    SaveLead { slot: Slot },
    /// Durably save a floor promise before it is sent (see [`super::floor`];
    /// prototype: only when floors are switched on).
    SavePromise { promise: Promise },
    /// `entry` is now part of the log at `slot`: durably append it to the
    /// log file (with which commands are duplicates, so that replay agrees),
    /// then apply it.  Its first command has the
    /// global index `index`.  `superseded[i]` is set when command `i` repeats
    /// an earlier command (its idempotency key, or the very same command
    /// decided again in a later slot): the application must not apply it,
    /// and clients waiting for a repeated key get the earlier command as
    /// their result.
    Applied { slot: Slot, index: u64, entry: Entry, superseded: Vec<Option<Dup>> },
    /// The read-index request `nonce` (from [`NodeCore::read_index`]) is
    /// answered: every slot decided before the request was made is below
    /// `high`, so once this node's log reaches `high` a read of it is
    /// linearisable.  `None`: the request expired, or too many were pending.
    ReadIndex { nonce: u64, high: Option<Slot> },
    /// Every peer heard from lately has compacted its log past this node's,
    /// which ends at `from`: only a snapshot can bring it up to date.  Said
    /// once for each length the log is stuck at.
    NeedSnapshot { from: Slot },
    /// Peer `to` asked for entries from `start` (at most `max`), which are
    /// cold: on disk, not in memory ([`Log::hot`]).  Read them and send
    /// `Msg::Entries { start, entries }`, cut by [`fetch_reply`] (and
    /// ending below `hot`; the peer asks again for the rest).
    ServeFetch { to: NodeId, start: Slot, max: u64 },
    /// Informational event, for logging and statistics.
    Note(Note),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// This node's proposer started work on `slot` with these commands.
    /// `on_behalf`: the node named as proposer instead of this one, which
    /// takes over this slot's lane (see [`NodeCore::lane_heir`]).
    Proposing { slot: Slot, cmds: Vec<CmdId>, leader: bool, hedged: bool, on_behalf: Option<NodeId> },
    /// This node's proposer detected consensus on `slot`.
    Decided { slot: Slot, round: u32, phase: u32 },
    /// A decision for an already-filled slot disagreed with the log: a safety violation.
    Conflict { slot: Slot },
    /// This node's clock moved more than [`GUARD_MS`] from cluster time
    /// (`in_step` false), so it proposes nothing until it is back within it.
    Clock { offset_ms: i64, in_step: bool },
}

impl std::fmt::Display for Note {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Note::Proposing { slot, cmds, leader, hedged, on_behalf } => {
                let what = match cmds.as_slice() {
                    [one] => one.to_string(),
                    [first, .., last] => format!("{} commands {first}..{last}", cmds.len()),
                    [] => "an empty entry".to_string(),
                };
                let how = if *leader { "leader" } else if *hedged { "hedging" } else { "non-leader" };
                match on_behalf {
                    Some(n) => write!(f, "proposing {what} for slot {slot} ({how}, handing the lane to n{n})"),
                    None => write!(f, "proposing {what} for slot {slot} ({how})"),
                }
            }
            Note::Decided { slot, round, phase } => {
                let path = if *round == 1 && *phase == 0 { "fast path" } else { "slow path" };
                write!(f, "decided slot {slot} in round {round} phase {phase} ({path})")
            }
            Note::Conflict { slot } => write!(f, "SAFETY VIOLATION: conflicting decision for slot {slot}"),
            Note::Clock { offset_ms, in_step: false } => write!(
                f,
                "this node's clock is {} s {} the cluster's: it proposes nothing until it is within {} s",
                offset_ms.unsigned_abs() / 1000,
                if *offset_ms < 0 { "ahead of" } else { "behind" },
                GUARD_MS / 1000
            ),
            Note::Clock { in_step: true, .. } => write!(f, "this node's clock is back within {} s of the cluster's", GUARD_MS / 1000),
        }
    }
}

/// The entries of a reply to a `Fetch`, from those asked for, in order: as
/// many as fit in [`MAX_MESSAGE_BYTES`] of commands (but at least one).
pub fn fetch_reply(entries: impl IntoIterator<Item = Entry>) -> Vec<Entry> {
    let mut cost = 0;
    entries
        .into_iter()
        .take_while(|e| {
            let first = cost == 0;
            cost += e.cmds.iter().map(wire_cost).sum::<usize>() + CMD_OVERHEAD;
            first || cost <= MAX_MESSAGE_BYTES
        })
        .collect()
}

/// A command's text for a log line: as it is, or its start and its length.
pub fn preview(text: &str) -> String {
    if text.chars().count() <= 60 {
        text.to_string()
    } else {
        let head: String = text.chars().take(40).collect();
        format!("{head}... ({} bytes)", text.len())
    }
}

/// What [`NodeCore::submit`] did with a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Submitted {
    /// A new command with this id is pending.
    New(CmdId),
    /// A command with the same key is already pending, with this id.
    Pending(CmdId),
    /// A command with the same key was already decided.
    Decided(Keyed),
    /// Not taken on: too large, or too many commands are pending.
    Refused(String),
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub proposals: u64,
    pub hedged_proposals: u64,
    pub fast_decisions: u64,
    pub slow_decisions: u64,
    pub rounds: u64,
    pub retransmits: u64,
    pub catch_ups: u64,
    /// With floors switched on (the prototype): requests this recorder
    /// ignored as stamped below its floor (R2), stale first values left out
    /// of phase 0 (R4a), catch-ups ignored as stale (R4b), and proposals
    /// abandoned as stale (R4c).
    pub floor_ignored: u64,
    pub floor_filtered: u64,
    pub floor_catchups_ignored: u64,
    pub floor_restarts: u64,
}

/// A read-index request waiting for a quorum of replies.
struct PendingRead {
    replied: BTreeSet<NodeId>,
    high: Slot,
    /// Who reported `high` (where to fetch from, if this node is behind it).
    best: NodeId,
    started: u64,
    retry_at: u64,
}

pub struct NodeCore {
    id: NodeId,
    n: usize,
    inc: u32,
    timing: Timing,
    rng: Rng,
    learner: Learner,
    pending: Pending,
    recorder: Recorder,
    proposers: BTreeMap<Slot, Proposer>,
    hedging: Hedging,
    catchup: CatchUp,
    /// Smoothed time for a proposer's step to gather its quorum, in ms.
    rtt_ms: Option<f64>,
    /// When this node last sent each peer anything (`None`: never, in this
    /// incarnation).  A peer is sent a heartbeat only once `heartbeat_ms`
    /// has passed since then.
    last_sent: Vec<Option<u64>>,
    next_forward: u64,
    reads: BTreeMap<u64, PendingRead>,
    next_read: u32,
    /// When a message last arrived from each peer (`None`: never, in this incarnation).
    last_heard: Vec<Option<u64>>,
    local: VecDeque<Msg>,
    out: Vec<Output>,
    /// Short-lived TXT records, this node's and its peers'.
    txt: Txt,
    /// This node's clock when `now` was 0, in ms since the Unix epoch.
    epoch_ms: u64,
    /// What to add to this node's clock for cluster time (see
    /// [`super::clock`]); `None`: not yet known.
    clock_offset_ms: Option<i64>,
    /// Floor promises, with the margin below cluster time they are made
    /// at, when switched on (the prototype: see [`super::floor`]).
    floors: Option<(u64, Floors)>,
    pub stats: Stats,
}

impl NodeCore {
    /// Creates a replica from its persisted state.  `inc` must differ on
    /// every restart; `led` holds the lead marks recovered from disk.
    pub fn new(params: CoreParams, inc: u32, log: Log, recorder: BTreeMap<Slot, Isr>, led: BTreeSet<Slot>, now: u64) -> Self {
        assert!(valid_cluster_size(params.n), "a cluster needs an odd number of nodes (1, 3, 5, ...), not {}", params.n);
        assert!((params.id as usize) < params.n, "node id out of range");
        let len = log.len();
        let mut hedging = Hedging::new(now, led);
        hedging.prune(len);
        NodeCore {
            id: params.id,
            n: params.n,
            inc,
            rng: Rng::from_key(&[params.seed, params.id as u64, inc as u64]),
            timing: params.timing,
            learner: Learner::new(log),
            pending: Pending::new(params.id, inc),
            recorder: Recorder::new(recorder, len),
            proposers: BTreeMap::new(),
            hedging,
            catchup: CatchUp::new(now),
            rtt_ms: None,
            last_sent: vec![None; params.n],
            next_forward: now,
            reads: BTreeMap::new(),
            next_read: 0,
            last_heard: vec![None; params.n],
            local: VecDeque::new(),
            out: Vec::new(),
            txt: Txt::new(params.id, params.n, inc),
            // Until the first `set_clock`, its own clock (which tests rely on).
            epoch_ms: 0,
            clock_offset_ms: Some(0),
            floors: None,
            stats: Stats::default(),
        }
    }

    /// Switches on floor promises (see [`super::floor`]), made `margin_ms`
    /// below cluster time; `own` are the promises recovered from the WAL.
    /// The runtime and the simulator do so when `Timing::floor_margin_ms`
    /// isn't 0.
    pub fn enable_floors(&mut self, margin_ms: u64, own: Vec<Promise>) {
        self.floors = Some((margin_ms, Floors::new(self.id, self.n, own)));
    }

    /// This node's floor promises in force, for the link to put in every
    /// frame: call it only after the outputs that saved them were flushed.
    /// It also lets them count towards this node's quorum floors, which
    /// a promise lost in a crash must never have done.
    pub fn own_promises(&mut self) -> Vec<Promise> {
        let Some((_, floors)) = self.floors.as_mut() else { return Vec::new() };
        floors.durable();
        floors.own().to_vec()
    }

    /// Promises a peer's frame carried (from the link).
    pub fn heard_promises(&mut self, from: NodeId, promises: Vec<Promise>) {
        if let Some((_, floors)) = self.floors.as_mut() {
            for p in promises {
                floors.heard(from, p);
            }
        }
    }

    /// Agreed time after this node's log, in ms since the Unix epoch, in
    /// whole [`super::floor::AGREED_TIME_UNIT_MS`] units: every later slot
    /// is stamped at or after it, the same on every node that reaches it.
    /// `None` with floors switched off.
    pub fn agreed_ms(&self) -> Option<u64> {
        let (_, floors) = self.floors.as_ref()?;
        let log = self.learner.log();
        let len = log.len();
        let last = len.checked_sub(1).and_then(|s| log.time_of(s)).unwrap_or(0);
        Some(floors.agreed(len, last))
    }

    /// The best quorum promise this node holds, with floors switched on.
    pub fn quorum_floor(&self) -> Option<Promise> {
        self.floors.as_ref().and_then(|(_, f)| f.quorum())
    }

    /// Makes a floor promise when cluster time has moved on, after
    /// abandoning proposals whose values are stale (R4c: hedging proposes
    /// again, freshly stamped, and never at leader priority, as the slot
    /// keeps its lead mark).
    fn tick_floors(&mut self, now: u64) {
        let Some((margin, floors)) = self.floors.as_mut() else { return };
        let stale: Vec<Slot> = self.proposers.iter().filter(|(s, p)| floors.stale(**s, p.stamp())).map(|(s, _)| *s).collect();
        for slot in stale {
            self.proposers.remove(&slot);
            self.stats.floor_restarts += 1;
        }
        let len = self.learner.log().len();
        floors.prune(len);
        if !in_step(self.clock_offset_ms) {
            return;
        }
        let from = self.recorder.max_slot().map_or(len, |s| (s + 1).max(len)).max(floors.peers_bound());
        let floor = (self.epoch_ms + now).saturating_add_signed(self.clock_offset_ms.unwrap_or(0)).saturating_sub(*margin);
        if let Some(promise) = floors.promise(floor, from, (*margin / 2).max(1)) {
            // Durable before any frame carries it: the runtime and the
            // simulator flush, then hand the link `own_promises`.
            self.out.push(Output::SavePromise { promise });
        }
    }

    /// The clock, as the link measures it: `epoch_ms` is this node's clock
    /// when `now` was 0, and `offset_ms` what to add to it for cluster time
    /// (`None` until a quorum's clocks are heard).  The runtime and the
    /// simulator call this before handing over events.
    pub fn set_clock(&mut self, epoch_ms: u64, offset_ms: Option<i64>) {
        let was = out_of_step(self.clock_offset_ms);
        (self.epoch_ms, self.clock_offset_ms) = (epoch_ms, offset_ms);
        if let Some(offset_ms) = offset_ms
            && out_of_step(offset_ms.into()) != was
        {
            self.out.push(Output::Note(Note::Clock { offset_ms, in_step: was }));
        }
    }

    /// Cluster time at `now`, in ms since the Unix epoch: what this node
    /// stamps its proposals with.
    pub fn cluster_ms(&self, now: u64) -> u64 {
        (self.epoch_ms + now).saturating_add_signed(self.clock_offset_ms.unwrap_or(0))
    }

    /// What this node adds to its clock for cluster time, in ms; `None`:
    /// not yet known.
    pub fn clock_offset_ms(&self) -> Option<i64> {
        self.clock_offset_ms
    }

    /// Whether this node knows cluster time, and its clock is within
    /// [`GUARD_MS`] of it.  Otherwise it proposes nothing, so its clock can't
    /// move the cluster's time.
    pub fn in_step(&self) -> bool {
        in_step(self.clock_offset_ms)
    }

    pub fn id(&self) -> NodeId {
        self.id
    }

    /// This incarnation's number, which every frame this node sends carries.
    pub fn inc(&self) -> u32 {
        self.inc
    }

    pub fn log(&self) -> &Log {
        self.learner.log()
    }

    pub fn recent(&self) -> &Recent {
        self.learner.recent()
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// The longest log this node knows exists: its own, or one a peer reported.
    pub fn known_len(&self) -> u64 {
        self.catchup.peer_len().max(self.learner.log().len())
    }

    /// True when this node holds no pending commands and is not proposing.
    pub fn is_idle(&self) -> bool {
        self.pending.is_empty() && self.proposers.is_empty()
    }

    /// One more than the highest slot this node has recorded a value for, or
    /// knows to be decided (in its log, or waiting for a gap to close).
    pub fn high_water(&self) -> Slot {
        let len = self.learner.log().len();
        let above = self.recorder.max_slot().into_iter().chain(self.learner.max_buffered()).max();
        above.map_or(len, |s| len.max(s + 1))
    }

    /// Starts a read-index request: asks every peer for its
    /// [`high_water`](Self::high_water) and, once a quorum (this node
    /// included) has answered, emits [`Output::ReadIndex`] with the highest.
    ///
    /// Why that suffices: a slot decided before the request was made was
    /// recorded (or learnt as decided) by a quorum of recorders, and any two
    /// quorums share a node, so some reply covers it.  Waiting until the log
    /// reaches the answer therefore makes a following read linearisable,
    /// without adding anything to the log.
    pub fn read_index(&mut self, now: u64) -> (u64, Vec<Output>) {
        let nonce = ((self.inc as u64) << 32) | self.next_read as u64;
        self.next_read = self.next_read.wrapping_add(1);
        let high = self.high_water();
        if quorum(self.n) <= 1 {
            self.out.push(Output::ReadIndex { nonce, high: Some(high) });
        } else if self.reads.len() >= MAX_PENDING_READS {
            self.out.push(Output::ReadIndex { nonce, high: None });
        } else {
            let replied = BTreeSet::from([self.id]);
            self.reads.insert(nonce, PendingRead { replied, high, best: self.id, started: now, retry_at: now + self.timing.retry_ms });
            self.broadcast(Msg::ReadIndex { nonce });
        }
        (nonce, self.drain(now))
    }

    /// The hedging delay in force: the configured one, or with adaptive
    /// hedging four measured round trips, kept between a tenth of the
    /// configured delay and the configured delay.
    pub fn hedge_delay(&self) -> u64 {
        let max = self.timing.hedge_delay_ms;
        match self.rtt_ms {
            Some(rtt) if self.timing.adaptive_hedging => ((4.0 * rtt).round() as u64).clamp((max / 10).max(1), max.max(1)),
            _ => max,
        }
    }

    /// The smoothed round-trip time, once measured.
    pub fn rtt_ms(&self) -> Option<f64> {
        self.rtt_ms
    }

    /// The leader of slot `k` is the proposer that won slot `k - PIPELINE`.
    pub fn leader_of(&self, slot: Slot) -> NodeId {
        self.learner.leader_of(slot, self.n)
    }

    /// The node a leader filling its slot with an empty entry, or a hedger
    /// proposing its own commands, names as the proposer, so that it, not
    /// this node, leads the slot `PIPELINE` later: the node leading the most
    /// slots of the window (the lowest id on a tie), if heard from within
    /// `within_ms`; else this node.
    ///
    /// Leadership is per lane (`slot mod PIPELINE`), and a lane changes hands
    /// only when its slot is won by another node, so faults leave the lanes
    /// split between nodes.  A minority leader then puts its own commands in
    /// its next slot, up to `PIPELINE` ahead, and every slot below has to be
    /// filled with an empty entry.  Handing over a lane whenever its leader
    /// has nothing for it gathers the lanes back onto one node.
    ///
    /// Safe: only the slot's leader sends at priority `H`, and proposals are
    /// totally ordered whatever their proposer field.
    pub fn lane_heir(&self, now: u64, within_ms: u64) -> NodeId {
        let len = self.learner.log().len();
        let mut count = vec![0usize; self.n];
        for s in len..len + PIPELINE {
            count[self.leader_of(s) as usize] += 1;
        }
        let heir = (0..self.n).max_by_key(|&j| (count[j], std::cmp::Reverse(j))).unwrap_or(0) as NodeId;
        let recent = self.last_heard[heir as usize].is_some_and(|t| now.saturating_sub(t) <= within_ms);
        if heir == self.id || recent { heir } else { self.id }
    }

    /// The current leader: that of the first undecided slot, which is where
    /// this node forwards submissions (unless it leads a slot itself).
    pub fn leader(&self) -> NodeId {
        self.leader_of(self.learner.log().len())
    }

    /// When a message (of any kind, heartbeats included) last arrived from
    /// each peer, indexed by node id.  `None`: not since this node started.
    /// This node's own entry is always `None`.
    pub fn last_heard(&self) -> &[Option<u64>] {
        &self.last_heard
    }

    /// A client asks this node to append `text`.  With a `key`, a repeat of a
    /// command still pending or already decided is answered with that
    /// command instead of being appended again.
    pub fn submit(&mut self, now: u64, text: String, key: Option<String>) -> (Submitted, Vec<Output>) {
        self.submit_with(now, text, key, Vec::new())
    }

    /// Submits a command that refers to items already held by a quorum.
    pub fn submit_with(&mut self, now: u64, text: String, key: Option<String>, items: Vec<Item>) -> (Submitted, Vec<Output>) {
        let probe = Command { id: CmdId { node: 0, inc: 0, seq: 0 }, key: key.clone(), text: String::new(), items: items.clone() };
        let bytes = text.len() + command_bytes(&probe);
        if bytes > MAX_COMMAND_BYTES {
            let why = format!("a command may have at most {MAX_COMMAND_BYTES} bytes of text, key and items, not {bytes}");
            return (Submitted::Refused(why), self.drain(now));
        }
        if let Some(k) = &key {
            if let Some(d) = self.learner.recent().key(k) {
                return (Submitted::Decided(d), self.drain(now));
            }
            if let Some(id) = self.pending.key_pending(k) {
                return (Submitted::Pending(id), self.drain(now));
            }
        }
        if !self.pending.has_room(bytes) {
            return (Submitted::Refused("too many commands are pending: try again later".into()), self.drain(now));
        }
        let cmd = self.pending.create(text, key, items);
        let id = cmd.id;
        self.add_pending(now, cmd.clone());
        if let Some(leader) = self.forward_to() {
            self.pending.forwarded(std::slice::from_ref(&cmd), now);
            self.send(leader, Msg::Forward { cmds: vec![cmd] });
            self.next_forward = now + self.timing.retry_ms;
        }
        self.flush(now);
        (Submitted::New(id), self.drain(now))
    }

    /// Where to forward pending commands: the leader of the first undecided
    /// slot, unless this node leads some slot of the window itself.
    fn forward_to(&self) -> Option<NodeId> {
        let len = self.learner.log().len();
        if (len..len + PIPELINE).any(|s| self.leader_of(s) == self.id) {
            return None;
        }
        Some(self.leader_of(len))
    }

    /// Replaces this node's short-lived TXT records (see [`super::txt`]),
    /// which every peer's DNS then serves too; the answer is their
    /// generation, for [`Txt::acked`].
    pub fn set_txt(&mut self, now: u64, records: Vec<TxtRecord>) -> (Result<u64, String>, Vec<Output>) {
        let generation = self.txt.set(now, records);
        if generation.is_ok() {
            self.send_txt(now);
        }
        (generation, self.drain(now))
    }

    /// The short-lived TXT records, this node's and its peers'.
    pub fn txt(&self) -> &Txt {
        &self.txt
    }

    fn send_txt(&mut self, now: u64) {
        for (to, m) in self.txt.due(now, self.timing.retry_ms) {
            self.send(to, m);
        }
    }

    pub fn on_message(&mut self, now: u64, from: NodeId, msg: Msg) -> Vec<Output> {
        if (from as usize) < self.n {
            if from != self.id {
                self.last_heard[from as usize] = Some(now);
            }
            self.handle(now, from, msg);
            self.flush(now);
        }
        self.drain(now)
    }

    pub fn on_tick(&mut self, now: u64) -> Vec<Output> {
        // A heartbeat goes only to a peer that has been sent nothing else for
        // `heartbeat_ms` (any message tells it this node is alive).  The
        // first to each peer after starting is a hello, which the peer always
        // answers, so that this node hears at once from every peer, and from
        // one whose log is longer catches up at once (see `Msg::Status`).
        let len = self.learner.log().len();
        for j in 0..self.n as NodeId {
            match self.last_sent[j as usize] {
                _ if j == self.id => {}
                None => self.send(j, Msg::Status { len, hello: true }),
                Some(t) if now >= t + self.timing.heartbeat_ms => self.send(j, Msg::Status { len, hello: false }),
                Some(_) => {}
            }
        }
        let retry_ms = self.timing.retry_ms;
        let mut sends = Vec::new();
        for prop in self.proposers.values_mut() {
            if now >= prop.retry_at {
                sends.extend(prop.retransmit(now, retry_ms));
            }
        }
        self.stats.retransmits += sends.len() as u64;
        for (to, m) in sends {
            self.send(to, m);
        }
        if !self.pending.is_empty()
            && now >= self.next_forward
            && let Some(leader) = self.forward_to()
        {
            self.next_forward = now + retry_ms;
            let cmds = self.pending.batch(FORWARD_BATCH);
            self.pending.forwarded(&cmds, now);
            self.send(leader, Msg::Forward { cmds });
        }
        self.tick_reads(now);
        self.send_txt(now);
        self.tick_floors(now);
        self.flush(now);
        self.drain(now)
    }

    /// Retransmits read-index requests to peers that have not answered, and
    /// gives up on those that have waited too long.
    fn tick_reads(&mut self, now: u64) {
        let retry_ms = self.timing.retry_ms;
        let mut sends = Vec::new();
        let mut expired = Vec::new();
        for (&nonce, r) in self.reads.iter_mut() {
            if now >= r.started + READ_INDEX_EXPIRY_MS {
                expired.push(nonce);
            } else if now >= r.retry_at {
                r.retry_at = now + retry_ms;
                sends.extend((0..self.n as NodeId).filter(|j| !r.replied.contains(j)).map(|j| (j, nonce)));
            }
        }
        for nonce in expired {
            self.reads.remove(&nonce);
            self.out.push(Output::ReadIndex { nonce, high: None });
        }
        for (to, nonce) in sends {
            self.send(to, Msg::ReadIndex { nonce });
        }
    }

    // ----- internals -----

    /// Hands over the outputs, noting when each peer was last sent something.
    fn drain(&mut self, now: u64) -> Vec<Output> {
        for o in &self.out {
            if let Output::Send { to, .. } = o
                && let Some(t) = self.last_sent.get_mut(*to as usize)
            {
                *t = Some(now);
            }
        }
        std::mem::take(&mut self.out)
    }

    fn send(&mut self, to: NodeId, msg: Msg) {
        if to == self.id {
            self.local.push_back(msg);
        } else {
            self.out.push(Output::Send { to, msg });
        }
    }

    fn broadcast(&mut self, msg: Msg) {
        for j in 0..self.n as NodeId {
            if j != self.id {
                self.out.push(Output::Send { to: j, msg: msg.clone() });
            }
        }
    }

    /// Processes self-addressed messages and starts proposals until quiescent.
    fn flush(&mut self, now: u64) {
        loop {
            while let Some(m) = self.local.pop_front() {
                self.handle(now, self.id, m);
            }
            if !self.maybe_start(now) {
                break;
            }
        }
    }

    fn add_pending(&mut self, now: u64, cmd: Command) {
        if let Some(was_empty) = self.pending.add(cmd, self.learner.recent())
            && was_empty
        {
            self.hedging.had_nothing_until(now);
        }
    }

    fn handle(&mut self, now: u64, from: NodeId, msg: Msg) {
        match msg {
            Msg::Record { slot, step, p, pid } => self.on_record(now, from, slot, step, p, pid),
            Msg::Recorded { slot, req, step, first, agg, pid } => self.on_recorded(now, from, slot, Answer { req, step, first, agg }, pid),
            Msg::Decided { slot, entry } => self.learn(now, slot, entry, Some(from)),
            // Files are the runtime's business.
            Msg::Bulk(_) => {}
            Msg::Forward { cmds } => {
                // A full queue drops the rest; the sender forwards them again later.
                for cmd in cmds {
                    let bytes = command_bytes(&cmd);
                    if bytes <= MAX_COMMAND_BYTES && self.pending.has_room(bytes) {
                        self.add_pending(now, cmd);
                    }
                }
            }
            Msg::Status { len, hello } => {
                if hello {
                    self.txt.on_hello(now, from);
                }
                self.catchup.peer_reported(from, len);
                let mine = self.learner.log().len();
                if len > mine && self.catchup.may_request(now) {
                    self.request_fetch(now, from);
                }
                // Answer a hello (the peer has just started, and may not have
                // heard from this node), and a peer that is behind (so that
                // it fetches now rather than at this node's next heartbeat).
                // The answer is never a hello, and only the longer log answers
                // an ordinary heartbeat, so this cannot go back and forth.
                if hello || len < mine {
                    self.send(from, Msg::Status { len: mine, hello: false });
                }
            }
            Msg::ReadIndex { nonce } => {
                let high = self.high_water();
                self.send(from, Msg::ReadIndexReply { nonce, high });
            }
            Msg::ReadIndexReply { nonce, high } => {
                let q = quorum(self.n);
                if let Some(r) = self.reads.get_mut(&nonce) {
                    r.replied.insert(from);
                    if high > r.high {
                        (r.high, r.best) = (high, from);
                    }
                    if r.replied.len() >= q {
                        let (high, best) = (r.high, r.best);
                        self.reads.remove(&nonce);
                        self.out.push(Output::ReadIndex { nonce, high: Some(high) });
                        // The reader now waits for the log to reach `high`.
                        // If this node missed a decision, nothing else may
                        // reveal the gap until a heartbeat, so ask now (a
                        // peer with nothing more to give sends nothing).
                        if high > self.learner.log().len() && best != self.id && self.catchup.may_request(now) {
                            self.request_fetch(now, best);
                        }
                    }
                }
            }
            Msg::Fetch { start, .. } if start < self.learner.log().first() => {
                let log = self.learner.log();
                self.send(from, Msg::Compacted { base: log.first(), len: log.len() });
            }
            Msg::Fetch { start, max } => {
                // At most our own fetch_batch entries, and MAX_MESSAGE_BYTES
                // of commands, whatever was asked for (but at least one entry).
                let log = self.learner.log();
                let max = max.min(self.timing.fetch_batch).max(1);
                if start < log.hot() {
                    // Cold: the runtime reads them from disk.
                    self.out.push(Output::ServeFetch { to: from, start, max });
                    return;
                }
                let end = log.len().min(start.saturating_add(max));
                let entries = fetch_reply(log.range(start, end).iter().cloned());
                if !entries.is_empty() {
                    self.send(from, Msg::Entries { start, entries });
                }
            }
            Msg::Entries { start, entries } => {
                self.catchup.reply_received(now);
                let got = !entries.is_empty();
                for (i, e) in entries.into_iter().enumerate() {
                    self.learn(now, start + i as Slot, e, None);
                }
                // Still behind: ask the same peer for the next batch at once,
                // rather than waiting for the next heartbeat.  A peer with
                // nothing more sends nothing, which ends this.
                if got && self.learner.log().len() < self.catchup.peer_len() {
                    self.request_fetch(now, from);
                }
            }
            Msg::Txt { generation, records } => {
                if let Some(ack) = self.txt.on_txt(now, from, generation, records) {
                    self.send(from, ack);
                }
            }
            Msg::TxtAck { generation } => self.txt.on_ack(from, generation),
            Msg::Compacted { base, len } => {
                self.catchup.reply_received(now);
                self.catchup.peer_reported(from, len);
                self.catchup.compacted(from, base);
                if base > self.learner.log().len() {
                    self.request_fetch(now, from);
                }
            }
        }
    }

    /// Fetches what follows this node's log from `from`, or, if `from` has
    /// compacted past it, from another peer heard from lately that hasn't
    /// and has reported a longer log.  With none left, says that this node
    /// needs a snapshot.
    fn request_fetch(&mut self, now: u64, from: NodeId) {
        let my_len = self.learner.log().len();
        let to = if self.catchup.past(from, my_len) {
            let lately = self.timing.heartbeat_ms.saturating_mul(4).max(self.timing.retry_ms);
            let alive = |j: NodeId| self.last_heard[j as usize].is_some_and(|t| now.saturating_sub(t) <= lately);
            let useful = |j: NodeId| alive(j) && !self.catchup.past(j, my_len) && self.catchup.len_of(j) > my_len;
            match (0..self.n as NodeId).find(|&j| j != self.id && useful(j)) {
                Some(j) => j,
                None => {
                    if self.catchup.want_snapshot(my_len) {
                        self.out.push(Output::NeedSnapshot { from: my_len });
                    }
                    return;
                }
            }
        } else {
            from
        };
        let m = self.catchup.request(now, self.timing.retry_ms, my_len, self.timing.fetch_batch);
        self.send(to, m);
    }

    /// Drops the log below `base.slot`.  `base` is this node's own
    /// [`Log::base_at`] that slot, once its application's state covers every
    /// slot below it; or a base a snapshot brought, once the application has
    /// installed that snapshot: then registers, proposers and hedging state
    /// below it go, pending commands it decided are answered, and buffered
    /// decisions that now follow the log are applied.
    /// Drops the log entries held below `slot` from memory: the runtime has
    /// closed the log segment that ends there, and reads those slots from
    /// disk from now on (see [`Log::cool`]).
    pub fn cool(&mut self, slot: Slot, left_out: impl Fn(&crate::core::blob::Commitment) -> bool) {
        self.learner.cool(slot, left_out);
    }

    pub fn compact(&mut self, now: u64, base: Base) -> Vec<Output> {
        let beyond = base.slot > self.learner.log().len();
        let applied = self.learner.compact(base);
        if beyond {
            // Ask every peer how far it has got, so that this node fetches
            // what follows at once rather than at the next heartbeat.
            let len = self.learner.log().len();
            self.broadcast(Msg::Status { len, hello: true });
        }
        let recent = self.learner.recent().clone();
        self.pending.drop_decided(&recent);
        for a in applied {
            self.applied(a);
        }
        self.advanced(now);
        self.flush(now);
        self.drain(now)
    }

    fn on_record(&mut self, now: u64, from: NodeId, slot: Slot, step: u32, p: Proposal, pid: u64) {
        let len = self.learner.log().len();
        if let Some(entry) = self.learner.log().get(slot).cloned() {
            self.send(from, Msg::Decided { slot, entry });
            return;
        }
        // Decided, but compacted away (or cold, on disk only): say how long
        // the log is, so the proposer catches up instead.
        if slot < self.learner.log().hot() {
            self.send(from, Msg::Status { len, hello: false });
            return;
        }
        // A proposer only proposes within `PIPELINE` of its own log length,
        // so this is evidence of a log that long.  Far beyond ours, it is a
        // reason to catch up, not to create recorder state.
        self.catchup.saw_len(slot.saturating_sub(PIPELINE - 1));
        if !Recorder::in_window(len, slot) {
            if self.catchup.may_request(now) {
                self.request_fetch(now, from);
            }
            return;
        }
        // R2: below this recorder's floor, ignored, as if lost.
        if let Some((_, floors)) = &self.floors
            && p.stamp < floors.floor(slot)
        {
            self.stats.floor_ignored += 1;
            return;
        }
        let r = self.recorder.record(slot, step, p);
        if r.advanced {
            self.hedging.progress(slot, now);
        }
        if r.changed {
            self.out.push(Output::SaveRecorder { slot, isr: r.isr });
        }
        self.send(from, Msg::Recorded { slot, req: step, step: r.step, first: r.first, agg: r.agg, pid });
    }

    fn on_recorded(&mut self, now: u64, from: NodeId, slot: Slot, a: Answer<Reply>, pid: u64) {
        let retry_ms = self.timing.retry_ms;
        let Some(prop) = self.proposers.get_mut(&slot) else { return };
        // An answer to another proposer's request (one this node started
        // before restarting, or has since abandoned for the slot) says
        // nothing about this one's value, and its elided commands are not
        // this one's: as if lost.
        if pid != prop.pid() {
            return;
        }
        // Replies may omit commands equal to the request's; a reply to a
        // request too old to remember is useless.
        let (first, agg) = match (a.first.map(|r| prop.resolve(a.req, r)), a.agg.map(|r| prop.resolve(a.req, r))) {
            (Some(None), _) | (_, Some(None)) => return,
            (f, a) => (f.flatten(), a.flatten()),
        };
        let floor = self.floors.as_ref().map_or(0, |(_, f)| f.quorum_floor_at(slot));
        let progress = prop.on_reply(from, Answer { req: a.req, step: a.step, first, agg }, &mut self.rng, now, retry_ms, floor);
        self.stats.catch_ups += progress.caught_up as u64;
        self.stats.floor_filtered += progress.stale_filtered as u64;
        self.stats.floor_catchups_ignored += progress.stale_catch_up as u64;
        if let Some(rt) = progress.round_trip {
            let rt = rt as f64;
            self.rtt_ms = Some(self.rtt_ms.map_or(rt, |old| 0.8 * old + 0.2 * rt));
        }
        for (to, m) in progress.sends {
            self.send(to, m);
        }
        if let Outcome::Decided { p, step } = progress.outcome {
            self.proposers.remove(&slot);
            if step == FIRST_STEP {
                self.stats.fast_decisions += 1;
            } else {
                self.stats.slow_decisions += 1;
            }
            self.stats.rounds += (step / 4) as u64;
            self.out.push(Output::Note(Note::Decided { slot, round: step / 4, phase: step % 4 }));
            let entry = Entry::from_proposal(&p);
            self.learn(now, slot, entry.clone(), None);
            self.broadcast(Msg::Decided { slot, entry });
        }
    }

    fn learn(&mut self, now: u64, slot: Slot, entry: Entry, src: Option<NodeId>) {
        match self.learner.learn(slot, entry) {
            Learned::Known { conflict } => {
                if conflict {
                    self.out.push(Output::Note(Note::Conflict { slot }));
                }
            }
            Learned::Buffered => {
                // Decided, though not yet in our log: nothing more to propose there.
                self.proposers.remove(&slot);
                if let Some(src) = src
                    && self.catchup.may_request(now)
                {
                    self.request_fetch(now, src);
                }
            }
            Learned::Applied(applied) => {
                for a in applied {
                    self.applied(a);
                }
                self.advanced(now);
            }
        }
    }

    /// The log grew: forget recorder state, lead marks and proposers for decided slots.
    fn advanced(&mut self, now: u64) {
        let len = self.learner.log().len();
        self.recorder.prune(len);
        self.proposers = self.proposers.split_off(&len);
        self.hedging.prune(len);
        self.hedging.decided(now);
    }

    fn applied(&mut self, a: Applied) {
        let Applied { slot, index, entry, superseded } = a;
        self.pending.decided(&entry);
        self.out.push(Output::Applied { slot, index, entry, superseded });
    }

    /// Commands not to put into a new batch: those this node is proposing in
    /// some slot right now, and those in decisions waiting to be applied.
    fn in_flight(&self) -> BTreeSet<CmdId> {
        let proposing = self.proposers.values().flat_map(|p| p.cmds().iter().map(|c| c.id));
        proposing.chain(self.learner.buffered_ids()).collect()
    }

    /// Starts a proposer on one slot of the window if [`Hedging`] says so.
    /// Returns true if one was started (the caller loops).
    fn maybe_start(&mut self, now: u64) -> bool {
        if !self.in_step() {
            return false;
        }
        let len = self.learner.log().len();
        let hedge = self.hedge_delay();
        // A slot below one that is already decided (or being worked on) must
        // not stay empty, or the log could never advance: it is filled with
        // an empty entry if nothing else.
        let highest = self.learner.max_buffered().into_iter().chain(self.recorder.max_slot()).max();
        // Unchanged within this call: it returns as soon as a proposer starts.
        let in_flight = self.in_flight();
        for slot in len..len + PIPELINE {
            if self.proposers.contains_key(&slot) || self.learner.has_buffered(slot) {
                continue;
            }
            let leader = self.leader_of(slot);
            let rank = ((self.id + self.n as NodeId - leader) % self.n as NodeId) as u64;
            // Own commands go to any slot of the window when leading, but
            // only to the first undecided slot when hedging, so that hedgers
            // do not scatter the same commands across several slots.  An
            // additional slot (one beyond the first with a proposer) is only
            // opened for a batch at least half full, so that pipelining does
            // not defeat batching under moderate load.
            // A leader leaves commands it forwarded recently to their recipient.
            let grace = if rank == 0 { hedge } else { 0 };
            // A hedger holds its own commands until a resent forward has had
            // time to reach the leader: hedging after a single lost forward
            // would take the slot, and its lane, from a live leader.
            let hold = if rank > 0 { self.timing.retry_ms + hedge } else { 0 };
            let mut own = if rank == 0 || slot == len { self.pending.proposal_batch(&in_flight, now, grace, hold) } else { Vec::new() };
            let additional = !self.proposers.is_empty();
            if additional && !own.is_empty() && own.len() < MAX_BATCH_CMDS / 2 && batch_bytes(&own) < MAX_BATCH_BYTES / 2 {
                own.clear();
            }
            // Preference: own commands, then the value the recorder already
            // holds for the slot, then (for a gap) an empty entry.
            let gap = highest.is_some_and(|h| slot < h);
            if gap {
                self.hedging.gap(slot, now);
            }
            let recorded = self.recorder.first(slot);
            let available = Available { own: !own.is_empty(), recorded: recorded.is_some(), gap };
            let Some(choice) = self.hedging.choose(now, slot, rank, hedge, available) else {
                continue;
            };
            let cmds = match choice.source {
                Source::Own => own,
                Source::Recorded => recorded.map(|f| f.cmds.clone()).unwrap_or_default(),
                Source::Empty => Vec::new(),
            };
            self.stats.proposals += 1;
            if choice.hedged {
                self.stats.hedged_proposals += 1;
            }
            // A leader with nothing for its slot hands the lane on.  So does
            // a hedger proposing its own commands, if it heard from the heir
            // within its hedging wait (so the heir is alive); otherwise the
            // leader may be dead, and the hedger takes the lane.
            let by = match choice.source {
                Source::Empty if !choice.hedged => self.lane_heir(now, PIPELINE * self.timing.hedge_delay_ms),
                Source::Own if choice.hedged => self.lane_heir(now, rank * hedge),
                _ => self.id,
            };
            let on_behalf = (by != self.id).then_some(by);
            let ids = cmds.iter().map(|c| c.id).collect();
            self.out.push(Output::Note(Note::Proposing { slot, cmds: ids, leader: choice.leader, hedged: choice.hedged, on_behalf }));
            if choice.leader {
                // On disk before any recorder hears of it, so a restart
                // cannot propose another value at leader priority here;
                // and remembered here, so neither can this incarnation.
                self.out.push(Output::SaveLead { slot });
                self.hedging.led(slot);
            }
            let pid = self.rng.next_u64();
            let mut prop = Proposer::new(slot, by, self.n, choice.leader, cmds, self.cluster_ms(now), pid);
            let sends = prop.start_step(&mut self.rng, now, self.timing.retry_ms);
            self.proposers.insert(slot, prop);
            for (to, m) in sends {
                self.send(to, m);
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::params::Timing;

    /// A hand-driven five-node cluster with a message queue under the test's control.
    struct Cluster {
        nodes: Vec<NodeCore>,
        /// Last recorder state and lead marks each node made durable.
        disks: Vec<(BTreeMap<Slot, Isr>, BTreeSet<Slot>)>,
        incs: Vec<u32>,
        queue: Vec<(NodeId, NodeId, Msg)>,
        outputs: Vec<Vec<Output>>,
    }

    fn params(id: NodeId) -> CoreParams {
        CoreParams { id, n: 5, seed: 7, timing: Timing::default() }
    }

    impl Cluster {
        fn new() -> Self {
            Cluster {
                nodes: (0..5).map(|i| NodeCore::new(params(i), 1, Log::default(), BTreeMap::new(), BTreeSet::new(), 0)).collect(),
                disks: vec![(BTreeMap::new(), BTreeSet::new()); 5],
                incs: vec![1; 5],
                queue: Vec::new(),
                outputs: vec![Vec::new(); 5],
            }
        }

        fn take(&mut self, from: NodeId, outs: Vec<Output>) {
            for o in outs {
                match &o {
                    Output::Send { to, msg } => self.queue.push((from, *to, msg.clone())),
                    Output::SaveRecorder { slot, isr } => {
                        self.disks[from as usize].0.insert(*slot, isr.clone());
                    }
                    Output::SaveLead { slot } => {
                        self.disks[from as usize].1.insert(*slot);
                    }
                    _ => {}
                }
                self.outputs[from as usize].push(o);
            }
        }

        fn submit(&mut self, node: NodeId, now: u64, text: &str) -> Submitted {
            self.submit_keyed(node, now, text, None)
        }

        fn submit_keyed(&mut self, node: NodeId, now: u64, text: &str, key: Option<&str>) -> Submitted {
            let (s, outs) = self.nodes[node as usize].submit(now, text.into(), key.map(String::from));
            self.take(node, outs);
            s
        }

        fn tick(&mut self, node: NodeId, now: u64) {
            let outs = self.nodes[node as usize].on_tick(now);
            self.take(node, outs);
        }

        /// Delivers every queued message that `keep` accepts; the rest are dropped.
        fn deliver(&mut self, now: u64, keep: impl Fn(NodeId, NodeId, &Msg) -> bool) {
            let msgs = std::mem::take(&mut self.queue);
            for (from, to, msg) in msgs {
                if keep(from, to, &msg) {
                    let outs = self.nodes[to as usize].on_message(now, from, msg);
                    self.take(to, outs);
                }
            }
        }

        /// Delivers everything, repeatedly, until the network is quiet.
        fn settle(&mut self, now: u64) {
            for _ in 0..100 {
                if self.queue.is_empty() {
                    return;
                }
                self.deliver(now, |_, _, _| true);
            }
            panic!("the cluster did not settle");
        }

        /// Crash `node` and start it again from what it had made durable.
        fn restart(&mut self, node: NodeId, now: u64) {
            let i = node as usize;
            self.incs[i] += 1;
            let log = Log::from_entries(self.nodes[i].log().held().to_vec());
            let (recorder, led) = self.disks[i].clone();
            self.nodes[i] = NodeCore::new(params(node), self.incs[i], log, recorder, led, now);
        }

        /// The texts decided at `slot` on `node`.
        fn decided(&self, node: NodeId, slot: Slot) -> Option<Vec<String>> {
            self.nodes[node as usize].log().get(slot).map(|e| e.cmds.iter().map(|c| c.text.clone()).collect())
        }
    }

    fn is_record(m: &Msg) -> bool {
        matches!(m, Msg::Record { .. })
    }
    fn is_recorded(m: &Msg) -> bool {
        matches!(m, Msg::Recorded { .. })
    }
    fn texts(v: &[&str]) -> Option<Vec<String>> {
        Some(v.iter().map(|s| s.to_string()).collect())
    }

    /// A leader that crashes after proposing and restarts quickly must not be
    /// able to get a *different* value decided for the same slot.
    #[test]
    fn restarted_leader_cannot_break_the_fast_path() {
        let mut c = Cluster::new();
        // Node 0 leads slot 0 and proposes "a" at leader priority.  Only
        // recorders 1 and 2 (and 0 itself) see it; it dies before any reply.
        c.submit(0, 0, "a");
        c.deliver(1, |_, to, m| is_record(m) && to <= 2);
        c.queue.clear();
        assert_eq!(c.disks[0].1, BTreeSet::from([0]), "the lead mark was written before sending");
        c.restart(0, 10);
        // The restarted node 0 takes a new command for the same slot, which
        // reaches recorders 0, 2, 3 and 4.
        c.submit(0, 10, "b");
        c.deliver(11, |_, to, m| is_record(m) && to != 1);
        let to_zero = std::mem::take(&mut c.queue);
        // Node 1 hedges for slot 0 with the value its recorder holds ("a") and
        // hears back from recorders 0, 1 and 2, whose first values are all the
        // original leader proposal: the fast path decides "a".
        c.tick(1, 200);
        c.deliver(201, |_, to, m| is_record(m) && to <= 2);
        c.deliver(202, |_, to, m| is_recorded(m) && to == 1);
        assert_eq!(c.decided(1, 0), texts(&["a"]));
        c.queue.clear();
        // Meanwhile node 0's second proposal runs its course through
        // recorders 0, 2, 3 and 4, never hearing from node 1.
        c.queue = to_zero;
        for t in 0..8 {
            c.deliver(300 + t, |_, to, m| (is_recorded(m) && to == 0) || (is_record(m) && to != 1));
        }
        assert_eq!(c.decided(0, 0), texts(&["a"]), "two different values were decided for slot 0");
    }

    /// Lanes left split by faults gather onto one node: a leader with
    /// nothing for its slot fills it on behalf of the node leading most of
    /// the window, which then leads that lane.
    #[test]
    fn an_idle_leader_hands_its_lane_to_the_main_leader() {
        // Slot 0 was won by n4 and slots 1-7 by n0, so n4 leads slot 8 and
        // n0 leads slots 9-15.
        let entries: Vec<Entry> = (0..PIPELINE).map(|s| Entry { by: if s == 0 { 4 } else { 0 }, at: 0, cmds: Vec::new() }).collect();
        let mut c = Cluster::new();
        for (i, node) in c.nodes.iter_mut().enumerate() {
            *node = NodeCore::new(params(i as NodeId), 1, Log::from_entries(entries.clone()), BTreeMap::new(), BTreeSet::new(), 0);
        }
        assert_eq!((c.nodes[0].leader_of(8), c.nodes[0].leader_of(9)), (4, 0));
        assert_eq!(c.nodes[4].lane_heir(0, 800), 4, "a main leader not heard from lately is not handed a lane");
        // n0 puts a command in slot 9, so slot 8 becomes a gap; n4, with
        // nothing to propose, fills it with an empty entry naming n0.
        c.submit(0, 0, "x");
        c.settle(1);
        assert_eq!(c.decided(0, 9), texts(&["x"]));
        let filled = c.nodes[0].log().get(8).expect("slot 8 decided");
        assert!(filled.cmds.is_empty());
        assert_eq!(filled.by, 0, "n4 handed its lane to n0");
        assert!(c.outputs[4].iter().any(|o| matches!(o, Output::Note(Note::Proposing { slot: 8, leader: true, on_behalf: Some(0), .. }))));
        for (n, node) in c.nodes.iter().enumerate() {
            assert_eq!(node.leader_of(16), 0, "node {n}: n0 now leads every slot of the next window");
        }
    }

    #[test]
    fn the_leader_pipelines_slots() {
        let mut c = Cluster::new();
        // 40 commands arrive at once: the leader fills several slots without
        // waiting for the first to be decided.
        for i in 0..40 {
            c.submit(0, 0, &format!("c{i}"));
        }
        let proposing = c.outputs[0].iter().filter(|o| matches!(o, Output::Note(Note::Proposing { .. }))).count();
        assert!(proposing >= 3, "{proposing} slots in flight");
        assert!(c.nodes[0].proposers.len() <= PIPELINE as usize);
        c.settle(1);
        let slots = c.nodes[0].log().len();
        let total: usize = (0..slots).map(|s| c.decided(0, s).map_or(0, |v| v.len())).sum();
        assert_eq!(total, 40);
        for (n, node) in c.nodes.iter().enumerate() {
            assert_eq!(node.log().next_index(), 40, "node {n}");
        }
        // Every command was decided exactly once.
        let mut all: Vec<String> = (0..slots).flat_map(|s| c.decided(0, s).unwrap_or_default()).collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 40);
    }

    #[test]
    fn a_slot_takes_a_batch_and_replies_elide_the_request() {
        let mut c = Cluster::new();
        for i in 0..5 {
            c.submit(0, 0, &format!("c{i}"));
        }
        // The fast path's replies all echo the request, so they carry no commands.
        c.deliver(1, |_, _, m| is_record(m));
        for (_, _, m) in &c.queue {
            if let Msg::Recorded { first, agg, .. } = m {
                assert_eq!(first.as_ref().and_then(|f| f.cmds.as_ref()), None, "{m:?}");
                assert_eq!(agg.as_ref().and_then(|a| a.cmds.as_ref()), None, "{m:?}");
            }
        }
        c.settle(1);
        for (n, node) in c.nodes.iter().enumerate() {
            assert_eq!(node.log().next_index(), 5, "node {n}");
        }
    }

    #[test]
    fn a_node_that_lost_its_log_fetches_every_entry() {
        let mut c = Cluster::new();
        for i in 0..6 {
            c.submit(0, 0, &format!("c{i}"));
            c.settle(1);
        }
        // Node 4 has lost its log.  On starting, it says hello to every peer
        // with its length; node 0 answers at once with its own (long before
        // its next heartbeat), and node 4 fetches every entry from slot 0, a
        // batch of at most `fetch_batch` at a time.
        c.nodes[4] = NodeCore::new(params(4), 2, Log::default(), BTreeMap::new(), BTreeSet::new(), 10);
        c.queue.clear();
        c.tick(4, 10);
        let hello = Msg::Status { len: 0, hello: true };
        assert_eq!(c.queue.iter().filter(|(from, _, m)| *from == 4 && *m == hello).count(), 4, "one to each peer");
        c.deliver(11, |from, to, _| from == 4 && to == 0);
        assert_eq!(c.queue, vec![(0, 4, Msg::Status { len: 6, hello: false })], "the answer");
        c.deliver(12, |_, _, _| true);
        assert!(c.queue.iter().any(|(from, _, m)| *from == 4 && *m == Msg::Fetch { start: 0, max: Timing::default().fetch_batch }));
        c.settle(13);
        assert_eq!(c.nodes[4].log(), c.nodes[0].log());
        assert_eq!(c.nodes[4].leader_of(6), 0);
    }

    /// A node behind every peer's base can't fetch: each answers `Compacted`,
    /// it tries the others it has heard from lately, and once all have said
    /// so it needs a snapshot.  A peer that still holds the slots serves them.
    #[test]
    fn a_node_behind_every_base_needs_a_snapshot() {
        let mut c = Cluster::new();
        for i in 0..12 {
            c.submit(0, 0, &format!("c{i}"));
            c.settle(1);
        }
        let full = c.nodes[0].log().clone();
        // Nodes 0 to 3 compact up to slot 8; node 4 has lost its log.
        for node in c.nodes.iter_mut().take(4) {
            let base = node.log().base_at(8, |_| false);
            let outs = node.compact(2, base);
            assert!(outs.is_empty(), "{outs:?}");
            assert_eq!((node.log().first(), node.log().len()), (8, 12));
        }
        assert_eq!(c.nodes[0].leader_of(12), full.by(4).unwrap() % 5, "leaders carry on across the base");
        c.nodes[4] = NodeCore::new(params(4), 2, Log::default(), BTreeMap::new(), BTreeSet::new(), 10);
        c.queue.clear();
        c.tick(4, 10);
        for t in 11..30 {
            c.deliver(t, |_, _, _| true);
        }
        assert!(c.queue.is_empty(), "{:?}", c.queue);
        let wants: Vec<&Output> = c.outputs[4].iter().filter(|o| matches!(o, Output::NeedSnapshot { .. })).collect();
        assert_eq!(wants, vec![&Output::NeedSnapshot { from: 0 }], "said once");
        assert!(c.outputs[0].iter().any(|o| matches!(o, Output::Send { to: 4, msg: Msg::Compacted { base: 8, len: 12 } })));
        // A record for a compacted slot is answered with the log's length.
        let outs = c.nodes[0].on_message(30, 4, Msg::Record { slot: 3, step: 4, p: Proposal { stamp: 0, priority: 1, proposer: 4, cmds: vec![] }, pid: 1 });
        assert!(outs.contains(&Output::Send { to: 4, msg: Msg::Status { len: 12, hello: false } }), "{outs:?}");

        // Had one peer kept its whole log, node 4 would have fetched from it.
        let mut c2 = Cluster::new();
        for i in 0..12 {
            c2.submit(0, 0, &format!("c{i}"));
            c2.settle(1);
        }
        for node in c2.nodes.iter_mut().take(3) {
            let base = node.log().base_at(8, |_| false);
            node.compact(2, base);
        }
        c2.nodes[4] = NodeCore::new(params(4), 2, Log::default(), BTreeMap::new(), BTreeSet::new(), 10);
        c2.queue.clear();
        c2.tick(4, 10);
        for t in 11..30 {
            c2.deliver(t, |_, _, _| true);
        }
        assert_eq!(c2.nodes[4].log(), &full, "fetched from node 3");
        assert!(!c2.outputs[4].iter().any(|o| matches!(o, Output::NeedSnapshot { .. })));
    }

    /// Nodes start one after another, so the hellos of those that start
    /// first are lost on their way to those that have not started yet.  The
    /// later nodes' hellos are answered, so every node still hears from
    /// every other at once, without waiting for a heartbeat.
    #[test]
    fn hellos_are_answered_so_nodes_starting_in_turn_all_hear_each_other() {
        let mut c = Cluster::new();
        for n in 0..5 {
            c.tick(n, n as u64);
            // Hellos to nodes that have not started yet are lost.
            c.deliver(n as u64, |_, to, _| to <= n);
            c.settle(n as u64);
        }
        for (n, node) in c.nodes.iter().enumerate() {
            let heard = node.last_heard().iter().enumerate().filter(|(j, h)| *j != n && h.is_some()).count();
            assert_eq!(heard, 4, "node {n} heard from every peer");
        }
        for n in 0..5 {
            c.tick(n, 1000);
        }
        assert!(c.queue.is_empty(), "and no more heartbeats are due: {:?}", c.queue);
    }

    /// Heartbeats to every peer when a node starts, then only to a peer that
    /// has been sent nothing else for `heartbeat_ms`.
    #[test]
    fn heartbeats_go_only_to_peers_sent_nothing_else() {
        let hb = Timing::default().heartbeat_ms;
        let statuses = |c: &Cluster| c.queue.iter().filter(|(from, _, m)| *from == 0 && matches!(m, Msg::Status { .. })).count();
        let mut c = Cluster::new();
        c.tick(0, 0);
        assert_eq!(statuses(&c), 4, "on starting, every peer");
        c.settle(1);
        c.tick(0, hb / 2);
        assert_eq!(statuses(&c), 0, "within the interval, none");
        c.submit(0, hb / 2, "a");
        c.settle(hb / 2 + 1);
        c.tick(0, hb);
        assert_eq!(statuses(&c), 0, "the proposal reached every peer half an interval ago");
        c.tick(0, hb / 2 + 1 + hb);
        assert_eq!(statuses(&c), 4, "a full interval after the last message to each peer");
    }

    /// The node a command was submitted to misses the decision, and nothing
    /// more happens: it still learns the decision long before a heartbeat,
    /// because its command is still pending and it proposes it itself.
    #[test]
    fn a_missed_decision_is_recovered_without_heartbeats() {
        let mut c = Cluster::new();
        for n in 0..5 {
            c.tick(n, 0);
        }
        c.settle(0);
        c.submit(3, 1, "x");
        for t in 2..20 {
            c.deliver(t, |_, to, m| !(to == 3 && matches!(m, Msg::Decided { .. })));
        }
        assert_eq!(c.decided(0, 0), texts(&["x"]));
        assert_eq!(c.decided(3, 0), None, "node 3 missed the decision");
        let mut t = 20;
        while c.decided(3, 0).is_none() {
            assert!(t < 1000, "node 3 did not learn the decision within a second");
            for n in 0..5 {
                c.tick(n, t);
            }
            assert!(!c.queue.iter().any(|(_, _, m)| matches!(m, Msg::Status { .. })), "no heartbeat was needed at {t}: {:?}", c.queue.iter().filter(|q| matches!(q.2, Msg::Status { .. })).collect::<Vec<_>>());
            c.settle(t);
            t += 5;
        }
        assert_eq!(c.decided(3, 0), texts(&["x"]));
    }

    #[test]
    fn catching_up_fetches_batch_after_batch_without_waiting_for_heartbeats() {
        let small = || Timing { fetch_batch: 2, ..Timing::default() };
        let mut c = Cluster::new();
        for i in 0..7 {
            c.submit(0, 0, &format!("c{i}"));
            c.settle(1);
        }
        c.nodes[0] = NodeCore::new(CoreParams { timing: small(), ..params(0) }, 2, c.nodes[0].log().clone(), BTreeMap::new(), BTreeSet::new(), 0);
        c.nodes[4] = NodeCore::new(CoreParams { timing: small(), ..params(4) }, 2, Log::default(), BTreeMap::new(), BTreeSet::new(), 0);
        c.queue.clear();
        // One heartbeat, then only node 4's fetches and node 0's replies: no more heartbeats.
        c.tick(0, 100);
        c.deliver(101, |from, to, m| from == 0 && to == 4 && matches!(m, Msg::Status { .. }));
        for t in 0..10 {
            c.deliver(102 + t, |from, to, m| matches!((from, to, m), (4, 0, Msg::Fetch { .. }) | (0, 4, Msg::Entries { .. })));
        }
        assert_eq!(c.nodes[4].log(), c.nodes[0].log(), "all seven entries, two at a time");
    }

    #[test]
    fn keyed_submits_are_idempotent() {
        let mut c = Cluster::new();
        let Submitted::New(id) = c.submit_keyed(0, 0, "a", Some("k1")) else { panic!() };
        assert_eq!(c.submit_keyed(0, 1, "a again", Some("k1")), Submitted::Pending(id));
        c.settle(2);
        assert_eq!(c.decided(0, 0), texts(&["a"]));
        assert_eq!(c.submit_keyed(0, 3, "a yet again", Some("k1")), Submitted::Decided(Keyed { slot: 0, id }));
        let Submitted::New(first) = c.submit_keyed(0, 3, "b", Some("k2")) else { panic!() };
        // Another node does not know the key is pending, so it appends a
        // second entry; when applied, it is superseded everywhere.
        let Submitted::New(dup) = c.submit_keyed(3, 4, "b from elsewhere", Some("k2")) else { panic!() };
        c.settle(5);
        for n in 0..5 {
            assert_eq!(c.nodes[n].log().len(), 3, "node {n}");
            let superseded: Vec<_> = c.outputs[n]
                .iter()
                .filter_map(|o| match o {
                    Output::Applied { entry, superseded, .. } => Some((entry, superseded)),
                    _ => None,
                })
                .flat_map(|(e, s)| e.cmds.iter().zip(s).filter_map(|(c, s)| s.map(|s| (c.id, s))))
                .collect();
            assert_eq!(superseded, vec![(dup, Dup::Key(Keyed { slot: 1, id: first }))], "node {n}");
        }
        // The key survives a restart, and the same key submitted at the
        // other node is now answered from the log.
        c.restart(3, 10);
        assert_eq!(c.submit_keyed(3, 11, "b", Some("k2")), Submitted::Decided(Keyed { slot: 1, id: first }));
    }

    fn read_answer(outs: &[Output], nonce: u64) -> Option<Option<Slot>> {
        outs.iter().find_map(|o| match o {
            Output::ReadIndex { nonce: n, high } if *n == nonce => Some(*high),
            _ => None,
        })
    }

    #[test]
    fn read_index_covers_writes_decided_elsewhere() {
        let mut c = Cluster::new();
        // "a" is decided at slot 0 by recorders 0, 1 and 2; nodes 3 and 4
        // never hear of it (no records, decisions or heartbeats reach them).
        c.submit(0, 0, "a");
        for t in 1..10 {
            c.deliver(t, |from, to, _| from <= 2 && to <= 2);
        }
        c.queue.clear();
        assert_eq!(c.decided(0, 0), texts(&["a"]));
        assert_eq!(c.nodes[4].high_water(), 0);
        // Node 4 reads; only nodes 2 and 3 answer, which is a quorum with
        // node 4 itself, and node 2 covers slot 0.
        let (nonce, outs) = c.nodes[4].read_index(20);
        c.take(4, outs);
        let before = c.outputs[4].len();
        c.deliver(21, |from, to, m| matches!(m, Msg::ReadIndex { .. }) && from == 4 && (to == 2 || to == 3));
        c.deliver(22, |_, to, m| matches!(m, Msg::ReadIndexReply { .. }) && to == 4);
        assert_eq!(read_answer(&c.outputs[4][before..], nonce), Some(Some(1)), "slot 0 was decided before the read");
        // The reader waits for its log to reach slot 1, so node 4 fetches
        // what it is missing at once, without waiting for a heartbeat.
        assert!(c.queue.iter().any(|(from, _, m)| *from == 4 && matches!(m, Msg::Fetch { start: 0, .. })), "{:?}", c.queue);
        c.settle(23);
        assert_eq!(c.decided(4, 0), texts(&["a"]));
    }

    #[test]
    fn read_index_retries_then_expires() {
        let mut c = Cluster::new();
        let (nonce, outs) = c.nodes[1].read_index(0);
        c.take(1, outs);
        assert_eq!(c.queue.iter().filter(|(_, _, m)| matches!(m, Msg::ReadIndex { .. })).count(), 4);
        c.queue.clear();
        // Unanswered requests are sent again on the next retry.
        c.tick(1, Timing::default().retry_ms);
        assert_eq!(c.queue.iter().filter(|(_, _, m)| matches!(m, Msg::ReadIndex { .. })).count(), 4);
        // One reply is not a quorum of five; after the expiry it fails.
        c.deliver(60, |_, to, m| matches!(m, Msg::ReadIndex { .. }) && to == 2);
        c.deliver(61, |_, to, m| matches!(m, Msg::ReadIndexReply { .. }) && to == 1);
        assert_eq!(read_answer(&c.outputs[1], nonce), None);
        c.tick(1, READ_INDEX_EXPIRY_MS);
        assert_eq!(read_answer(&c.outputs[1], nonce), Some(None));
        // Nonces carry the incarnation: a restarted node never reuses one.
        c.restart(1, 70_000);
        let (again, _) = c.nodes[1].read_index(70_000);
        assert_ne!(again, nonce);
    }

    #[test]
    fn a_single_node_decides_alone() {
        let params = CoreParams { id: 0, n: 1, seed: 7, timing: Timing::default() };
        let mut node = NodeCore::new(params, 1, Log::default(), BTreeMap::new(), BTreeSet::new(), 0);
        let (_, outs) = node.submit(0, "solo".into(), None);
        assert!(!outs.iter().any(|o| matches!(o, Output::Send { .. })), "no peers to send to: {outs:?}");
        assert!(outs.iter().any(|o| matches!(o, Output::Applied { slot: 0, .. })), "{outs:?}");
        assert_eq!(node.log().get(0).unwrap().cmds[0].text, "solo");
        assert_eq!(node.stats.fast_decisions, 1);
        assert!(node.is_idle());
        // A single node is its own quorum: a read index is answered at once.
        let (nonce, outs) = node.read_index(1);
        assert_eq!(outs, vec![Output::ReadIndex { nonce, high: Some(1) }]);
    }

    #[test]
    fn proposals_are_stamped_with_cluster_time_and_wait_for_a_clock_in_step() {
        const T: u64 = 1_764_000_000_000;
        let params = CoreParams { id: 0, n: 1, seed: 7, timing: Timing::default() };
        let mut node = NodeCore::new(params, 1, Log::default(), BTreeMap::new(), BTreeSet::new(), 0);
        let applied = |outs: &[Output]| outs.iter().filter(|o| matches!(o, Output::Applied { .. })).count();
        // Cluster time not yet known: nothing is proposed, and nothing said.
        node.set_clock(T, None);
        let (_, outs) = node.submit(10, "a".into(), None);
        assert_eq!(applied(&outs), 0, "{outs:?}");
        assert!(!node.in_step());
        // Known, but this node's clock is more than a minute behind it.
        node.set_clock(T, Some(GUARD_MS + 1));
        let outs = node.on_tick(20);
        assert!(outs.iter().any(|o| matches!(o, Output::Note(Note::Clock { in_step: false, .. }))), "{outs:?}");
        assert_eq!(applied(&outs), 0);
        assert_eq!(applied(&node.on_tick(30)), 0);
        // Back in step (half a minute behind): proposed, stamped with cluster time.
        node.set_clock(T, Some(30_000));
        let outs = node.on_tick(40);
        assert!(outs.iter().any(|o| matches!(o, Output::Note(Note::Clock { in_step: true, .. }))), "{outs:?}");
        assert_eq!(applied(&outs), 1, "{outs:?}");
        assert_eq!(node.log().get(0).map(|e| e.at), Some(T + 40 + 30_000));
        assert_eq!(node.log().time_of(0), Some(T + 40 + 30_000));
    }

    #[test]
    fn records_when_each_peer_was_last_heard() {
        let mut c = Cluster::new();
        assert_eq!(c.nodes[0].last_heard(), &[None; 5]);
        c.tick(1, 40);
        c.tick(3, 45);
        c.deliver(50, |_, to, _| to == 0);
        assert_eq!(c.nodes[0].last_heard(), &[None, Some(50), None, Some(50), None]);
        assert_eq!(c.nodes[0].leader(), 0);
    }

    #[test]
    fn oversize_commands_are_refused_and_fetches_are_capped() {
        let mut c = Cluster::new();
        let big = "x".repeat(MAX_COMMAND_BYTES + 1);
        assert!(matches!(c.submit(0, 0, &big), Submitted::Refused(_)));
        for i in 0..5 {
            c.submit(0, 0, &format!("c{i}"));
            c.settle(1);
        }
        // However much a peer asks for, the reply holds at most fetch_batch entries.
        let small = Timing { fetch_batch: 2, ..Timing::default() };
        let mut node = NodeCore::new(CoreParams { timing: small, ..params(0) }, 2, c.nodes[0].log().clone(), BTreeMap::new(), BTreeSet::new(), 0);
        let outs = node.on_message(0, 1, Msg::Fetch { start: 0, max: u64::MAX });
        let sizes: Vec<usize> = outs
            .iter()
            .filter_map(|o| match o {
                Output::Send { msg: Msg::Entries { entries, .. }, .. } => Some(entries.len()),
                _ => None,
            })
            .collect();
        assert_eq!(sizes, vec![2]);
    }

    #[test]
    fn txt_records_reach_every_node_and_a_restarted_one_again() {
        let mut c = Cluster::new();
        let rec = |v: &str| TxtRecord { name: "_acme-challenge.www.cluster.example.com".into(), value: v.into(), ttl_ms: 60_000 };
        let (generation, outs) = c.nodes[3].set_txt(10, vec![rec("three")]);
        let generation = generation.unwrap();
        c.take(3, outs);
        assert_eq!(c.queue.len(), 4, "announced to every peer at once");
        // Node 4 misses the announcement; the rest acknowledge it.
        c.deliver(11, |_, to, _| to != 4);
        c.settle(12);
        assert_eq!(c.nodes[3].txt().acked(generation), vec![true, true, true, true, false]);
        let served = |c: &Cluster, i: usize, now: u64| c.nodes[i].txt().live(now).into_iter().map(|r| r.value).collect::<Vec<_>>();
        assert_eq!(served(&c, 0, 12), ["three"]);
        assert!(served(&c, 4, 12).is_empty());
        // The resend reaches node 4.
        c.tick(3, 10 + Timing::default().retry_ms);
        c.settle(100);
        assert_eq!(c.nodes[3].txt().acked(generation), vec![true; 5]);
        assert_eq!(served(&c, 4, 100), ["three"]);
        // Node 1 restarts with nothing; its hellos bring the record back.
        c.restart(1, 200);
        c.tick(1, 200);
        c.settle(200);
        c.tick(3, 201);
        c.settle(201);
        assert_eq!(served(&c, 1, 201), ["three"]);
        // Clearing reaches everyone, and records expire anyway.
        let (_, outs) = c.nodes[3].set_txt(300, vec![]);
        c.take(3, outs);
        c.settle(300);
        assert!((0..5).all(|i| served(&c, i, 300).is_empty()));
        assert!(c.nodes[3].set_txt(301, vec![TxtRecord { ttl_ms: 0, ..rec("bad") }]).0.is_err());
    }

    #[test]
    #[should_panic(expected = "odd number of nodes")]
    fn an_even_cluster_is_refused() {
        let params = CoreParams { id: 0, n: 4, seed: 7, timing: Timing::default() };
        NodeCore::new(params, 1, Log::default(), BTreeMap::new(), BTreeSet::new(), 0);
    }

    #[test]
    fn recorder_ignores_far_future_slots() {
        let mut c = Cluster::new();
        let cmd = Command { id: CmdId { node: 1, inc: 1, seq: 0 }, key: None, text: "x".into(), items: Vec::new() };
        let p = Proposal { stamp: 0, priority: 5, proposer: 1, cmds: vec![cmd] };
        let outs = c.nodes[0].on_message(0, 1, Msg::Record { pid: 0, slot: 1_000_000_000_000, step: 4, p: p.clone() });
        assert!(!outs.iter().any(|o| matches!(o, Output::SaveRecorder { .. })), "{outs:?}");
        assert!(outs.iter().any(|o| matches!(o, Output::Send { to: 1, msg: Msg::Fetch { .. } })), "{outs:?}");
        let outs = c.nodes[0].on_message(0, 1, Msg::Record { pid: 0, slot: 3, step: 4, p });
        assert!(outs.iter().any(|o| matches!(o, Output::SaveRecorder { .. })), "{outs:?}");
    }
}
