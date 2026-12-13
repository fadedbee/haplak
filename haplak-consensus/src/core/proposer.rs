//! QuePaxa proposer for a single slot (the paper's Algorithm 4).
//!
//! The proposer drives the recorders' ISRs through steps `4r + phase`:
//!
//! * phase 0, propose: random priorities (except the round-1 leader, which
//!   uses `H`); adopt the best *first* value of the quorum.  If every first
//!   value is the leader's `H`-priority proposal, decide (the fast path).
//! * phase 1, spread E: no action.
//! * phase 2, gather E / spread C: decide if `p` equals the best prior-step
//!   aggregate of the quorum.
//! * phase 3, gather C: adopt the best prior-step aggregate for the next round.
//!
//! In any phase, a reply with a higher step makes the proposer catch up by
//! adopting that step and that recorder's first value.

use super::msg::{Answer, Msg, Reply};
use super::rng::Rng;
use super::types::{quorum, Command, NodeId, Proposal, Slot, Step, LEADER_PRIORITY};
use std::collections::BTreeMap;

/// Steps whose sent commands are remembered, for resolving elided replies.
const SENT_HISTORY: Step = 16;

/// Round 1, phase 0.
pub const FIRST_STEP: Step = 4;

/// What one recorder answered in the current step.
#[derive(Clone, Debug)]
struct Got {
    first: Option<Proposal>,
    agg: Option<Proposal>,
}

/// The result of handling one reply.
#[derive(Debug)]
pub struct Progress {
    pub outcome: Outcome,
    /// `Record` messages to send.
    pub sends: Vec<(NodeId, Msg)>,
    /// The reply showed a later step, which this proposer has caught up to.
    pub caught_up: bool,
    /// The reply completed a quorum for a step, which took this many ms.
    pub round_trip: Option<u64>,
    /// With floors (the prototype): phase 0 left out a stale first value
    /// (R4a), or a catch-up to a stale first value was ignored (R4b).
    pub stale_filtered: bool,
    pub stale_catch_up: bool,
}

impl Progress {
    fn pending() -> Progress {
        Progress { outcome: Outcome::Pending, sends: Vec::new(), caught_up: false, round_trip: None, stale_filtered: false, stale_catch_up: false }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pending,
    /// Consensus detected.  `step` says where (step 4 means the fast path).
    Decided { p: Proposal, step: Step },
}

#[derive(Clone, Debug)]
pub struct Proposer {
    pub slot: Slot,
    n: usize,
    leader: bool,
    step: Step,
    p: Proposal,
    /// `p_j` sent to each recorder in the current step (kept for retransmission).
    sent: Vec<Proposal>,
    /// The commands sent at each recent step (the same to every recorder),
    /// so a reply that omits commands equal to its request can be resolved.
    sent_cmds: BTreeMap<Step, Vec<Command>>,
    replies: Vec<Option<Got>>,
    pub retry_at: u64,
    /// When the current step's requests went out.
    step_started: u64,
    /// This proposer's id, sent with its requests and echoed in answers.
    pid: u64,
}

impl Proposer {
    /// `stamp` is cluster time now, in ms (see [`super::clock`]); `pid` a
    /// random id, new for every proposer.
    pub fn new(slot: Slot, me: NodeId, n: usize, leader: bool, cmds: Vec<Command>, stamp: u64, pid: u64) -> Self {
        Proposer {
            slot,
            n,
            leader,
            step: FIRST_STEP,
            p: Proposal { priority: LEADER_PRIORITY, proposer: me, cmds, stamp },
            sent: Vec::new(),
            sent_cmds: BTreeMap::new(),
            replies: vec![None; n],
            retry_at: 0,
            step_started: 0,
            pid,
        }
    }

    /// This proposer's id: answers for another are not for it.
    pub fn pid(&self) -> u64 {
        self.pid
    }

    pub fn step(&self) -> Step {
        self.step
    }

