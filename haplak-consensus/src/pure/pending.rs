//! Commands this node has taken on but not yet seen decided: those its
//! clients submitted, and those forwarded to it as leader.

use super::dedupe::Recent;
use super::blob::Item;
use super::types::{batch_bytes, command_bytes, wire_cost, CmdId, Command, Entry, NodeId, MAX_BATCH_BYTES, MAX_BATCH_CMDS};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Most commands held pending at once.
pub const MAX_PENDING_CMDS: usize = 100_000;
/// Most bytes of text and key held pending at once.
pub const MAX_PENDING_BYTES: usize = 256 << 20;

#[derive(Debug)]
pub struct Pending {
    id: NodeId,
    inc: u32,
    next_seq: u64,
    queue: VecDeque<Command>,
    ids: BTreeSet<CmdId>,
    /// Keys of pending commands submitted to this node.
    keys: BTreeMap<String, CmdId>,
    /// When each pending command was first, and last, forwarded to a leader.
    forwarded: BTreeMap<CmdId, (u64, u64)>,
    /// Bytes of text and key in `queue`.
    bytes: usize,
}

impl Pending {
    pub fn new(id: NodeId, inc: u32) -> Self {
        Pending { id, inc, next_seq: 0, queue: VecDeque::new(), ids: BTreeSet::new(), keys: BTreeMap::new(), forwarded: BTreeMap::new(), bytes: 0 }
    }

    /// Whether a command of `bytes` (text and key) still fits.
    pub fn has_room(&self, bytes: usize) -> bool {
        self.queue.len() < MAX_PENDING_CMDS && self.bytes + bytes <= MAX_PENDING_BYTES
    }

    /// The id of the pending command submitted here under `key`, if any.
    pub fn key_pending(&self, key: &str) -> Option<CmdId> {
        self.keys.get(key).copied()
    }

    /// Mints a new command for a client submission, remembering its key.
    pub fn create(&mut self, text: String, key: Option<String>, items: Vec<Item>) -> Command {
        let id = CmdId { node: self.id, inc: self.inc, seq: self.next_seq };
        self.next_seq += 1;
        if let Some(k) = &key {
            self.keys.insert(k.clone(), id);
        }
        Command { id, key, text, items }
    }

    /// Queues a command unless it is known to be decided or already queued.
    /// Returns whether the queue was empty before, or `None` if not queued.
    pub fn add(&mut self, cmd: Command, recent: &Recent) -> Option<bool> {
        if recent.contains(cmd.id) || !self.ids.insert(cmd.id) {
            return None;
        }
        let was_empty = self.queue.is_empty();
        self.bytes += command_bytes(&cmd);
        self.queue.push_back(cmd);
        Some(was_empty)
    }

    /// A decided entry: whatever it matches here is done.
    pub fn decided(&mut self, entry: &Entry) {
        let done: BTreeSet<CmdId> = entry.cmds.iter().map(|c| c.id).filter(|id| self.ids.remove(id)).collect();
        for c in &entry.cmds {
            if let Some(k) = &c.key {
                self.keys.remove(k);
            }
        }
        if !done.is_empty() {
            let bytes = &mut self.bytes;
            self.queue.retain(|c| {
                let keep = !done.contains(&c.id);
                if !keep {
                    *bytes -= command_bytes(c);
                }
                keep
            });
            for id in &done {
                self.forwarded.remove(id);
            }
        }
    }

    /// Drops every command `recent` says is decided (by id, or by key):
    /// after a snapshot, which decided them without this node seeing the
    /// entries.
    pub fn drop_decided(&mut self, recent: &Recent) {
        let done = |c: &Command| recent.contains(c.id) || c.key.as_deref().is_some_and(|k| recent.key(k).is_some());
        let gone: Vec<CmdId> = self.queue.iter().filter(|c| done(c)).map(|c| c.id).collect();
        if gone.is_empty() {
            return;
        }
        let bytes = &mut self.bytes;
        self.queue.retain(|c| {
            let keep = !done(c);
            if !keep {
                *bytes -= command_bytes(c);
            }
            keep
        });
        for id in &gone {
            self.ids.remove(id);
            self.forwarded.remove(id);
        }
        self.keys.retain(|_, id| !gone.contains(id));
    }

