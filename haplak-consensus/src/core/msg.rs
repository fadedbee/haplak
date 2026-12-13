//! Messages.  Peer messages are JSON in signed frames, or postcard in
//! encrypted ones, as [`super::codec`] describes, carried in the frames of
//! [`super::frame`]; client messages ([`Wire`]) are plain JSON.

use super::bulk::Bulk;
use super::txt::TxtRecord;
use super::types::{CmdId, Command, Entry, NodeId, Proposal, Slot, Step};
use serde::{Deserialize, Serialize};

/// Peer-to-peer protocol messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// Proposer to recorder: `record(step, p)` on the ISR for `slot`.  `pid`
    /// names the proposer (random, new for every proposer a node starts).
    Record { slot: Slot, step: Step, p: Proposal, pid: u64 },
    /// Recorder to proposer: the `(s', f', a')` summary answering `Record {
    /// step: req, pid, .. }`.  A proposer ignores an answer for another
    /// `pid`: one held for a node while it restarted, or sent to a proposer
    /// it has since abandoned for the slot, answers another request.
    Recorded { slot: Slot, req: Step, step: Step, first: Option<Reply>, agg: Option<Reply>, pid: u64 },
    /// A decision, broadcast by the deciding proposer, or sent by a recorder in
    /// reply to a `Record` for a slot it already knows to be decided.
    Decided { slot: Slot, entry: Entry },
    /// Hands client commands to the node expected to lead the next slot.
    Forward { cmds: Vec<Command> },
    /// Heartbeat carrying the sender's log length, used to trigger catch-up.
    /// `hello` marks the first a node sends each peer after starting: the
    /// peer always answers it with its own `Status`, so a node that starts
    /// (or restarts) hears at once from every peer, even an idle one that
    /// is not due to send a heartbeat for a while.
    Status { len: u64, hello: bool },
    /// Request for log entries `start..start+max`.
    Fetch { start: Slot, max: u64 },
    /// Reply to `Fetch`.
    Entries { start: Slot, entries: Vec<Entry> },
    /// Read-index request: what is the highest slot you have recorded or
    /// know to be decided?  `nonce` identifies the request (it includes the
    /// sender's incarnation, so a reply to an earlier incarnation's request
    /// cannot be mistaken for a fresh one).
    ReadIndex { nonce: u64 },
    /// Reply to `ReadIndex`: every slot this node has recorded a value for,
    /// or knows to be decided, is below `high`.
    ReadIndexReply { nonce: u64, high: Slot },
    /// The sender's whole set of short-lived TXT records (see
    /// [`super::txt`]), as of its generation `generation`, which replaces any older
    /// one.  `generation` carries the sender's incarnation in its top 32 bits.
    Txt { generation: u64, records: Vec<TxtRecord> },
    /// Reply to `Txt`: generation `generation` is held.
    TxtAck { generation: u64 },
    /// Files moving between nodes, on the bulk stream (see [`super::bulk`]).
    /// The runtime handles these; the consensus core ignores them.
    Bulk(Bulk),
    /// Reply to a `Fetch` for slots this node has compacted away: its log
    /// starts at `base`, and is `len` long.  The asker tries another peer,
    /// and needs a snapshot if every peer has compacted past its log.
    Compacted { base: Slot, len: Slot },
}

/// A recorder's `(s', f', a')` answer to `Record { step: req, .. }`.  The
/// values are [`Reply`]s as received, and [`Proposal`]s once the proposer has
/// filled in the commands they leave out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer<T> {
    pub req: Step,
    pub step: Step,
    pub first: Option<T>,
    pub agg: Option<T>,
}

/// A proposal in a recorder's reply.  `cmds` is omitted when it equals the
/// commands of the request being answered, which is the common case: the
/// proposer fills them in from what it sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub priority: u64,
    pub proposer: NodeId,
    pub cmds: Option<Vec<Command>>,
    /// Always carried, even when the commands are left out: a stamp filled
    /// in from the request would be the request's, not the value's.
    pub stamp: u64,
}

impl Reply {
    /// The reply for `p`, answering a request that carried `request`.
    pub fn of(p: &Proposal, request: &[Command]) -> Reply {
        Reply { priority: p.priority, proposer: p.proposer, cmds: (p.cmds != request).then(|| p.cmds.clone()), stamp: p.stamp }
    }

    /// The proposal, given the commands of the request this reply answered.
    pub fn resolve(self, request: &[Command]) -> Proposal {
        Proposal { priority: self.priority, proposer: self.proposer, cmds: self.cmds.unwrap_or_else(|| request.to_vec()), stamp: self.stamp }
    }
}

/// Client traffic, as JSON frames over TCP.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wire {
    /// Client to node: append `text` to the log.  A command whose `key` was
    /// already decided is not applied again; the original slot is returned.
    Submit {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Node to client: the command was committed at `slot`.
    Committed { slot: Slot, id: CmdId },
    /// Node to client: the request failed.
    Error { reason: String },
}

impl Wire {
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("wire messages always serialise")
    }

    pub fn decode(bytes: &[u8]) -> Result<Wire, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}
