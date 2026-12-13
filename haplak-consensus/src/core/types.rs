//! Basic protocol data types.

use super::blob::Item;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Index of a node in the cluster (0-based, dense).  Sixteen bits, as on
/// the wire, so a cluster has at most 65 536 nodes.
pub type NodeId = u16;
/// Index of a log entry; each slot is decided by one consensus instance.
pub type Slot = u64;
/// Threshold logical clock: `step = 4 * round + phase`.
pub type Step = u32;

/// The highest priority `H`, reserved for the leader in round 1 of a slot.
pub const LEADER_PRIORITY: u64 = u64::MAX;

/// Slots that may be in flight at once.  The leader of slot `k` is the
/// winner of slot `k - PIPELINE`, so it is known this many slots ahead.
pub const PIPELINE: u64 = 8;

/// Most commands a proposer puts into one slot.
pub const MAX_BATCH_CMDS: usize = 32;
/// Most bytes of command text a proposer puts into one slot.
pub const MAX_BATCH_BYTES: usize = 32 * 1024;

/// Globally unique command identifier, assigned by the node a client submitted to.
///
/// `inc` (the node's incarnation, bumped on every restart) keeps ids unique
/// across restarts without needing to persist the sequence counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CmdId {
    pub node: NodeId,
    pub inc: u32,
    pub seq: u64,
}

impl fmt::Display for CmdId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.node, self.inc, self.seq)
    }
}

/// A string to be appended to the replicated log, with an optional client
/// idempotency key: a command whose key was already decided is not applied
/// again.  `items` are the blobs it refers to (see [`super::blob`]),
/// uploaded first, which the log names by their commitments.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Command {
    pub id: CmdId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
}

impl Command {
    /// A command with no items.
    pub fn new(id: CmdId, key: Option<String>, text: impl Into<String>) -> Self {
        Command { id, key, text: text.into(), items: Vec::new() }
    }
}

/// A prioritised proposal, `<priority, proposer, value>` in the paper.  The
/// value is a batch of commands.
///
/// Field order matters: the derived `Ord` compares priority first, then
/// proposer, then the commands, which is exactly the paper's "concatenate
/// and compare as one integer" rule, and the stamp last (any total order
/// keeps QuePaxa safe; last keeps its priorities in charge).  The ISR
/// aggregates proposals with `max`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Proposal {
    pub priority: u64,
    pub proposer: NodeId,
    pub cmds: Vec<Command>,
    /// Cluster time when the proposal was made, in ms since the Unix epoch
    /// (see [`super::clock`]); compared last.  Decided with the commands, so
    /// every slot has an agreed time.
    pub stamp: u64,
}

/// A decided log entry: a batch of commands.  `by` is the proposer field of
/// the winning proposal; it also nominates the leader for the next slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub by: NodeId,
    /// The winning proposal's stamp: cluster time when it was made, in ms.
    pub at: u64,
    pub cmds: Vec<Command>,
}

impl Entry {
    pub fn from_proposal(p: &Proposal) -> Self {
        Entry { by: p.proposer, at: p.stamp, cmds: p.cmds.clone() }
    }

    /// Every item the entry's commands refer to.
    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.cmds.iter().flat_map(|c| &c.items)
    }
}

/// Most bytes of text and key in one command; a longer one is refused.
pub const MAX_COMMAND_BYTES: usize = 1 << 20;
/// Most bytes, by [`wire_cost`], of the commands in one `Forward` or
/// `Entries` message.  The first item is always sent, whatever its size.
pub const MAX_MESSAGE_BYTES: usize = 4 << 20;
/// Allowance for a command's JSON apart from its text and key (its id at
/// full width, the field names and punctuation).
pub const CMD_OVERHEAD: usize = 128;

/// Bytes of command text (and items) in a batch.
pub fn batch_bytes(cmds: &[Command]) -> usize {
    cmds.iter().map(|c| c.text.len() + c.items.len() * ITEM_BYTES).sum()
}

/// Bytes of a command's text, key and items.
pub fn command_bytes(c: &Command) -> usize {
    c.text.len() + c.key.as_ref().map_or(0, String::len) + c.items.len() * ITEM_BYTES
}

/// An allowance for each item a command names: its commitment, in hex, and its JSON.
const ITEM_BYTES: usize = 72;

/// What a command counts for against [`MAX_MESSAGE_BYTES`].
pub fn wire_cost(c: &Command) -> usize {
    command_bytes(c) + CMD_OVERHEAD
}

/// Majority quorum size, `n - f` with `f = (n - 1) / 2`.
pub fn quorum(n: usize) -> usize {
    n / 2 + 1
}

/// Whether `n` nodes form a valid cluster: a positive, odd number.
///
/// An even cluster survives no more failures than one node fewer (four
/// nodes, like three, survive one), so it only adds cost.  A single node is
/// allowed for local development, although it survives no failures at all.
pub fn valid_cluster_size(n: usize) -> bool {
    n % 2 == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_sizes_are_positive_and_odd() {
        let valid: Vec<usize> = (0..=8).filter(|&n| valid_cluster_size(n)).collect();
        assert_eq!(valid, vec![1, 3, 5, 7]);
        assert_eq!((quorum(1), quorum(3), quorum(5)), (1, 2, 3));
    }
}
