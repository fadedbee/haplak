//! A node's health, as `/up` reports it: serving only when it can do its job, so a load
//! balancer or a rolling restart waits for it.

use serde::Serialize;

/// How far behind the longest log a node may apply and still count as caught up: a node
/// applying a busy cluster's writes is always a few slots behind.
pub const CAUGHT_UP_SLACK: u64 = 64;

/// What a node can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// It serves, a quorum is functioning, and it has applied (nearly) every decided slot.
    Serving,
    /// Too few nodes are functioning for anything to be decided: writes would wait.
    NoQuorum,
    /// It is still applying slots the cluster decided while it was away.
    CatchingUp,
}

/// A node's health, and the figures it was judged from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Health {
    pub state: State,
    pub node: u16,
    /// How many of the cluster's nodes (this one included) are functioning.
    pub functioning: usize,
    pub nodes: usize,
    /// The next slot this node will apply, and the longest log it knows of.
    pub next_slot: u64,
    pub known_decided: u64,
}

impl Health {
    /// Judges a node: a quorum first (without one nothing moves), then catching up.
    pub fn judge(node: u16, functioning: usize, nodes: usize, next_slot: u64, known_decided: u64) -> Health {
        let state = if functioning * 2 <= nodes {
            State::NoQuorum
        } else if known_decided > next_slot + CAUGHT_UP_SLACK {
            State::CatchingUp
        } else {
            State::Serving
        };
        Health { state, node, functioning, nodes, next_slot, known_decided }
    }

    /// `/up` answers 200 for this, and 503 otherwise.
    pub fn is_up(&self) -> bool {
        self.state == State::Serving
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judged_by_quorum_then_lag() {
        assert_eq!(Health::judge(0, 3, 3, 100, 100).state, State::Serving);
        assert_eq!(Health::judge(0, 2, 3, 100, 100 + CAUGHT_UP_SLACK).state, State::Serving);
        assert_eq!(Health::judge(0, 2, 3, 100, 101 + CAUGHT_UP_SLACK).state, State::CatchingUp);
        assert_eq!(Health::judge(0, 1, 3, 0, 900).state, State::NoQuorum, "no quorum outranks lag");
        assert_eq!(Health::judge(0, 2, 4, 0, 0).state, State::NoQuorum, "half isn't a quorum");
        assert_eq!(Health::judge(0, 1, 1, 0, 0).state, State::Serving, "a single node is its own quorum");
        assert!(Health::judge(0, 3, 3, 1, 1).is_up());
    }

    #[test]
    fn serialises_for_operators() {
        let json = serde_json::to_value(Health::judge(1, 3, 3, 7, 7)).unwrap();
        assert_eq!(json, serde_json::json!({"state": "serving", "node": 1, "functioning": 3, "nodes": 3, "next_slot": 7, "known_decided": 7}));
    }
}
