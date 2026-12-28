//! State digests: a check that every node's
//! application did the same with the log.
//!
//! The application (haplak-db) publishes, every so often, an opaque digest of
//! what it did with the log so far: `(slots, digest)`, its digest after
//! applying `slots` slots.  Every frame carries the sender's last few
//! ([`KEEP`]), so this costs no messages, nodes that publish at different
//! paces still overlap, and a lost frame is repaired by the next; each node
//! keeps the last few of every peer's.
//! Comparing them at the same slot catches a bug in determinism (a handler
//! that reads a clock, a rule applied differently) as a loud stop instead of
//! silent divergence:
//!
//! * a node whose digest a quorum of its peers agree on, and differs from,
//!   is **outvoted**: it is the wrong one, and the application halts it;
//! * any other disagreement is reported, and the node carries on.
//!
//! Pure.

use super::types::{quorum, NodeId, Slot};
use std::collections::BTreeMap;

/// A digest: after applying `.0` slots, the application's digest `.1`.
pub type Digest = (Slot, u64);

/// How many of each node's latest digests are kept.
pub const KEEP: usize = 4;

/// What the digests say.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Verdict {
    /// Every peer heard from at a slot this node has a digest for agrees.
    Agree,
    /// After `slots` slots, a quorum of peers agree on `theirs`, and this
    /// node has `mine`: it is the one that diverged.
    Outvoted { slots: Slot, mine: u64, theirs: u64 },
    /// After `slots` slots, some peer disagrees, but no quorum against this node.
    Disagree { slots: Slot },
}

/// This node's latest digests, and every peer's.
#[derive(Clone, Debug)]
pub struct Digests {
    me: NodeId,
    own: BTreeMap<Slot, u64>,
    peers: Vec<BTreeMap<Slot, u64>>,
}

fn keep_latest(m: &mut BTreeMap<Slot, u64>) {
    while m.len() > KEEP {
        m.pop_first();
    }
}

impl Digests {
    pub fn new(me: NodeId, n: usize) -> Digests {
        Digests { me, own: BTreeMap::new(), peers: vec![BTreeMap::new(); n] }
    }

    /// This node's application published a digest.
    pub fn publish(&mut self, d: Digest) {
        self.own.insert(d.0, d.1);
        keep_latest(&mut self.own);
    }

    /// This node's latest.
    pub fn latest(&self) -> Option<Digest> {
        self.own.last_key_value().map(|(s, d)| (*s, *d))
    }

    /// This node's last few, oldest first, which every frame carries.
    pub fn recent(&self) -> Vec<Digest> {
        self.own.iter().map(|(s, d)| (*s, *d)).collect()
    }

    /// A digest a peer's frame carried.
    pub fn heard(&mut self, from: NodeId, d: Digest) {
        if from == self.me {
            return;
        }
        if let Some(m) = self.peers.get_mut(from as usize) {
            m.insert(d.0, d.1);
            keep_latest(m);
        }
    }

    /// The highest slot of this node's digests at which a quorum (this
    /// node included) published the same digest: its application's state
    /// after that many slots is confirmed by a quorum, so the log below may
    /// be compacted (see `NodeHandle::digest_agreed_through`).
    pub fn agreed_through(&self) -> Option<Slot> {
        let q = quorum(self.peers.len());
        self.own.iter().rev().find(|(slots, mine)| 1 + self.peers.iter().filter(|m| m.get(slots) == Some(mine)).count() >= q).map(|(s, _)| *s)
    }

    /// Outvoted at the earliest slot where a quorum of peers agree against
    /// this node; otherwise a disagreement at the earliest slot where any
    /// peer differs; otherwise agreement.
    pub fn verdict(&self) -> Verdict {
        let q = quorum(self.peers.len());
        let mut disagree = None;
        for (&slots, &mine) in &self.own {
            let theirs: Vec<u64> = self.peers.iter().filter_map(|m| m.get(&slots).copied()).filter(|d| *d != mine).collect();
            for &d in &theirs {
                if theirs.iter().filter(|&&x| x == d).count() >= q {
                    return Verdict::Outvoted { slots, mine, theirs: d };
                }
            }
            if !theirs.is_empty() {
                disagree.get_or_insert(Verdict::Disagree { slots });
            }
        }
        disagree.unwrap_or(Verdict::Agree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_outvoted_by_a_quorum_of_peers_is_the_wrong_one() {
        let mut d = Digests::new(0, 3);
        d.publish((16, 7));
        assert_eq!(d.verdict(), Verdict::Agree, "nothing heard");
        d.heard(1, (16, 7));
        assert_eq!(d.verdict(), Verdict::Agree);
        d.heard(2, (16, 9));
        assert_eq!(d.verdict(), Verdict::Disagree { slots: 16 }, "one against one: no quorum against this node");
        let mut wrong = Digests::new(2, 3);
        wrong.publish((16, 9));
        wrong.heard(0, (16, 7));
        wrong.heard(1, (16, 7));
        assert_eq!(wrong.verdict(), Verdict::Outvoted { slots: 16, mine: 9, theirs: 7 });
        // Outvoted at a later slot outweighs a disagreement at an earlier one.
        let mut later = Digests::new(2, 3);
        later.publish((16, 9));
        later.publish((32, 9));
        later.heard(0, (16, 7));
        later.heard(0, (32, 8));
        later.heard(1, (32, 8));
        assert_eq!(later.verdict(), Verdict::Outvoted { slots: 32, mine: 9, theirs: 8 });
    }

    #[test]
    fn only_digests_at_the_same_slot_are_compared_and_few_are_kept() {
        let mut d = Digests::new(0, 3);
        d.publish((32, 7));
        d.heard(1, (16, 1));
        d.heard(2, (48, 2));
        assert_eq!(d.verdict(), Verdict::Agree, "no peer published at slot 32");
        let mut d = Digests::new(0, 3);
        for s in 1..=6 {
            d.publish((s * 16, s));
        }
        assert_eq!(d.latest(), Some((96, 6)));
        assert_eq!(d.recent(), [(48, 3), (64, 4), (80, 5), (96, 6)]);
        d.heard(0, (96, 0));
        assert_eq!(d.verdict(), Verdict::Agree, "its own frames don't count");
    }

    #[test]
    fn agreed_through_needs_a_quorum_including_this_node() {
        let mut d = Digests::new(0, 5);
        for s in 1..=4 {
            d.publish((s * 16, s));
        }
        assert_eq!(d.agreed_through(), None);
        d.heard(1, (32, 2));
        assert_eq!(d.agreed_through(), None, "two of five");
        d.heard(2, (32, 2));
        assert_eq!(d.agreed_through(), Some(32));
        d.heard(3, (64, 9));
        d.heard(4, (64, 9));
        d.heard(1, (64, 4));
        assert_eq!(d.agreed_through(), Some(32), "at 64 only two agree with this node");
        d.heard(2, (64, 4));
        assert_eq!(d.agreed_through(), Some(64));
    }
}
