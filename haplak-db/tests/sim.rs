//! The plan's deterministic simulation: haplak-db on five simulated haplak-consensus nodes, on
//! haplak-consensus's own simulator harness (real `NodeCore`s, real signed frames, lost and
//! duplicated datagrams, kills part-way through a batch with torn disk writes, restarts,
//! cut links, all from a seed).
//!
//! Each node keeps a haplak-db store (in memory) that survives a kill only as far as its
//! last durable copy, as redb with `Durability::None` does; a restarted node replays the rest
//! from its recovered haplak-consensus log. Clients behave as `Database::write` does: they run a
//! random transaction program on a node's (possibly lagging) store, submit it under an
//! attempt key, run it again with a new key after a conflict, resubmit the same attempt
//! (perhaps to another node) when its node dies or it takes too long, and check a refusal
//! once more on a linearisable snapshot before reporting it.
//!
//! Checks, throughout and at the end:
//! - every node's store is identical after every slot (and so are their state digests);
//! - every node that applies a command reaches the same outcome for it;
//! - no attempt commits twice;
//! - no attempt commits after the time until which it counts, nor (one whose client gave up)
//!   once anything begun after that time has been applied;
//! - every committed transaction is serialisable: run alone at its position in the log, it
//!   does exactly what it did;
//! - the nodes' final stores equal a fresh replay of the decided log, with exact indexes
//!   and unique keys;
//! - a node left behind the compacted log installs a peer's state, which equals the state
//!   every node had at that slot;
//! - and every haplak-consensus check the harness makes.

mod common;

use haplak_db::pure::memstore::MemStore;
use haplak_db::pure::store::Snapshot;
use haplak_db::{apply, apply_command, skip, Envelope, Outcome};
use common::{contents, event_times, run as run_program, schema, Op, EPOCH_MS, USER};
use haplak_consensus::pure::dedupe::Dup;
use haplak_consensus::pure::node::Submitted;
use haplak_consensus::pure::rng::Rng;
use haplak_consensus::sim::harness::{App, Harness};
use haplak_consensus::sim::{Schedule, SimConfig, SimReport, CLIENT_START_MS, CLIENT_STOP_MS, NODES};
use haplak_consensus::{Entry, Slot};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};

const CLIENTS: usize = 6;
/// A client resubmits its attempt if it has waited this long.
const RESUBMIT_MS: u64 = 3_000;
/// Most attempts count for this long after they're first submitted, and one in four for less,
/// down to a few round trips, so that some are decided too late.
const COUNTS_MS: u64 = 3_000;
const COUNTS_LESS_MS: std::ops::Range<u64> = 20..500;
/// How far apart the nodes' ideas of the cluster's time may be.
const CLOCKS_MS: u64 = 1_000;
/// A client gives up a call after this many conflicts.
const MAX_CONFLICTS: u32 = 50;

fn op(rng: &mut Rng) -> Op {
    let k = |r: &mut Rng| r.below(6) as u32;
    match rng.below(9) {
        0 => Op::Incr(k(rng)),
        1 => Op::Copy(k(rng), k(rng)),
        2 => Op::CountTag(rng.below(3) as u8, k(rng)),
        3 => Op::Sum(k(rng)),
        4 => Op::Delete(k(rng)),
        5 => Op::Insert(k(rng), rng.below(3) as u8),
        6 => Op::Blind(k(rng), rng.below(100) as i64),
        7 => Op::SetEmail(rng.below(4) as u32, rng.below(4) as u8),
        _ => Op::Happen(k(rng)),
    }
}

fn state_hash(s: &MemStore) -> u64 {
    let mut h = DefaultHasher::new();
    contents(s).hash(&mut h);
    h.finish()
}

enum Phase {
    Idle,
    /// Waiting for the attempt submitted under `key` (to `node`, incarnation `inc`).
    Waiting { node: usize, inc: u32, key: String, text: String, since: u64 },
    /// Waiting for a read index before checking a refusal once more.
    Rechecking { node: usize, inc: u32, nonce: u64, high: Option<Slot> },
}

struct Client {
    phase: Phase,
    call: u64,
    attempt: u32,
    program: Vec<Op>,
    conflicts: u32,
    rechecked: bool,
    /// An outcome learnt by a hook, acted on at the client's next event.
    learnt: Option<Outcome>,
}