    /// The stamp of the value this proposer currently stands for.
    pub fn stamp(&self) -> u64 {
        self.p.stamp
    }

    /// The commands this proposer currently stands for.
    pub fn cmds(&self) -> &[Command] {
        &self.p.cmds
    }

    /// Prepares `p_j` for every recorder and returns the `Record` messages.
    pub fn start_step(&mut self, rng: &mut Rng, now: u64, retry_ms: u64) -> Vec<(NodeId, Msg)> {
        let randomise = self.step.is_multiple_of(4) && (self.step > FIRST_STEP || !self.leader);
        self.sent = (0..self.n)
            .map(|_| {
                let mut pj = self.p.clone();
                if randomise {
                    pj.priority = rng.range(1, LEADER_PRIORITY - 1);
                }
                pj
            })
            .collect();
        self.replies = vec![None; self.n];
        self.retry_at = now + retry_ms;
        self.step_started = now;
        self.sent_cmds.insert(self.step, self.p.cmds.clone());
        self.sent_cmds = self.sent_cmds.split_off(&self.step.saturating_sub(SENT_HISTORY));
        (0..self.n).map(|j| (j as NodeId, self.record_msg(j))).collect()
    }

    /// Fills in a reply's commands from what was sent at step `req`.  `None`
    /// if the reply omits them and that step is no longer remembered.
    pub fn resolve(&self, req: Step, reply: Reply) -> Option<Proposal> {
        match reply.cmds {
            Some(_) => Some(reply.resolve(&[])),
            None => self.sent_cmds.get(&req).map(|cmds| reply.resolve(cmds)),
        }
    }

    /// Re-sends the current step's request to recorders that have not answered.
    pub fn retransmit(&mut self, now: u64, retry_ms: u64) -> Vec<(NodeId, Msg)> {
        self.retry_at = now + retry_ms;
        (0..self.n)
            .filter(|&j| self.replies[j].is_none())
            .map(|j| (j as NodeId, self.record_msg(j)))
            .collect()
    }

    fn record_msg(&self, j: usize) -> Msg {
        Msg::Record { slot: self.slot, step: self.step, p: self.sent[j].clone(), pid: self.pid }
    }

