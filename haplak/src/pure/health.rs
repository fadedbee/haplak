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
    /// It has stopped applying the log: nothing can be saved here, and what it shows is old.
    Stopped,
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

    /// The same node, once its database has stopped: that outranks the rest.
    pub fn stopped(self) -> Health {
        Health { state: State::Stopped, ..self }
    }

    /// `/up` answers 200 for this, and 503 otherwise.
    pub fn is_up(&self) -> bool {
        self.state == State::Serving
    }

    /// What a node that doesn't serve yet is waiting for, in words for its log (`None` once it
    /// serves).
    pub fn waiting_for(&self) -> Option<String> {
        match self.state {
            State::Serving => None,
            State::NoQuorum => Some(format!(
                "waiting for a quorum: {} of the {} nodes heard from, {} needed",
                self.functioning,
                self.nodes,
                self.nodes / 2 + 1
            )),
            State::Stopped => Some("stopped".into()),
            State::CatchingUp => Some(format!("catching up: applied {} of the {} changes decided", self.next_slot, self.known_decided)),
        }
    }
}

/// Whether the cluster has no majority because nodes were stopped, which is certain, where
/// silence may be only a moment's lag. `others` is every node but this one: whether it said that
/// it was stopping, and how long ago (in ms) it was last heard from. Those silent for longer than
/// `lag_ms` don't count as there either.
pub fn stopped_below_majority(others: &[(bool, Option<u64>)], lag_ms: u64) -> bool {
    let there = others.iter().filter(|(stopped, heard)| !stopped && heard.is_some_and(|ms| ms <= lag_ms)).count();
    let nodes = others.len() + 1;
    others.iter().any(|(stopped, _)| *stopped) && (there + 1) * 2 <= nodes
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
        assert!(!Health::judge(0, 3, 3, 1, 1).stopped().is_up(), "however little it has missed");
    }

    #[test]
    fn a_majority_lost_to_stopped_nodes_is_certain() {
        const LAG: u64 = 5_500;
        let (up, lagging, silent, stopped, never) = ((false, Some(10)), (false, Some(LAG)), (false, Some(LAG + 1)), (true, Some(10)), (false, None));
        let short = |others: &[(bool, Option<u64>)]| stopped_below_majority(others, LAG);
        assert!(short(&[stopped, stopped]));
        assert!(!short(&[up, stopped]), "two of three");
        assert!(short(&[silent, stopped]) && short(&[never, stopped]), "the other went some time ago");
        assert!(!short(&[lagging, stopped]), "the other may yet be there");
        assert!(!short(&[silent, silent]) && !short(&[never, never]), "nobody said so");
        assert!(short(&[up, stopped, stopped]), "two of four aren't a majority");
        assert!(!short(&[]), "a single node is its own majority");
    }

    #[test]
    fn a_starting_node_says_what_it_waits_for() {
        assert_eq!(Health::judge(0, 3, 3, 10, 10).waiting_for(), None);
        assert_eq!(Health::judge(0, 2, 5, 0, 0).waiting_for().as_deref(), Some("waiting for a quorum: 2 of the 5 nodes heard from, 3 needed"));
        assert_eq!(Health::judge(0, 3, 5, 10, 500).waiting_for().as_deref(), Some("catching up: applied 10 of the 500 changes decided"));
    }

    #[test]
    fn serialises_for_operators() {
        let json = serde_json::to_value(Health::judge(1, 3, 3, 7, 7)).unwrap();
        assert_eq!(json, serde_json::json!({"state": "serving", "node": 1, "functioning": 3, "nodes": 3, "next_slot": 7, "known_decided": 7}));
    }
}