#[derive(Default, Debug)]
struct Stats {
    calls: u64,
    committed: u64,
    conflicts: u64,
    /// Attempts decided too late, and those their clients stopped waiting for.
    expired: u64,
    given_up: u64,
    /// Those given up on that had committed, or did later.
    given_up_that_committed: u64,
    unique: u64,
    refused: u64,
    rechecks: u64,
    rechecks_that_committed: u64,
    read_only: u64,
    resubmits: u64,
    contention: u64,
    replayed_slots: u64,
    lost_store_slots: u64,
    /// Snapshots installed (a node was further behind than the compacted log reaches).
    installs: u64,
    /// Rows with agreed times, over every node, at the end.
    events: u64,
}

struct Db {
    stores: Vec<MemStore>,
    /// How many slots each node's store has applied.
    next_slot: Vec<Slot>,
    /// Each node's last durable copy of its store, and the slots it covers.
    durable: Vec<(MemStore, Slot)>,
    /// Make the store durable every this many slots (per node).
    durable_every: Vec<Slot>,
    clients: Vec<Client>,
    /// Each attempt's outcome, as the first node to apply it found: every other must agree.
    outcomes: BTreeMap<String, (Slot, Outcome)>,
    /// The program behind each attempt key, for the serialisability check.
    programs: BTreeMap<String, Vec<Op>>,
    /// Until when each attempt counts, and when it was first submitted, by its node's clock.
    counts: BTreeMap<String, (u64, u64)>,
    /// Attempts whose clients gave up on them.
    given_up: BTreeSet<String>,
    /// The latest time at which any attempt applied so far (at some node) was submitted.
    newest: u64,
    /// The store's state hash after each slot, as the first node to apply it found.
    states: BTreeMap<Slot, u64>,
    /// Attempts that committed, and where.
    committed: BTreeMap<String, Slot>,
    stats: Stats,
}

enum Event {
    Client(usize),
}

impl Db {
    fn new() -> Db {
        let empty = MemStore::with_schema(&schema());
        Db {
            stores: vec![empty.clone(); NODES],
            next_slot: vec![0; NODES],
            durable: vec![(empty, 0); NODES],
            durable_every: vec![1; NODES],
            clients: (0..CLIENTS)
                .map(|_| Client { phase: Phase::Idle, call: 0, attempt: 0, program: Vec::new(), conflicts: 0, rechecked: false, learnt: None })
                .collect(),
            outcomes: BTreeMap::new(),
            programs: BTreeMap::new(),
            counts: BTreeMap::new(),
            given_up: BTreeSet::new(),
            newest: 0,
            states: BTreeMap::new(),
            committed: BTreeMap::new(),
            stats: Stats::default(),
        }
    }

