//! What the status page shows, from a node's view of the cluster (QuePaxa's [`Status`]) and
//! its health: each figure, with the message that says it. Numbers stay numbers, so each is
//! formatted in the viewer's language.

use crate::core::health::{Health, State};
use haplak_consensus::{Status, Verdict};
use haplak_view::{Message, msg};

/// One node, as this node sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeRow {
    pub id: u16,
    /// `node1`, or the node's own name.
    pub name: String,
    pub me: bool,
    pub leader: bool,
    pub functioning: bool,
    /// How long ago this node heard from it, and the round trip to it.
    pub heard: Option<Message>,
    pub rtt: Option<Message>,
}

/// The page's figures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub node: u16,
    pub state: Message,
    pub serving: bool,
    pub leader: Message,
    pub applied: Message,
    pub log: Message,
    pub clock: Message,
    pub clock_out: bool,
    pub digests: Message,
    pub digests_bad: bool,
    pub blobs: Message,
    pub up_for: Message,
    pub nodes: Vec<NodeRow>,
}

impl View {
    /// The page for `status` and `health` (the same node's, at the same moment).
    pub fn of(status: &Status, health: &Health) -> View {
        let state = match health.state {
            State::Serving => "haplak-status-serving",
            State::NoQuorum => "haplak-status-no-quorum",
            State::CatchingUp => "haplak-status-catching-up",
        };
        let clock = match status.clock_offset_ms {
            Some(ms) => msg!("haplak-status-clock-offset", ms = ms),
            None => msg!("haplak-status-clock-unknown"),
        };
        let (digests, digests_bad) = match &status.digests {
            Verdict::Agree => (msg!("haplak-status-digests-agree"), false),
            Verdict::Disagree { slots } => (msg!("haplak-status-digests-disagree", slots = *slots), true),
            Verdict::Outvoted { slots, .. } => (msg!("haplak-status-digests-outvoted", slots = *slots), true),
        };
        let nodes = status
            .nodes
            .iter()
            .map(|n| NodeRow {
                id: n.id,
                name: n.name.clone().unwrap_or_else(|| format!("node{}", n.id)),
                me: n.id == status.id,
                leader: n.id == status.leader,
                functioning: n.functioning,
                heard: (n.id != status.id).then_some(n.last_heard_ms).flatten().map(|ms| msg!("haplak-status-heard", seconds = ms / 1000)),
                rtt: n.rtt_us.map(round_trip),
            })
            .collect();
        View {
            node: status.id,
            state: Message::new(state),
            serving: health.is_up(),
            leader: msg!("haplak-status-leader", node = status.leader),
            applied: msg!("haplak-status-applied", applied = health.next_slot, known = health.known_decided),
            log: msg!("haplak-status-log", base = status.log_base, size = size(status.log_bytes), compactions = status.compactions),
            clock,
            clock_out: !status.clock_in_step && status.clock_offset_ms.is_some(),
            digests,
            digests_bad,
            blobs: msg!("haplak-status-blobs", count = status.blobs.blobs, size = size(status.blobs.blob_bytes)),
            up_for: msg!("haplak-status-up-for", minutes = status.uptime_ms / 60_000, starts = status.incarnation),
            nodes,
        }
    }
}

/// A size, in the unit that suits it (whole numbers only: messages take no fractions).
pub fn size(bytes: u64) -> Message {
    const K: u64 = 1024;
    match bytes {
        b if b < K => msg!("haplak-size-bytes", n = b),
        b if b < K * K => msg!("haplak-size-kb", n = b / K),
        b if b < K * K * K => msg!("haplak-size-mb", n = b / (K * K)),
        b => msg!("haplak-size-gb", n = b / (K * K * K)),
    }
}

/// A round trip, in µs while under a millisecond, else in ms.
pub fn round_trip(us: u64) -> Message {
    if us < 1000 { msg!("haplak-status-rtt-us", us = us) } else { msg!("haplak-status-rtt-ms", ms = us / 1000) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_round_trips() {
        assert_eq!(size(512), msg!("haplak-size-bytes", n = 512));
        assert_eq!(size(3 * 1024 * 1024 + 5), msg!("haplak-size-mb", n = 3));
        assert_eq!(size(5 << 30), msg!("haplak-size-gb", n = 5));
        assert_eq!(round_trip(412), msg!("haplak-status-rtt-us", us = 412));
        assert_eq!(round_trip(23_900), msg!("haplak-status-rtt-ms", ms = 23));
    }
}
