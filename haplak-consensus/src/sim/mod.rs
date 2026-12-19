//! Deterministic discrete-event simulation of a 5-node cluster.
//!
//! Time is simulated with a min-heap of events: packets in flight, node tick
//! alarms, client submissions and scripted faults.  The simulation repeatedly
//! pops the root (the earliest event), sets the clock to its time and handles
//! it.  The same [`NodeCore`](crate::core::node::NodeCore) as the real runtime is used; only the network,
//! disks and clock are simulated.
//!
//! Faults, all of them seeded and reproducible:
//!
//! * nodes are killed and restarted (including the current leader), and for a
//!   while the cluster can be below quorum;
//! * a kill takes effect part-way through a node's batch of outputs, so a node
//!   can die after sending a message but before the next disk write.  Disk
//!   writes are buffered until the next message or reply leaves the node (as
//!   the runtime flushes before sending), and a kill loses any part of what is
//!   still buffered, tearing a line at random, exactly as a crashed process can;
//! * UDP datagrams are lost and duplicated with configurable probabilities;
//! * links are cut, symmetrically or one way, for a while;
//! * restarts can be instant, so a node's earlier messages are still in flight
//!   when its next incarnation starts.
//!
//! Messages travel as real signed frames, or with `--encrypt` real encrypted
//! ones after real handshakes, through each node's real [`Link`](crate::core::link::Link), so repeats
//! and frames from an earlier incarnation are dropped as the runtime drops
//! them.  Handshakes draw their randomness from the seed, so runs stay
//! reproducible.
//!
//! Some commands name a blob (see [`crate::core::blob`]), uploaded
//! to the live nodes first, as the runtime's uploads are to a quorum; the
//! simulation checks that every decided item is held somewhere.  With
//! encryption, the simulation also checks that no
//! (key, nonce) pair is ever used twice.  Each node's data
//! directory is modelled as the bytes of its files, written by the policy
//! the runtime's storage uses ([`durable::Wal`](crate::core::durable::Wal)) and read back on restart by
//! the same recovery code; a restart that has lost a register or lead mark
//! for a slot that is not durably decided is reported as a problem.  (TCP is
//! modelled as reliable unless the peer is dead or the link cut: the
//! runtime's per-peer queue, which drops frames while a peer is unreachable,
//! is not.)
//!
//! The fixed schedule mirrors `demo.sh`; `--schedule random` generates one
//! from the seed with all of the above.

pub mod harness;

use crate::core::dedupe::Dup;
use crate::core::digest::Verdict;
use crate::core::node::Submitted;
use crate::core::params::Timing;
use crate::core::rng::Rng;
use crate::core::blob::{Item as BlobItem, Manifest, NONCE_LEN};
use crate::core::types::{CmdId, Entry, Slot};
use clap::{Args, ValueEnum};
use harness::{App, Harness};
use std::collections::BTreeMap;