    /// Node `i` applies one decided slot to its store, checking it agrees with every other.
    fn apply_slot(&mut self, h: &mut Harness<Event>, i: usize, slot: Slot, index: u64, entry: &Entry, dups: &[bool]) {
        assert_eq!(slot, self.next_slot[i], "n{i}: slots reach the store in order");
        // The slot's agreed time, from this node's own log (simulated time starts near 1970).
        let time = EPOCH_MS + h.nodes[i].core.as_ref().expect("it is applying").log().time_of(slot).expect("held");
        let store = &mut self.stores[i];
        let mut found = Vec::new();
        for (k, cmd) in entry.cmds.iter().enumerate() {
            let idx = index + k as u64;
            if dups.get(k).copied().unwrap_or(false) {
                skip(store, idx);
                continue;
            }
            let outcome = apply_command(store, idx, time, &cmd.text).expect("our format");
            if let Some(key) = &cmd.key {
                found.push((key.clone(), outcome));
            }
        }
        self.next_slot[i] = slot + 1;
        let newest_before = self.newest;
        for (key, outcome) in found {
            let (until, submitted) = self.counts[&key];
            self.newest = self.newest.max(submitted);
            if outcome == Outcome::Committed && time > until {
                h.problem(format!("{key} committed at {time}, but counted until {until}"));
            }
            if outcome == Outcome::Committed && !self.outcomes.contains_key(&key) && newest_before > until + CLOCKS_MS {
                h.problem(format!("{key}, which counted until {until}, committed after an attempt submitted at {newest_before}"));
            }
            match self.outcomes.get(&key) {
                Some(first) if *first != (slot, outcome.clone()) => {
                    h.problem(format!("n{i}: {key} at slot {slot} is {outcome:?}, but another node found {first:?}"));
                }
                Some(_) => {}
                None => {
                    if outcome == Outcome::Committed && let Some(earlier) = self.committed.insert(key.clone(), slot) {
                        h.problem(format!("{key} committed twice, at slots {earlier} and {slot}"));
                    }
                    self.outcomes.insert(key, (slot, outcome));
                }
            }
        }
        let hash = state_hash(&self.stores[i]);
        match self.states.get(&slot) {
            Some(&first) if first != hash => h.problem(format!("n{i}'s store differs from another node's after slot {slot}")),
            Some(_) => {}
            None => {
                self.states.insert(slot, hash);
            }
        }
        // A state digest, as haplak-db publishes one, every 16 slots.
        if (slot + 1).is_multiple_of(16) {
            h.publish_digest(i, (slot + 1, hash));
        }
        if (slot + 1).is_multiple_of(self.durable_every[i]) {
            self.durable[i] = (self.stores[i].clone(), slot + 1);
        }
    }

    fn live(&self, h: &Harness<Event>, node: usize, inc: u32) -> bool {
        h.nodes[node].core.is_some() && h.inc(node) == inc
    }

    fn random_live(&self, h: &mut Harness<Event>) -> Option<usize> {
        let live = h.alive();
        (!live.is_empty()).then(|| live[h.rng.below(live.len() as u64) as usize])
    }

    /// Runs the client's program on `node`'s store, and submits the result.
    fn attempt(&mut self, h: &mut Harness<Event>, c: usize, node: usize) {
        let snapshot = self.stores[node].clone();
        match run_program(&self.clients[c].program, &snapshot) {
            Ok(Some(envelope)) => {
                let cl = &mut self.clients[c];
                cl.attempt += 1;
                let key = format!("c{c}.{}.{}", cl.call, cl.attempt);
                self.programs.insert(key.clone(), cl.program.clone());
                let now = EPOCH_MS + h.nodes[node].core.as_ref().expect("live").cluster_ms(h.now);
                let less = COUNTS_LESS_MS.start + h.rng.below(COUNTS_LESS_MS.end - COUNTS_LESS_MS.start);
                let until = now + if h.rng.below(4) == 0 { less } else { COUNTS_MS };
                self.counts.insert(key.clone(), (until, now));
                self.submit(h, c, node, key, envelope.until(until).encode());
            }
            Ok(None) => {
                self.stats.read_only += 1;
                self.clients[c].phase = Phase::Idle;
            }
            Err(_) if !self.clients[c].rechecked => {
                // Perhaps the store was behind: look again at a linearisable snapshot.
                self.stats.rechecks += 1;
                self.clients[c].rechecked = true;
                let now = h.now;
                let (nonce, outs) = h.nodes[node].core.as_mut().expect("live").read_index(now);
                self.clients[c].phase = Phase::Rechecking { node, inc: h.inc(node), nonce, high: None };
                h.execute(self, node, outs);
            }
            Err(_) => {
                self.stats.refused += 1;
                self.clients[c].phase = Phase::Idle;
            }
        }
    }

    fn submit(&mut self, h: &mut Harness<Event>, c: usize, node: usize, key: String, text: String) {
        let now = h.now;
        let (submitted, outs) = h.nodes[node].core.as_mut().expect("live").submit(now, text.clone(), Some(key.clone()));
        self.clients[c].phase = match submitted {
            Submitted::New(_) | Submitted::Pending(_) => Phase::Waiting { node, inc: h.inc(node), key, text, since: now },
            Submitted::Decided(_) => {
                // Already decided (an earlier copy of this attempt): the node has applied it.
                self.clients[c].learnt = self.outcomes.get(&key).map(|(_, o)| o.clone());
                h.push_app(now, Event::Client(c));
                Phase::Waiting { node, inc: h.inc(node), key, text, since: now }
            }
            Submitted::Refused(_) => Phase::Waiting { node, inc: h.inc(node), key, text, since: 0 },
        };
        h.execute(self, node, outs);
    }