    /// Handles a recorder's answer (with its commands filled in by
    /// [`resolve`](Self::resolve)): whether the slot is decided, and what to
    /// send.  `floor` is the quorum floor at this slot, with floors switched
    /// on (the prototype: see [`super::floor`]); 0 otherwise.
    pub fn on_reply(&mut self, from: NodeId, a: Answer<Proposal>, rng: &mut Rng, now: u64, retry_ms: u64, floor: u64) -> Progress {
        let stale = |v: &Proposal| v.stamp < floor;
        if a.step > self.step {
            // Catch up to step s' and take f' as our proposal template.
            let Some(f) = a.first else { return Progress::pending() };
            // R4b: not to a stale value, which no quorum will record (as if lost).
            if stale(&f) {
                return Progress { stale_catch_up: true, ..Progress::pending() };
            }
            self.step = a.step;
            self.p = f;
            return Progress { sends: self.start_step(rng, now, retry_ms), caught_up: true, ..Progress::pending() };
        }
        // Only replies to *this* step's request count towards its quorum: a reply
        // to an older request does not show that our current value was recorded.
        let j = from as usize;
        if a.step != self.step || a.req != self.step || j >= self.n || self.replies[j].is_some() {
            return Progress::pending();
        }
        self.replies[j] = Some(Got { first: a.first, agg: a.agg });
        let got: Vec<&Got> = self.replies.iter().flatten().collect();
        if got.len() < quorum(self.n) {
            return Progress::pending();
        }
        let round_trip = Some(now.saturating_sub(self.step_started));
        let decided = |p: Proposal, step| Progress { outcome: Outcome::Decided { p, step }, round_trip, ..Progress::pending() };
        let best_agg = || got.iter().filter_map(|r| r.agg.as_ref()).max().cloned();
        let mut stale_filtered = false;
        match self.step % 4 {
            0 => {
                let firsts: Vec<&Proposal> = got.iter().filter_map(|r| r.first.as_ref()).collect();
                let fast = firsts.len() == got.len()
                    && firsts[0].priority == LEADER_PRIORITY
                    && firsts.iter().all(|f| *f == firsts[0]);
                if fast {
                    return decided(firsts[0].clone(), self.step);
                }
                // R4a: the highest first value that isn't stale.  If none
                // is left, this proposer's own value, at the priority it was
                // sent with: `p` still holds `H` from `new`, which only the
                // leader may send (the sent copies were randomised).
                stale_filtered = firsts.iter().any(|f| stale(f));
                match firsts.into_iter().filter(|f| !stale(f)).max() {
                    Some(best) => self.p = best.clone(),
                    None => self.p.priority = self.sent.first().map_or(self.p.priority, |s| s.priority),
                }
            }
            1 => {}
            2 => {
                if best_agg().as_ref() == Some(&self.p) {
                    return decided(self.p.clone(), self.step);
                }
            }
            _ => {
                if let Some(best) = best_agg() {
                    self.p = best;
                }
            }
        }
        self.step += 1;
        Progress { sends: self.start_step(rng, now, retry_ms), round_trip, stale_filtered, ..Progress::pending() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::isr::Isr;
    use crate::core::types::CmdId;

    fn cmd(node: NodeId, text: &str) -> Vec<Command> {
        vec![Command { id: CmdId { node, inc: 0, seq: 0 }, key: None, text: text.into(), items: Vec::new() }]
    }

    /// Delivers `sends` to `isrs` synchronously, feeding each reply straight back.
    fn drive(prop: &mut Proposer, isrs: &mut [Isr], rng: &mut Rng, mut sends: Vec<(NodeId, Msg)>, only: &[usize]) -> Outcome {
        for _ in 0..1000 {
            let mut next = Vec::new();
            for (to, m) in sends.drain(..) {
                if !only.contains(&(to as usize)) {
                    continue;
                }
                let Msg::Record { step, p, .. } = m else { unreachable!() };
                let s = isrs[to as usize].record(step, p);
                let progress = prop.on_reply(to, Answer { req: step, step: s.step, first: s.first, agg: s.agg }, rng, 0, 10, 0);
                if let Outcome::Decided { .. } = progress.outcome {
                    return progress.outcome;
                }
                next.extend(progress.sends);
            }
            sends = next;
        }
        panic!("no decision");
    }

    #[test]
    fn leader_fast_path_decides_in_step_4() {
        let mut isrs = vec![Isr::default(); 5];
        let mut rng = Rng::from_key(&[1]);
        let mut prop = Proposer::new(0, 0, 5, true, cmd(0, "a"), 1_764_000_000_000, 7);
        let sends = prop.start_step(&mut rng, 0, 10);
        match drive(&mut prop, &mut isrs, &mut rng, sends, &[0, 1, 2, 3, 4]) {
            Outcome::Decided { p, step } => {
                assert_eq!(step, 4);
                assert_eq!((p.cmds[0].text.as_str(), p.stamp), ("a", 1_764_000_000_000), "decided with its stamp");
            }
            Outcome::Pending => unreachable!(),
        }
    }

    #[test]
    fn non_leader_decides_on_slow_path_with_minority_down() {
        let mut isrs = vec![Isr::default(); 5];
        let mut rng = Rng::from_key(&[2]);
        let mut prop = Proposer::new(0, 3, 5, false, cmd(3, "b"), 1_764_000_000_000, 8);
        let sends = prop.start_step(&mut rng, 0, 10);
        match drive(&mut prop, &mut isrs, &mut rng, sends, &[1, 2, 3]) {
            Outcome::Decided { p, step } => {
                assert!(step >= 6, "random priorities cannot use the fast path");
                assert_eq!(p.cmds[0].text, "b");
            }
            Outcome::Pending => unreachable!(),
        }
    }
}