    /// Notes that these commands were forwarded to a leader at `now`.
    pub fn forwarded(&mut self, cmds: &[Command], now: u64) {
        for c in cmds {
            self.forwarded.entry(c.id).and_modify(|(_, last)| *last = now).or_insert((now, now));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// The oldest pending commands, at most `n` of them and at most
    /// [`MAX_MESSAGE_BYTES`](super::types::MAX_MESSAGE_BYTES) by wire cost (but at least one).
    pub fn batch(&self, n: usize) -> Vec<Command> {
        let mut cost = 0;
        self.queue
            .iter()
            .take(n)
            .take_while(|c| {
                let first = cost == 0;
                cost += wire_cost(c);
                first || cost <= super::types::MAX_MESSAGE_BYTES
            })
            .cloned()
            .collect()
    }

    /// The oldest pending commands not in `exclude`, not forwarded to a
    /// leader within the last `grace` ms (a leader leaves those to the node
    /// they were forwarded to for a while), and not first forwarded within
    /// the last `hold` ms (a hedger gives a lost forward time to be resent),
    /// that fit in one slot.
    pub fn proposal_batch(&self, exclude: &BTreeSet<CmdId>, now: u64, grace: u64, hold: u64) -> Vec<Command> {
        let mut out: Vec<Command> = Vec::new();
        let recent_forward = |c: &Command| self.forwarded.get(&c.id).is_some_and(|&(first, last)| last + grace > now || first + hold > now);
        for c in self.queue.iter().filter(|c| !exclude.contains(&c.id) && !recent_forward(c)) {
            if !out.is_empty() && (out.len() >= MAX_BATCH_CMDS || batch_bytes(&out) + c.text.len() > MAX_BATCH_BYTES) {
                break;
            }
            out.push(c.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queues_once_and_forgets_decided() {
        let mut recent = Recent::default();
        let mut p = Pending::new(2, 3);
        let a = p.create("a".into(), Some("k".into()), Vec::new());
        assert_eq!(a.id, CmdId { node: 2, inc: 3, seq: 0 });
        assert_eq!(p.key_pending("k"), Some(a.id));
        assert_eq!(p.add(a.clone(), &recent), Some(true));
        assert_eq!(p.add(a.clone(), &recent), None, "already queued");
        let b = p.create("b".into(), None, Vec::new());
        assert_eq!(p.add(b.clone(), &recent), Some(false));
        assert_eq!(p.batch(5).len(), 2);
        assert_eq!(p.bytes, 2 + 1, "texts and keys");
        let entry = Entry { at: 0, by: 0, cmds: vec![a.clone()] };
        p.decided(&entry);
        assert_eq!(p.proposal_batch(&BTreeSet::new(), 0, 0, 0), vec![b.clone()]);
        assert!(p.proposal_batch(&BTreeSet::from([b.id]), 0, 0, 0).is_empty());
        p.forwarded(std::slice::from_ref(&b), 100);
        assert!(p.proposal_batch(&BTreeSet::new(), 150, 100, 0).is_empty(), "recently forwarded: left to the leader");
        assert_eq!(p.proposal_batch(&BTreeSet::new(), 200, 100, 0), vec![b.clone()]);
        assert_eq!(p.proposal_batch(&BTreeSet::new(), 150, 0, 0), vec![b.clone()], "without a hold, hedgers take them at once");
        // A hedger holds them from the first forward, however often resent.
        p.forwarded(std::slice::from_ref(&b), 160);
        assert!(p.proposal_batch(&BTreeSet::new(), 170, 0, 75).is_empty(), "held: a resent forward may yet arrive");
        assert_eq!(p.proposal_batch(&BTreeSet::new(), 175, 0, 75), vec![b.clone()], "the hold counts from the first forward");
        assert_eq!(p.key_pending("k"), None);
        p.decided(&Entry { at: 0, by: 0, cmds: vec![b.clone()] });
        assert!(p.is_empty());
        assert_eq!(p.bytes, 0);
        recent.insert(b.id);
        assert_eq!(p.add(b, &recent), None, "known decided");
    }

    #[test]
    fn batches_and_the_queue_are_bounded() {
        let recent = Recent::default();
        let mut p = Pending::new(0, 1);
        let big = super::super::types::MAX_COMMAND_BYTES;
        for _ in 0..6 {
            let c = p.create("x".repeat(big), None, Vec::new());
            p.add(c, &recent);
        }
        // 4 MiB by wire cost holds three 1 MiB commands, not four.
        assert_eq!(p.batch(64).len(), 3);
        let mut huge = Pending::new(0, 1);
        let c = huge.create("x".repeat(5 * big), None, Vec::new());
        huge.add(c, &recent);
        assert_eq!(huge.batch(64).len(), 1, "the first command always goes");
        assert!(p.has_room(1) && !huge.has_room(MAX_PENDING_BYTES));
    }
}