    fn step(&mut self, h: &mut Harness<Event>, c: usize) {
        if let Some(outcome) = self.clients[c].learnt.take() {
            self.clients[c].phase = Phase::Idle;
            match outcome {
                Outcome::Committed => {
                    self.stats.committed += 1;
                    if self.clients[c].rechecked {
                        self.stats.rechecks_that_committed += 1;
                    }
                }
                Outcome::Conflict { .. } => {
                    self.stats.conflicts += 1;
                    self.clients[c].conflicts += 1;
                    if self.clients[c].conflicts > MAX_CONFLICTS {
                        self.stats.contention += 1;
                    } else if let Some(node) = self.random_live(h) {
                        self.attempt(h, c, node);
                    }
                }
                // Too late: it changed nothing, so it is run again.
                Outcome::Expired => {
                    self.stats.expired += 1;
                    if let Some(node) = self.random_live(h) {
                        self.attempt(h, c, node);
                    }
                }
                Outcome::UniqueViolation { .. } => self.stats.unique += 1,
                other => h.problem(format!("client {c}: {other:?}")),
            }
            return;
        }
        match &self.clients[c].phase {
            Phase::Idle if h.now < CLIENT_STOP_MS => {
                let Some(node) = self.random_live(h) else { return };
                let program: Vec<Op> = (0..1 + h.rng.below(4)).map(|_| op(&mut h.rng)).collect();
                let cl = &mut self.clients[c];
                (cl.call, cl.attempt, cl.conflicts, cl.rechecked, cl.program) = (cl.call + 1, 0, 0, false, program);
                self.stats.calls += 1;
                self.attempt(h, c, node);
            }
            Phase::Idle => {}
            Phase::Waiting { node, inc, key, text, since } => {
                // Its node died, or it is taking too long: resubmit the same attempt, perhaps
                // to another node. haplak-consensus never applies a key twice.
                if (!self.live(h, *node, *inc) || h.now >= since + RESUBMIT_MS)
                    && let Some(to) = self.random_live(h)
                {
                    let (key, text) = (key.clone(), text.clone());
                    // Or, as `Database::write` does in the end, its client gives up on it.
                    if h.rng.below(3) == 0 {
                        self.stats.given_up += 1;
                        self.given_up.insert(key);
                        self.clients[c].phase = Phase::Idle;
                    } else {
                        self.stats.resubmits += 1;
                        self.submit(h, c, to, key, text);
                    }
                }
            }
            Phase::Rechecking { node, inc, high, .. } => {
                let (node, inc, high) = (*node, *inc, *high);
                if !self.live(h, node, inc) {
                    self.clients[c].phase = Phase::Idle;
                } else if let Some(high) = high
                    && self.next_slot[node] >= high
                {
                    self.attempt(h, c, node);
                }
            }
        }
    }
}

impl App for Db {
    type Event = Event;

    fn init(&mut self, h: &mut Harness<Event>) {
        for every in self.durable_every.iter_mut().take(NODES) {
            *every = 1 + h.rng.below(8);
        }
        for c in 0..CLIENTS {
            let at = CLIENT_START_MS + h.rng.below(50);
            h.push_app(at, Event::Client(c));
        }
    }

    /// A (re)started node: its store is its last durable copy, and it replays the rest of
    /// its recovered log.
    fn covered(&self, _h: &Harness<Event>, i: usize) -> Slot {
        self.durable[i].1
    }

    /// haplak-db installs a dump of a peer's database (its format and import are tested in
    /// `tests/dump.rs`): here, a copy of the donor's store at `slot`, made durable.
    fn snapshots(&self) -> bool {
        true
    }

