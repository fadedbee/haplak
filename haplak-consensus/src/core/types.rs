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
///
/// As JSON (the log's lines, and signed frames), a text that is exactly one
/// JSON value (a haplak-db transaction, say) is written as that JSON,
/// `"json":{"n":3}`, so a log line reads as it means; any other text is a
/// string, `"text":"..."`.  Either is read back as exactly the text written.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Command {
    pub id: CmdId,
    pub key: Option<String>,
    pub text: String,
    pub items: Vec<Item>,
}

/// A [`Command`] as it is written.
#[derive(Serialize)]
struct CommandOut<'a> {
    id: CmdId,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<&'a String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    json: Option<&'a serde_json::value::RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(skip_serializing_if = "<[Item]>::is_empty")]
    items: &'a [Item],
}

/// A [`Command`] as it is read: one of `json` and `text`.
#[derive(Deserialize)]
struct CommandIn {
    id: CmdId,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    json: Option<Box<serde_json::value::RawValue>>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    items: Vec<Item>,
}

impl Serialize for Command {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        // Only a text that is one JSON value and nothing else (no spaces around it) can be
        // read back as itself, and only a JSON writer writes it as it is. (`null` would be
        // read as no `json` at all.)
        let raw = s.is_human_readable().then(|| serde_json::from_str::<&serde_json::value::RawValue>(&self.text).ok()).flatten();
        let json = raw.filter(|raw| raw.get() == self.text && self.text != "null");
        let text = json.is_none().then_some(self.text.as_str());
        CommandOut { id: self.id, key: self.key.as_ref(), json, text, items: &self.items }.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Command {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Command, D::Error> {
        let c = CommandIn::deserialize(d)?;
        let text = match (c.json, c.text) {
            (Some(raw), None) => Box::<str>::from(raw).into_string(),
            (None, Some(text)) => text,
            (Some(_), Some(_)) => return Err(serde::de::Error::custom("a command has a json or a text, not both")),
            (None, None) => return Err(serde::de::Error::missing_field("text")),
        };
        Ok(Command { id: c.id, key: c.key, text, items: c.items })
    }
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
    fn a_json_command_is_written_as_json_and_read_back_exactly() {
        let cmd = |text: &str| Command { id: CmdId { node: 0, inc: 1, seq: 2 }, key: None, text: text.into(), items: Vec::new() };
        let tx = r#"{"n":1.0, "a":"\u00e9"}"#;
        assert_eq!(serde_json::to_string(&cmd(tx)).unwrap(), format!(r#"{{"id":{{"node":0,"inc":1,"seq":2}},"json":{tx}}}"#));
        // Anything else is a string: so is JSON with spaces around it, which reading would lose.
        assert_eq!(serde_json::to_string(&cmd(" 1")).unwrap(), r#"{"id":{"node":0,"inc":1,"seq":2},"text":" 1"}"#);
        for text in [tx, "hello", " 1", "1 ", "", r#""quoted""#, "[1,2.50]", "null", "{bad", "1e3", "-0"] {
            let c = cmd(text);
            assert_eq!(serde_json::from_str::<Command>(&serde_json::to_string(&c).unwrap()).unwrap(), c, "{text:?}");
        }
        // Lines written before: a JSON command as a string.
        let old: Command = serde_json::from_str(r#"{"id":{"node":0,"inc":1,"seq":2},"text":"{\"n\":1}"}"#).unwrap();
        assert_eq!(old.text, r#"{"n":1}"#);
        for bad in [r#"{"id":{"node":0,"inc":1,"seq":2},"text":"a","json":1}"#, r#"{"id":{"node":0,"inc":1,"seq":2}}"#] {
            assert!(serde_json::from_str::<Command>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn cluster_sizes_are_positive_and_odd() {
        let valid: Vec<usize> = (0..=8).filter(|&n| valid_cluster_size(n)).collect();
        assert_eq!(valid, vec![1, 3, 5, 7]);
        assert_eq!((quorum(1), quorum(3), quorum(5)), (1, 2, 3));
    }
}