pub const NODES: usize = 5;
pub const CLIENT_START_MS: u64 = 500;
pub const CLIENT_STOP_MS: u64 = 28_000;
/// By this time every scripted fault has been undone.
pub const FAULTS_END_MS: u64 = 13_500;
pub const END_MS: u64 = 30_000;
/// A deferred kill waits up to this long for a batch of outputs that writes to disk.
const CRASH_WAIT_MS: u64 = 100;
/// Bytes of a large submission: enough that its frames exceed `udp_limit`.
const BIG_TEXT: usize = 1500;
/// The simulated cluster's shared secret: every frame is signed.
const SECRET: &[u8] = b"haplak-consensus-sim";
/// Interval between read-index requests, each to a random live node.
const READ_EVERY_MS: u64 = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Kill(Vec<usize>),
    Restart(Vec<usize>),
    /// Kill whichever node leads the next slot (taken from the longest log).
    KillLeader,
    /// Restart every dead node.
    RestartDead,
    /// Cut the links from every node in `a` to every node in `b`, and back
    /// unless `one_way`.
    Cut { a: Vec<usize>, b: Vec<usize>, one_way: bool },
    /// Restore every link.
    HealAll,
    /// Kill the leader, restart it after `restart_ms`, and for `cut_ms` cut
    /// the link from the node ranked just after it (its first hedger) to it.
    /// This is the tightest form of the restarted-leader race.
    FlapLeader { restart_ms: u64, cut_ms: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Schedule {
    /// The fault schedule shared with `demo.sh`.
    Fixed,
    /// A schedule generated from the seed: fast restarts, partitions and
    /// kills, sometimes to below quorum.
    Random,
}

/// The fault schedule shared with `demo.sh` (times in ms from the start).
pub fn fixed_schedule() -> Vec<(u64, Action)> {
    vec![
        (2_000, Action::Kill(vec![0])),      // the initial leader dies
        (3_500, Action::Restart(vec![0])),
        (5_000, Action::Kill(vec![1, 2])),   // 3 of 5 left: exactly a quorum
        (6_500, Action::Kill(vec![3])),      // 2 of 5 left: below quorum, no progress
        (9_000, Action::Restart(vec![1])),   // quorum restored
        (10_000, Action::Restart(vec![2, 3])),
        (11_500, Action::KillLeader),
        (13_000, Action::RestartDead),
    ]
}

/// A schedule drawn from `rng`.  Every kill is followed by a restart within
/// three seconds (often within a few ms), every partition is healed within
/// 2.5 s, and everything is back to normal by [`FAULTS_END_MS`].
pub fn random_schedule(rng: &mut Rng) -> Vec<(u64, Action)> {
    let mut s = Vec::new();
    let mut back_at = [0u64; NODES];
    let mut t = 800;
    while t < FAULTS_END_MS - 500 {
        let dead = back_at.iter().filter(|&&u| u > t).count();
        match rng.below(10) {
            0..=3 if dead < 3 => {
                let delay = match rng.below(3) {
                    0 => rng.below(60),
                    1 => rng.range(60, 600),
                    _ => rng.range(600, 3_000),
                };
                if rng.chance(0.4) {
                    s.push((t, Action::KillLeader));
                    s.push((t + delay, Action::RestartDead));
                    for b in back_at.iter_mut() {
                        if *b > t {
                            *b = (*b).min(t + delay);
                        }
                    }
                    // The leader might be alive until then; assume the worst.
                    if let Some(b) = back_at.iter_mut().find(|b| **b <= t) {
                        *b = t + delay;
                    }
                } else {
                    let alive: Vec<usize> = (0..NODES).filter(|&i| back_at[i] <= t).collect();
                    let i = alive[rng.below(alive.len() as u64) as usize];
                    s.push((t, Action::Kill(vec![i])));
                    s.push((t + delay, Action::Restart(vec![i])));
                    back_at[i] = t + delay;
                }
            }
            4 if dead == 0 => {
                let restart_ms = rng.below(4);
                s.push((t, Action::FlapLeader { restart_ms, cut_ms: rng.range(20, 200) }));
            }
            5..=6 => {
                let size = 1 + rng.below(2) as usize;
                let mut a = Vec::new();
                while a.len() < size {
                    let i = rng.below(NODES as u64) as usize;
                    if !a.contains(&i) {
                        a.push(i);
                    }
                }
                let b: Vec<usize> = (0..NODES).filter(|i| !a.contains(i)).collect();
                let one_way = rng.chance(0.3);
                let dur = rng.range(200, 2_500);
                s.push((t, Action::Cut { a, b, one_way }));
                s.push((t + dur, Action::HealAll));
            }
            _ => {}
        }
        t += rng.range(150, 1_200);
    }
    s.push((FAULTS_END_MS, Action::RestartDead));
    s.push((FAULTS_END_MS, Action::HealAll));
    s.sort_by_key(|(at, _)| *at);
    s
}

#[derive(Clone, Debug, Args)]
pub struct SimConfig {
    /// Seed for every pseudo-random choice (latency, loss, clients, priorities, faults).
    #[arg(long, default_value_t = 1)]
    pub seed: u64,
    /// Which fault schedule to run.
    #[arg(long, value_enum, default_value_t = Schedule::Fixed)]
    pub schedule: Schedule,
    /// Probability that a UDP datagram is lost.
    #[arg(long, default_value_t = 0.05)]
    pub loss: f64,
    /// Probability that a UDP datagram is delivered twice.
    #[arg(long, default_value_t = 0.02)]
    pub dup: f64,
    /// Kill nodes between events only, never part-way through a batch of
    /// outputs, so no buffered disk write is ever lost.
    #[arg(long)]
    pub clean_kills: bool,
    /// Minimum one-way network latency, in ms.
    #[arg(long, default_value_t = 1)]
    pub latency_min_ms: u64,
    /// Maximum one-way network latency, in ms.
    #[arg(long, default_value_t = 5)]
    pub latency_max_ms: u64,
    /// Interval between client submissions, in ms.
    #[arg(long, default_value_t = 100)]
    pub submit_every_ms: u64,
    /// Every Nth submission is a large string, forcing TCP (0 disables).
    #[arg(long, default_value_t = 10)]
    pub big_every: u64,
    /// A client gives up on a submission after this many ms.
    #[arg(long, default_value_t = 5_000)]
    pub client_timeout_ms: u64,
    /// Messages shorter than this go by (lossy) UDP, longer ones by (reliable, slower) TCP.
    #[arg(long, default_value_t = crate::config::DEFAULT_UDP_LIMIT)]
    pub udp_limit: usize,
    /// After the scenario ends, keep simulating (with no faults or new submissions)
    /// for up to this many ms until every node is idle with an identical log.
    #[arg(long, default_value_t = 30_000)]
    pub drain_ms: u64,
    /// Print every protocol event.
    #[arg(long)]
    pub verbose: bool,
    /// Encrypt peer frames (otherwise they are signed).
    #[arg(long)]
    pub encrypt: bool,
    /// Every Nth submission names a blob, uploaded first (0 disables).
    #[arg(long, default_value_t = 3)]
    pub items_every: u64,
    /// How far each node's clock is from true time, in ms, by node id
    /// (comma-separated; missing ones are right).
    #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
    pub clock_skew_ms: Vec<i64>,
    /// When every clock is set right, in ms from the start, as a time
    /// service would while the nodes run (0: never).
    #[arg(long, default_value_t = 0)]
    pub clocks_set_ms: u64,
    /// Nodes whose application publishes wrong state digests (a fault for
    /// the digests to catch), by node id, comma-separated.
    #[arg(long, value_delimiter = ',')]
    pub corrupt_digests: Vec<usize>,
    /// Compact a node's log once this many slots beyond its base are
    /// covered (0: never), up to the shortest durable log of any node, so
    /// that no node ever needs a snapshot.
    #[arg(long, default_value_t = 40)]
    pub compact_every: u64,
    /// Slots kept below the compaction point.
    #[arg(long, default_value_t = 10)]
    pub keep_slots: u64,
    /// Hold only the last two stretches of this many slots of a node's log in
    /// memory, as the runtime holds its last two segments (0: all): older
    /// ones are cold, and peers' fetches of them are served "from disk".
    #[arg(long, default_value_t = 15)]
    pub cool_every: u64,
    #[command(flatten)]
    pub timing: Timing,
}

impl Default for SimConfig {
    fn default() -> Self {
        SimConfig {
            seed: 1,
            schedule: Schedule::Fixed,
            loss: 0.05,
            dup: 0.02,
            clean_kills: false,
            latency_min_ms: 1,
            latency_max_ms: 5,
            submit_every_ms: 100,
            big_every: 10,
            client_timeout_ms: 5_000,
            udp_limit: crate::config::DEFAULT_UDP_LIMIT,
            drain_ms: 30_000,
            verbose: false,
            encrypt: false,
            items_every: 3,
            clock_skew_ms: Vec::new(),
            clocks_set_ms: 0,
            corrupt_digests: Vec::new(),
            compact_every: 40,
            keep_slots: 10,
            cool_every: 15,
            timing: Timing::default(),
        }
    }
}

/// How often the toy application publishes a state digest, in slots.
const DIGEST_EVERY: Slot = 16;

/// The toy application's hash chain, extended by the entry it applied at `slot`.
fn chained(chain: [u8; 32], slot: Slot, e: &Entry) -> [u8; 32] {
    let mut bytes = chain.to_vec();
    bytes.extend(slot.to_le_bytes());
    for c in &e.cmds {
        bytes.extend(c.id.node.to_le_bytes());
        bytes.extend(c.id.inc.to_le_bytes());
        bytes.extend(c.id.seq.to_le_bytes());
    }
    crate::core::mac::sha256(&bytes)
}

/// True time when the simulation starts, in ms since the Unix epoch.
pub const EPOCH_MS: u64 = 1_764_000_000_000;

struct Outstanding {
    at: u64,
    node: usize,
    inc: u32,
}

#[derive(Debug, Default)]
pub struct SimReport {
    pub problems: Vec<String>,
    /// Blobs uploaded.
    pub items: u64,
    pub converged: bool,
    /// Simulated ms after the scenario's end until all nodes were idle and identical.
    pub drain_used_ms: Option<u64>,
    pub log_lens: Vec<usize>,
    pub timeline: Vec<String>,
    pub events: u64,
    pub submitted: u64,
    pub acked: u64,
    /// Submissions not acknowledged in time (or ever, by a node still up).
    pub timed_out: u64,
    /// Submissions whose node was killed before answering, or answered that
    /// the command was a dropped repeat.
    pub failed: u64,
    pub max_ack_ms: u64,
    pub total_ack_ms: u64,
    pub fast: u64,
    pub slow: u64,
    pub rounds_hist: BTreeMap<u32, u64>,
    /// Commands per decided slot, by the node that first applied it.
    pub batch_hist: BTreeMap<usize, u64>,
    /// Commands applied (decided, and not a repeat of an earlier one).
    pub commands: u64,
    /// Of those, large ones (over `udp_limit`, so carried by TCP).
    pub large: u64,
    /// Commands found in the log a second time and not applied.
    pub superseded: u64,
    /// Log compactions, over every node.
    pub compactions: u64,
    /// Snapshots installed, over every node.
    pub snapshots: u64,
    /// Fetches answered from a node's cold slots (below its hot window).
    pub cold_fetches: u64,
    pub hedged: u64,
    pub reads: u64,
    pub reads_answered: u64,
    pub reads_expired: u64,
    pub udp_sent: u64,
    pub udp_lost: u64,
    pub udp_duplicated: u64,
    pub tcp_sent: u64,
    pub tcp_refused: u64,
    pub cut: u64,
    pub dropped_dead: u64,
    /// Frames the receiver's link dropped: repeats, frames from an earlier
    /// incarnation of their sender, and frames under sessions the receiver
    /// no longer has (lost in a restart).
    pub frames_refused: u64,
    /// Handshake messages sent (with `--encrypt`).
    pub handshakes: u64,
    pub kills: u64,
    pub mid_batch_kills: u64,
    /// Buffered disk lines lost to kills.
    pub lost_writes: u64,
    pub restarts: u64,
    /// At the end, each node's smoothed round trip to each node, in µs, as
    /// its link measured it from the timestamps frames carry.
    pub rtt_us: Vec<Vec<Option<u32>>>,
    /// Proposals started, by node.
    pub proposals: BTreeMap<usize, u64>,
    /// Nodes whose clock went out of step with the cluster's (false) or back (true).
    pub clock_changes: Vec<(usize, bool)>,
    /// The lowest and highest stamp in the longest log, in ms after `EPOCH_MS`.
    pub stamps: Option<(i64, i64)>,
    /// With floors on, summed over every incarnation of every node: requests
    /// ignored below a floor (R2), stale first values left out (R4a),
    /// stale catch-ups ignored (R4b), stale proposals abandoned (R4c); and
    /// the quorum promises held, which the log was checked against (P1).
    pub floors: [u64; 4],
    pub promises_checked: usize,
    /// At the end, how far each running node's agreed time lags true time, in ms.
    pub agreed_lag_ms: Vec<Option<i64>>,
    /// At the end, what each node's state digests say.
    pub verdicts: Vec<Verdict>,
}

/// haplak-consensus's own simulated application: its state is simply the full history of entries
/// (the harness's `SimNode::applied`), checked exactly against the log. Its clients submit
/// strings (every tenth large, every third naming a blob), make read-index
/// requests, and it publishes a hash chain over the entries as its state digest.
struct Toy {
    outstanding: BTreeMap<CmdId, Outstanding>,
    acked: BTreeMap<CmdId, Slot>,
    /// One more than the highest slot acknowledged to a client so far.
    acked_high: Slot,
    /// Read-index requests in flight, by (node, incarnation, nonce): the
    /// value of `acked_high` when each was made.  A linearisable answer
    /// must be at least that.
    reads: BTreeMap<(usize, u32, u64), Slot>,
    submit_count: u64,
    /// Each node's hash chain over the entries it applied, published every
    /// `DIGEST_EVERY` slots.
    chains: Vec<[u8; 32]>,
}

enum ToyEvent {
    Submit,
    Read,
}

pub fn run(cfg: &SimConfig) -> SimReport {
    let mut toy = Toy {
        outstanding: BTreeMap::new(),
        acked: BTreeMap::new(),
        acked_high: 0,
        reads: BTreeMap::new(),
        submit_count: 0,
        chains: vec![[0; 32]; NODES],
    };
    harness::run_with(cfg, &mut toy)
}

impl App for Toy {
    type Event = ToyEvent;

    fn init(&mut self, h: &mut Harness<ToyEvent>) {
        h.push_app(CLIENT_START_MS, ToyEvent::Submit);
        h.push_app(CLIENT_START_MS, ToyEvent::Read);
    }

    fn snapshots(&self) -> bool {
        true
    }

    fn install(&mut self, h: &mut Harness<ToyEvent>, i: usize, _donor: usize, _slot: Slot) {
        // The state is the applied entries' chain: rebuilt from the snapshot.
        self.started(h, i);
    }

    fn started(&mut self, h: &mut Harness<ToyEvent>, i: usize) {
        // The application replays its log, and its digests start again.
        self.chains[i] = [0; 32];
        for (slot, e) in h.nodes[i].applied.iter().enumerate() {
            self.chains[i] = chained(self.chains[i], slot as Slot, e);
        }
    }

    fn event(&mut self, h: &mut Harness<ToyEvent>, ev: ToyEvent) {
        let at = h.now;
        match ev {
            ToyEvent::Submit => {
                self.submit(h);
                let next = at + h.cfg.submit_every_ms.max(1);
                if next < CLIENT_STOP_MS {
                    h.push_app(next, ToyEvent::Submit);
                }
            }
            ToyEvent::Read => {
                self.read(h);
                if at + READ_EVERY_MS < CLIENT_STOP_MS {
                    h.push_app(at + READ_EVERY_MS, ToyEvent::Read);
                }
            }
        }
    }

    // (The toy application keeps every entry; keys are not used here.)
    fn applied(&mut self, h: &mut Harness<ToyEvent>, i: usize, slot: Slot, _index: u64, entry: &Entry, superseded: &[Option<Dup>]) {
        self.chains[i] = chained(self.chains[i], slot, entry);
        let len = h.nodes[i].applied.len() as Slot;
        if len.is_multiple_of(DIGEST_EVERY) {
            let mut d = u64::from_le_bytes(self.chains[i][..8].try_into().expect("8 bytes"));
            if h.cfg.corrupt_digests.contains(&i) {
                d ^= 1;
            }
            h.publish_digest(i, (len, d));
        }
        for (cmd, dup) in entry.cmds.iter().zip(superseded) {
            if let Some(o) = self.outstanding.get(&cmd.id)
                && o.node == i
                && o.inc == h.inc(i)
            {
                let waited = h.now - o.at;
                self.outstanding.remove(&cmd.id);
                // As the runtime answers its waiters: a dropped repeat is not a commit.
                if Dup::outcome(*dup, slot, cmd.id).is_err() {
                    h.report.failed += 1;
                } else if waited > h.cfg.client_timeout_ms {
                    h.report.timed_out += 1;
                } else {
                    self.acked.insert(cmd.id, slot);
                    self.acked_high = self.acked_high.max(slot + 1);
                    h.report.acked += 1;
                    h.report.total_ack_ms += waited;
                    h.report.max_ack_ms = h.report.max_ack_ms.max(waited);
                }
            }
        }
    }

    fn read_index(&mut self, h: &mut Harness<ToyEvent>, i: usize, nonce: u64, high: Option<Slot>) {
        let Some(floor) = self.reads.remove(&(i, h.inc(i), nonce)) else { return };
        match high {
            None => h.report.reads_expired += 1,
            Some(high) => {
                h.report.reads_answered += 1;
                if high < floor {
                    h.problem(format!("n{i} read index {high}, but slot {} was acknowledged before the read began", floor - 1));
                }
            }
        }
    }

    fn finish(&mut self, h: &mut Harness<ToyEvent>) {
        // As demo.sh counts them, from the decided log: applied commands
        // (repeats flagged as superseded are not applied), and large ones.
        for (e, flags) in h.decided.values() {
            for (i, c) in e.cmds.iter().enumerate() {
                if flags.get(i).copied().unwrap_or(false) {
                    h.report.superseded += 1;
                } else {
                    h.report.commands += 1;
                    h.report.large += u64::from(c.text.starts_with("big-"));
                }
            }
        }
        // A submission still waiting: its client gave up if its node is
        // still the same incarnation, and lost its connection otherwise.
        for o in self.outstanding.values() {
            let same = h.nodes[o.node].core.is_some() && h.inc(o.node) == o.inc;
            if same { h.report.timed_out += 1 } else { h.report.failed += 1 }
        }
        // Every acknowledged command was applied where it was acknowledged
        // (present, and not superseded there).
        for (id, slot) in &self.acked {
            let applied = h.decided.get(slot).is_some_and(|(e, sup)| {
                e.cmds.iter().enumerate().any(|(k, c)| c.id == *id && !sup.get(k).copied().unwrap_or(false))
            });
            if !applied {
                h.report.problems.push(format!("acknowledged command {id} was not applied at slot {slot}"));
            }
        }
    }
}

impl Toy {
    fn submit(&mut self, h: &mut Harness<ToyEvent>) {
        let live = h.alive();
        if live.is_empty() {
            return;
        }
        let k = self.submit_count;
        self.submit_count += 1;
        let i = live[h.rng.below(live.len() as u64) as usize];
        let text = if h.cfg.big_every > 0 && k % h.cfg.big_every == h.cfg.big_every - 1 {
            format!("big-{k}-{}", "x".repeat(BIG_TEXT))
        } else {
            format!("cmd-{k}")
        };
        let items = if h.cfg.items_every > 0 && k.is_multiple_of(h.cfg.items_every) {
            let mut nonce = [0u8; NONCE_LEN];
            nonce[..8].copy_from_slice(&h.rng.next_u64().to_le_bytes());
            let content = format!("blobs content {k}").into_bytes();
            let c = Manifest::of(nonce, &content).commitment();
            h.upload(c, content);
            vec![BlobItem::new(c)]
        } else {
            Vec::new()
        };
        let now = h.now;
        let core = h.nodes[i].core.as_mut().expect("live node");
        let (submitted, outs) = core.submit_with(now, text, None, items);
        let Submitted::New(id) = submitted else { unreachable!("small unkeyed submissions are always new: {submitted:?}") };
        self.outstanding.insert(id, Outstanding { at: now, node: i, inc: h.inc(i) });
        h.report.submitted += 1;
        h.execute(self, i, outs);
    }

    /// Starts a read-index request at a random live node.
    fn read(&mut self, h: &mut Harness<ToyEvent>) {
        let live = h.alive();
        if live.is_empty() {
            return;
        }
        let i = live[h.rng.below(live.len() as u64) as usize];
        let now = h.now;
        let core = h.nodes[i].core.as_mut().expect("live node");
        let (nonce, outs) = core.read_index(now);
        self.reads.insert((i, h.inc(i), nonce), self.acked_high);
        h.report.reads += 1;
        h.execute(self, i, outs);
    }
}

impl SimReport {
    pub(crate) fn batch_hist_add(&mut self, n: usize) {
        *self.batch_hist.entry(n).or_default() += 1;
    }

    pub fn print(&self, cfg: &SimConfig) {
        println!(
            "QuePaxa simulation: {NODES} nodes, seed {}, {:?} schedule, {} ms scenario, UDP loss {:.1}%, duplication {:.1}%, frames {}",
            cfg.seed,
            cfg.schedule,
            END_MS,
            cfg.loss * 100.0,
            cfg.dup * 100.0,
            if cfg.encrypt { "encrypted" } else { "signed" }
        );
        println!();
        if !cfg.verbose {
            // (with --verbose the timeline was already printed as it happened)
            println!("timeline:");
            for line in &self.timeline {
                println!("  {line}");
            }
            println!();
        }
        // The totals demo.sh prints too, with the same labels, in the same order.
        let slots = self.log_lens.iter().max().copied().unwrap_or(0);
        println!("=== results (simulation, seed {}, {} schedule) ===", cfg.seed, format!("{:?}", cfg.schedule).to_lowercase());
        println!("log lengths:         {:?}", self.log_lens);
        println!("submissions:         {} ({} acknowledged, {} timed out, {} failed)", self.submitted, self.acked, self.timed_out, self.failed);
        if self.acked > 0 {
            println!("ack latency:         mean {:.1} ms, max {} ms", self.total_ack_ms as f64 / self.acked as f64, self.max_ack_ms);
        }
        println!("decisions:           {} fast path, {} slow path, {} hedged proposals", self.fast, self.slow, self.hedged);
        println!(
            "commands:            {} applied in {slots} slots, {} of them large (over {} bytes), {} repeats superseded",
            self.commands, self.large, cfg.udp_limit, self.superseded
        );
        println!("empty slots:         {} of {slots} (gap fills, no commands)", self.batch_hist.get(&0).copied().unwrap_or(0));
        println!("compactions:         {} (every {} slots, keeping {}), {} snapshots installed", self.compactions, cfg.compact_every, cfg.keep_slots, self.snapshots);
        println!("cold fetches:        {} (the hot window: two stretches of {} slots)", self.cold_fetches, cfg.cool_every);
        match self.drain_used_ms {
            Some(_) => println!("converged:           yes, all logs identical"),
            None => println!("converged:           NO, not within {} ms of the scenario ending", cfg.drain_ms),
        }
        // The simulation's own.
        println!("events processed:    {}", self.events);
        let rtts: Vec<u32> = self.rtt_us.iter().flatten().flatten().copied().collect();
        if let (Some(lo), Some(hi)) = (rtts.iter().min(), rtts.iter().max()) {
            let mean = rtts.iter().map(|&r| r as f64).sum::<f64>() / rtts.len() as f64 / 1000.0;
            println!("round trips:         mean {mean:.1} ms, from {:.1} to {:.1} ms (smoothed, as each node measured each peer)", *lo as f64 / 1000.0, *hi as f64 / 1000.0);
        }
        println!("blobs:        {} uploaded (each held by some node)", self.items);
        println!("rounds to decide:    {:?}", self.rounds_hist);
        println!(
            "read index:          {} requested, {} answered, {} expired (the rest were lost with their node)",
            self.reads, self.reads_answered, self.reads_expired
        );
        println!("commands per slot:   {:?}", self.batch_hist);
        println!(
            "faults:              {} kills ({} mid-batch, {} buffered disk lines lost), {} restarts",
            self.kills, self.mid_batch_kills, self.lost_writes, self.restarts
        );
        println!(
            "messages:            {} UDP ({} lost, {} duplicated), {} TCP ({} refused), {} blocked by cut links, {} dropped at dead nodes, \
             {} refused as repeats or stale, {} handshake messages",
            self.udp_sent,
            self.udp_lost,
            self.udp_duplicated,
            self.tcp_sent,
            self.tcp_refused,
            self.cut,
            self.dropped_dead,
            self.frames_refused,
            self.handshakes
        );
        if cfg.timing.floor_margin_ms > 0 {
            let [ignored, filtered, catch_ups, restarts] = self.floors;
            println!(
                "floors:              {ignored} requests ignored below a floor, {filtered} stale firsts left out, {catch_ups} stale catch-ups ignored, {restarts} stale proposals abandoned; P1 checked against {} quorum promises",
                self.promises_checked
            );
        }
        if let Some(ms) = self.drain_used_ms {
            println!("drain:               all nodes idle with identical logs {ms} ms after the scenario ended");
        }
        if self.problems.is_empty() {
            println!(
                "safety:              OK (every decision agreed, no duplicates, all acks present, one leader proposal per slot, \
                 every read index covered every earlier ack)"
            );
        } else {
            println!("safety:              {} PROBLEM(S)", self.problems.len());
            for p in &self.problems {
                println!("  {p}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(cfg: SimConfig) -> SimReport {
        let r = run(&cfg);
        let tag = format!("seed {} ({:?})", cfg.seed, cfg.schedule);
        assert!(r.problems.is_empty(), "{tag}: {:?}", r.problems);
        assert!(r.converged, "{tag}: logs {:?}", r.log_lens);
        assert!(r.acked > r.submitted / 3, "{tag}: only {} of {} acked", r.acked, r.submitted);
        assert!(r.reads_answered > r.reads / 3, "{tag}: only {} of {} reads answered", r.reads_answered, r.reads);
        assert!(r.items > 0, "{tag}: no items");
        assert!(cfg.compact_every == 0 || r.compactions > 5, "{tag}: only {} compactions", r.compactions);
        r
    }

    #[test]
    fn safe_and_live_across_seeds() {
        let (mut snapshots, mut cold) = (0, 0);
        for seed in 1..=6 {
            let r = check(SimConfig { seed, loss: 0.1, ..SimConfig::default() });
            (snapshots, cold) = (snapshots + r.snapshots, cold + r.cold_fetches);
        }
        assert!(snapshots > 0, "nodes away long enough install snapshots");
        assert!(cold > 0, "nodes behind a peer's hot window fetch its cold slots");
    }

    #[test]
    fn safe_and_live_with_random_faults() {
        for seed in 1..=12 {
            check(SimConfig { seed, schedule: Schedule::Random, loss: 0.1, dup: 0.05, ..SimConfig::default() });
        }
    }

    #[test]
    fn safe_and_live_encrypted() {
        for seed in 1..=4 {
            check(SimConfig { seed, loss: 0.1, encrypt: true, ..SimConfig::default() });
        }
        for seed in 1..=8 {
            check(SimConfig { seed, schedule: Schedule::Random, loss: 0.1, dup: 0.05, encrypt: true, ..SimConfig::default() });
        }
    }

    /// Slots are stamped with cluster time: one clock two minutes fast is
    /// outvoted, and its node proposes nothing; one 20 s slow is corrected.
    #[test]
    fn slots_are_stamped_with_cluster_time_despite_wrong_clocks() {
        for (seed, encrypt) in [(1, false), (2, true), (3, false)] {
            let cfg = SimConfig { seed, encrypt, clock_skew_ms: vec![0, -20_000, 120_000], ..SimConfig::default() };
            let drain = cfg.drain_ms;
            let r = check(cfg);
            assert_eq!(r.proposals.get(&2), None, "the fast node proposed: {:?}", r.proposals);
            assert!(r.clock_changes.contains(&(2, false)), "{:?}", r.clock_changes);
            assert!(!r.clock_changes.iter().any(|&(i, _)| i != 2), "only the fast node is out of step: {:?}", r.clock_changes);
            // True time: from the start to the end of the run (the fast
            // node's clock would read two minutes more).
            let (lo, hi) = r.stamps.expect("slots were decided");
            let end = (END_MS + drain) as i64;
            assert!(lo >= 0 && hi <= end, "stamps {lo}..{hi} ms after the start");
        }
    }

    /// A clock set right while its node runs brings the node back in step,
    /// and every slot is still stamped with true time.
    #[test]
    fn a_clock_set_right_brings_its_node_back_in_step() {
        for (seed, encrypt) in [(1, false), (2, true), (3, false)] {
            let wrong = SimConfig { seed, encrypt, clock_skew_ms: vec![0, -20_000, 120_000], ..SimConfig::default() };
            let last = |r: &SimReport| r.clock_changes.iter().rev().find(|c| c.0 == 2).map(|c| c.1);
            assert_eq!(last(&check(wrong.clone())), Some(false), "left wrong, it stays out of step");
            let drain = wrong.drain_ms;
            // Before the kills, and after them (node 2 is down from 5 s to 10 s).
            for clocks_set_ms in [4_000, 15_000] {
                let r = check(SimConfig { clocks_set_ms, ..wrong.clone() });
                assert_eq!(last(&r), Some(true), "set at {clocks_set_ms} ms: {:?}", r.clock_changes);
                let (lo, hi) = r.stamps.expect("slots were decided");
                assert!(lo >= 0 && hi <= (END_MS + drain) as i64, "stamps {lo}..{hi} ms after the start");
            }
        }
    }

    /// The prototype of floor promises, model-checked:
    /// with a margin short enough that stale values are common, under loss,
    /// duplication, kills and restarts, and wrong clocks, every rule fires,
    /// every decision still agrees, the logs converge, and no decided slot
    /// is stamped below a floor any quorum promised for it (P1).
    #[test]
    fn floor_promises_are_safe_and_live() {
        let (mut fired, mut checked) = ([0u64; 4], 0);
        for (seed, schedule, encrypt) in [(14, Schedule::Random, true), (18, Schedule::Random, true), (3, Schedule::Random, false), (7, Schedule::Fixed, false)] {
            let cfg = SimConfig {
                seed,
                schedule,
                encrypt,
                loss: 0.15,
                dup: 0.05,
                timing: Timing { floor_margin_ms: 40, ..Timing::default() },
                clock_skew_ms: vec![0, -10_000, 0, 5_000],
                ..SimConfig::default()
            };
            let r = check(cfg);
            for (f, n) in fired.iter_mut().zip(r.floors) {
                *f += n;
            }
            checked += r.promises_checked;
        }
        assert!(fired.iter().all(|&n| n > 0), "every rule fired: {fired:?}");
        assert!(checked > 1_000, "P1 was checked against {checked} quorum promises");
    }

    /// Agreed time keeps up: by the end, every running node's lags true time
    /// by about the floor margin (promises travel in every frame, and a
    /// busy cluster sends plenty), never ahead of it, and P1 held for it.
    #[test]
    fn agreed_time_keeps_up() {
        for (seed, encrypt) in [(1, false), (2, true)] {
            let r = check(SimConfig { seed, encrypt, ..SimConfig::default() });
            let margin = Timing::default().floor_margin_ms as i64;
            for (i, lag) in r.agreed_lag_ms.iter().enumerate() {
                let lag = lag.expect("every node is running at the end, with floors on");
                assert!((margin..=margin + 2_000).contains(&lag), "n{i}'s agreed time lags by {lag} ms");
            }
        }
    }

    /// State digests: every node agrees when the applications do (run
    /// throughout by `check`), and a node whose application diverged is the
    /// one outvoted, signed or encrypted, while the others only see a
    /// disagreement they aren't outvoted in.
    #[test]
    fn a_diverged_node_is_outvoted() {
        for encrypt in [false, true] {
            let r = run(&SimConfig { seed: 4, encrypt, corrupt_digests: vec![2], ..SimConfig::default() });
            assert!(matches!(r.verdicts[2], Verdict::Outvoted { .. }), "encrypt {encrypt}: {:?}", r.verdicts);
            assert!(r.verdicts.iter().enumerate().all(|(i, v)| i == 2 || !matches!(v, Verdict::Outvoted { .. })), "{:?}", r.verdicts);
        }
    }

    /// Each node measures the round trip to each peer as twice the one-way
    /// latency, from the timestamps its frames carry, signed or encrypted.
    #[test]
    fn round_trips_are_measured() {
        for encrypt in [false, true] {
            let r = run(&SimConfig { seed: 3, latency_min_ms: 10, latency_max_ms: 10, encrypt, ..SimConfig::default() });
            for (i, row) in r.rtt_us.iter().enumerate() {
                for (j, rtt) in row.iter().enumerate() {
                    assert_eq!(*rtt, (i != j).then_some(20_000), "n{i} to n{j}, encrypt {encrypt}");
                }
            }
        }
    }

    #[test]
    fn deterministic() {
        for (schedule, encrypt) in [(Schedule::Fixed, false), (Schedule::Random, false), (Schedule::Random, true)] {
            let cfg = SimConfig { seed: 9, schedule, encrypt, ..SimConfig::default() };
            let (a, b) = (run(&cfg), run(&cfg));
            assert_eq!(a.log_lens, b.log_lens);
            assert_eq!(a.events, b.events);
            assert_eq!(a.timeline, b.timeline);
        }
    }
}