    fn install(&mut self, h: &mut Harness<Event>, i: usize, donor: usize, slot: Slot) {
        if self.next_slot[donor] != slot {
            h.problem(format!("n{i} installs n{donor}'s state at slot {slot}, but n{donor}'s store is at {}", self.next_slot[donor]));
            return;
        }
        self.stats.installs += 1;
        self.stores[i] = self.stores[donor].clone();
        self.next_slot[i] = slot;
        self.durable[i] = (self.stores[i].clone(), slot);
        if slot > 0 && self.states.get(&(slot - 1)).is_some_and(|&first| first != state_hash(&self.stores[i])) {
            h.problem(format!("n{i} installed a state at slot {slot} that differs from the one every node had"));
        }
    }

    fn started(&mut self, h: &mut Harness<Event>, i: usize) {
        let (store, slot) = self.durable[i].clone();
        if self.next_slot[i] > slot {
            self.stats.lost_store_slots += self.next_slot[i] - slot;
        }
        self.stores[i] = store;
        self.next_slot[i] = slot;
        let log = h.nodes[i].core.as_ref().expect("started").log();
        let replay: Vec<(Slot, u64, Entry, Vec<bool>)> =
            (slot..log.len()).map(|s| (s, log.index_of(s).unwrap(), log.get(s).unwrap().clone(), log.flags(s))).collect();
        self.stats.replayed_slots += replay.len() as u64;
        for (s, index, entry, dups) in replay {
            self.apply_slot(h, i, s, index, &entry, &dups);
        }
    }

    fn applied(&mut self, h: &mut Harness<Event>, i: usize, slot: Slot, index: u64, entry: &Entry, superseded: &[Option<Dup>]) {
        let dups: Vec<bool> = superseded.iter().map(Option::is_some).collect();
        self.apply_slot(h, i, slot, index, entry, &dups);
        // Clients waiting on this node for one of these attempts learn their outcome.
        let keys: BTreeSet<&str> = entry.cmds.iter().filter_map(|c| c.key.as_deref()).collect();
        for c in 0..CLIENTS {
            if let Phase::Waiting { node, inc, key, .. } = &self.clients[c].phase
                && *node == i
                && *inc == h.inc(i)
                && keys.contains(key.as_str())
            {
                self.clients[c].learnt = self.outcomes.get(key).map(|(_, o)| o.clone());
                h.push_app(h.now, Event::Client(c));
            }
        }
    }

    fn read_index(&mut self, h: &mut Harness<Event>, i: usize, nonce: u64, high: Option<Slot>) {
        for client in self.clients.iter_mut().take(CLIENTS) {
            if let Phase::Rechecking { node, inc, nonce: n, high: h_ } = &mut client.phase
                && *node == i
                && *inc == h.inc(i)
                && *n == nonce
            {
                match high {
                    Some(high) => *h_ = Some(high),
                    None => client.phase = Phase::Idle,
                }
            }
        }
    }

    fn event(&mut self, h: &mut Harness<Event>, ev: Event) {
        let Event::Client(c) = ev;
        self.step(h, c);
        if h.now < CLIENT_STOP_MS + 20_000 {
            let next = h.now + 20 + h.rng.below(60);
            h.push_app(next, Event::Client(c));
        }
    }

    fn quiescent(&self, h: &Harness<Event>) -> bool {
        let all_applied = (0..NODES).all(|i| self.next_slot[i] == h.nodes[i].applied.len() as Slot);
        all_applied && self.stores.windows(2).all(|w| w[0] == w[1])
    }

    fn finish(&mut self, h: &mut Harness<Event>) {
        self.stats.given_up_that_committed = self.given_up.iter().filter(|k| self.committed.contains_key(*k)).count() as u64;
        // A fresh replay of the decided log, checking each committed attempt serialisable.
        let mut fresh = MemStore::with_schema(&schema());
        let mut index = 0;
        let mut time = 0;
        for (slot, (entry, flags)) in h.decided.clone() {
            time = time.max(entry.at);
            for (k, cmd) in entry.cmds.iter().enumerate() {
                if flags.get(k).copied().unwrap_or(false) {
                    skip(&mut fresh, index);
                } else {
                    let envelope = Envelope::decode(&cmd.text).expect("our envelopes");
                    let alone = cmd.key.as_ref().and_then(|k| self.programs.get(k)).map(|p| run_program(p, &fresh));
                    let outcome = apply(&mut fresh, index, EPOCH_MS + time, &envelope);
                    if outcome == Outcome::Committed
                        && let Some(alone) = alone
                        && alone.ok().flatten().map(|e| e.writes) != Some(envelope.writes.clone())
                    {
                        h.problem(format!("slot {slot}: {:?} committed but is not serialisable", cmd.key));
                    }
                }
                index += 1;
            }
        }
        for i in 0..NODES {
            if self.next_slot[i] == h.nodes[i].applied.len() as Slot && self.next_slot[i] == fresh_len(h) && self.stores[i] != fresh {
                h.problem(format!("n{i}'s store differs from a fresh replay of the log"));
            }
            if let Err(e) = self.stores[i].check_indexes() {
                h.problem(format!("n{i}: {e}"));
            }
            match event_times(&self.stores[i]) {
                Ok(times) => self.stats.events += times.len() as u64,
                Err(e) => h.problem(format!("n{i}: {e}")),
            }
            let emails = self.stores[i].index_scan(USER, "email", &haplak_db::KeyRange::all());
            let mut seen = BTreeSet::new();
            if !emails.iter().all(|(e, _)| seen.insert(e.clone())) {
                h.problem(format!("n{i}: an email has two users"));
            }
        }
    }
}

fn fresh_len(h: &Harness<Event>) -> Slot {
    h.decided.len() as Slot
}

fn simulate(cfg: SimConfig) -> (SimReport, Stats) {
    let mut db = Db::new();
    let report = haplak_consensus::sim::harness::run_with(&cfg, &mut db);
    (report, db.stats)
}

fn check(cfg: SimConfig, totals: &mut Stats) {
    let tag = format!("seed {} {:?}", cfg.seed, cfg.schedule);
    let (r, s) = simulate(cfg);
    assert!(r.problems.is_empty(), "{tag}: {:#?}", r.problems);
    assert!(r.converged, "{tag}: did not converge, logs {:?}", r.log_lens);
    assert!(s.committed > 50, "{tag}: only {} committed: {s:?}", s.committed);
    eprintln!("{tag}: {s:?}");
    for (t, n) in [
        (&mut totals.calls, s.calls),
        (&mut totals.committed, s.committed),
        (&mut totals.conflicts, s.conflicts),
        (&mut totals.expired, s.expired),
        (&mut totals.given_up, s.given_up),
        (&mut totals.given_up_that_committed, s.given_up_that_committed),
        (&mut totals.unique, s.unique),
        (&mut totals.refused, s.refused),
        (&mut totals.rechecks, s.rechecks),
        (&mut totals.rechecks_that_committed, s.rechecks_that_committed),
        (&mut totals.resubmits, s.resubmits),
        (&mut totals.replayed_slots, s.replayed_slots),
        (&mut totals.lost_store_slots, s.lost_store_slots),
        (&mut totals.installs, s.installs),
        (&mut totals.events, s.events),
    ] {
        *t += n;
    }
}

fn base(seed: u64, schedule: Schedule) -> SimConfig {
    // No blobs: haplak-db's transactions name none here.
    SimConfig { seed, schedule, loss: 0.1, dup: 0.05, items_every: 0, ..SimConfig::default() }
}

#[test]
fn the_database_survives_the_fixed_fault_schedule() {
    let mut totals = Stats::default();
    for seed in 1..=3 {
        check(base(seed, Schedule::Fixed), &mut totals);
    }
    assert!(totals.lost_store_slots > 0 && totals.replayed_slots > 0, "kills lost non-durable store state, replayed from the log: {totals:?}");
    assert!(totals.conflicts > 0 && totals.resubmits > 0, "{totals:?}");
    assert!(totals.installs > 0, "nodes left behind the compacted log installed snapshots: {totals:?}");
}

#[test]
fn the_database_survives_random_faults() {
    let mut totals = Stats::default();
    for seed in 1..=4 {
        check(base(seed, Schedule::Random), &mut totals);
    }
    assert!(totals.lost_store_slots > 0 && totals.replayed_slots > 0, "{totals:?}");
    assert!(totals.installs > 0 && totals.events > 0, "{totals:?}");
    assert!(totals.expired > 0 && totals.given_up > 0 && totals.given_up_that_committed > 0, "{totals:?}");
    eprintln!("totals: {totals:?}");
}
