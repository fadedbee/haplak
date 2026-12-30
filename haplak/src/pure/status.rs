//! What the status page shows, from a node's view of the cluster (QuePaxa's [`Status`]), its
//! health, and what only the node's web server knows ([`Local`]): each figure, with the message
//! that says it. Numbers stay numbers, so each is formatted in the viewer's language.

use crate::pure::health::{Health, State};
use haplak_consensus::{Status, Verdict};
use haplak_db::FailingDeadline;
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
    /// Its peer address (`192.0.2.10:20410`).
    pub addr: String,
    /// How long ago this node heard from it, the round trip to it, and the lowest round trip
    /// seen.
    pub heard: Option<Message>,
    pub rtt: Option<Message>,
    pub rtt_min: Option<Message>,
}

/// What the node's web server knows, read beside the cluster's status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Local {
    /// WebSockets open to this node: roughly, browser tabs showing one of its live pages.
    pub connections: usize,
    /// Its certificate, when it serves HTTPS.
    pub certificate: Option<Certificate>,
    /// The time now, in unix seconds (for how long the certificate has left).
    pub now_s: i64,
    /// Deadlines whose handlers have failed on this node, and are to be tried again.
    pub failing: Vec<FailingDeadline>,
}

/// A node's certificate: the names it is for, and when it expires (unix seconds; `None` while
/// the first is still being ordered).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Certificate {
    pub names: Vec<String>,
    pub not_after: Option<i64>,
}

/// Fewer days than this left on a certificate is a renewal that has failed: Let's Encrypt's are
/// renewed with about a third of their life left (30 days of 90).
pub const CERTIFICATE_WARN_DAYS: i64 = 14;

/// How many failing deadlines the page shows.
pub const DEADLINES_SHOWN: usize = 20;

/// The page's figures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub node: u16,
    pub state: Message,
    pub serving: bool,
    /// The cluster's name and size.
    pub cluster: Message,
    /// How many nodes are functioning, of how many, and the quorum; `quorum_short` while
    /// fewer than a quorum are.
    pub quorum: Message,
    pub quorum_short: bool,
    pub leader: Message,
    pub applied: Message,
    pub log: Message,
    pub clock: Message,
    pub clock_out: bool,
    pub digests: Message,
    pub digests_bad: bool,
    pub blobs: Message,
    pub up_for: Message,
    /// Live pages open on this node, and large messages to peers it has dropped.
    pub connections: Message,
    pub dropped: Message,
    /// Its certificate (with HTTPS only); `certificate_bad` while there is none, or it has
    /// less than [`CERTIFICATE_WARN_DAYS`] left.
    pub certificate: Option<Message>,
    pub certificate_bad: bool,
    /// Deadlines that keep failing on this node: the first [`DEADLINES_SHOWN`], and how many
    /// more.
    pub deadlines: Vec<Message>,
    pub nodes: Vec<NodeRow>,
}

impl View {
    /// The page for `status`, `health` and `local` (the same node's, at the same moment).
    pub fn of(status: &Status, health: &Health, local: &Local) -> View {
        let state = match health.state {
            State::Serving if health.functioning >= health.nodes => msg!("haplak-status-serving-all", nodes = health.nodes),
            State::Serving => msg!("haplak-status-serving-some", functioning = health.functioning, nodes = health.nodes),
            State::NoQuorum => msg!("haplak-status-no-quorum"),
            State::CatchingUp => msg!("haplak-status-catching-up"),
            State::Stopped => msg!("haplak-status-stopped"),
        };
        let clock = match status.clock_offset_ms {
            Some(ms) => clock_words(ms),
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
                addr: n.addr.to_string(),
                heard: (n.id != status.id).then_some(n.last_heard_ms).flatten().map(|ms| msg!("haplak-status-heard", seconds = ms / 1000)),
                rtt: n.rtt_us.map(round_trip),
                rtt_min: n.rtt_min_us.map(lowest_round_trip),
            })
            .collect();
        let total = status.nodes.len();
        let functioning = status.nodes.iter().filter(|n| n.functioning).count();
        let quorum = haplak_consensus::pure::types::quorum(total);
        let (certificate, certificate_bad) = match &local.certificate {
            None => (None, false),
            Some(c) => {
                let names = c.names.join(", ");
                match c.not_after {
                    None => (Some(msg!("haplak-status-certificate-none", names = names)), true),
                    Some(t) if t <= local.now_s => (Some(msg!("haplak-status-certificate-expired", names = names)), true),
                    Some(t) => {
                        let days = (t - local.now_s) / 86_400;
                        (Some(msg!("haplak-status-certificate", names = names, days = days)), days < CERTIFICATE_WARN_DAYS)
                    }
                }
            }
        };
        let mut deadlines: Vec<Message> = local
            .failing
            .iter()
            .take(DEADLINES_SHOWN)
            .map(|f| msg!("haplak-status-deadline", field = format!("{}.{}", f.model, f.field), key = f.key.clone(), attempts = f.attempts, error = f.error.clone()))
            .collect();
        if local.failing.len() > DEADLINES_SHOWN {
            deadlines.push(msg!("haplak-status-deadlines-more", n = local.failing.len() - DEADLINES_SHOWN));
        }
        View {
            node: status.id,
            state,
            serving: health.is_up(),
            cluster: msg!("haplak-status-cluster", cluster = status.cluster.clone(), nodes = total),
            quorum: msg!("haplak-status-quorum", functioning = functioning, nodes = total, quorum = quorum),
            quorum_short: functioning < quorum,
            leader: msg!("haplak-status-leader", node = status.leader),
            applied: msg!("haplak-status-applied", applied = health.next_slot, known = health.known_decided),
            log: msg!("haplak-status-log", base = status.log_base, size = size(status.log_bytes), compactions = status.compactions),
            clock,
            clock_out: !status.clock_in_step && status.clock_offset_ms.is_some(),
            digests,
            digests_bad,
            blobs: msg!("haplak-status-blobs", count = status.blobs.blobs, size = size(status.blobs.blob_bytes)),
            up_for: msg!("haplak-status-up-for", minutes = status.uptime_ms / 60_000, starts = status.incarnation),
            connections: msg!("haplak-status-connections", n = local.connections),
            dropped: msg!("haplak-status-dropped", n = status.dropped_large),
            certificate,
            certificate_bad,
            deadlines,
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

/// How far a node's clock is from the cluster's, from what it adds to its own (`offset_ms`):
/// a negative offset is a clock that's ahead.
pub fn clock_words(offset_ms: i64) -> Message {
    let ms = offset_ms.unsigned_abs();
    match offset_ms {
        _ if ms < 1_000 => msg!("haplak-status-clock-near", ms = ms.max(1)),
        ..0 => msg!("haplak-status-clock-ahead", seconds = ms / 1_000),
        _ => msg!("haplak-status-clock-behind", seconds = ms / 1_000),
    }
}

/// A round trip, in µs while under a millisecond, else in ms.
pub fn round_trip(us: u64) -> Message {
    if us < 1000 { msg!("haplak-status-rtt-us", us = us) } else { msg!("haplak-status-rtt-ms", ms = us / 1000) }
}

/// The lowest round trip seen, as [`round_trip`].
pub fn lowest_round_trip(us: u64) -> Message {
    if us < 1000 { msg!("haplak-status-rtt-lowest-us", us = us) } else { msg!("haplak-status-rtt-lowest-ms", ms = us / 1000) }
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
        assert_eq!(lowest_round_trip(21_000), msg!("haplak-status-rtt-lowest-ms", ms = 21));
    }

    #[test]
    fn a_clock_is_ahead_or_behind() {
        assert_eq!(clock_words(-67_081), msg!("haplak-status-clock-ahead", seconds = 67));
        assert_eq!(clock_words(20_500), msg!("haplak-status-clock-behind", seconds = 20));
        assert_eq!(clock_words(-999), msg!("haplak-status-clock-near", ms = 999));
        assert_eq!(clock_words(0), msg!("haplak-status-clock-near", ms = 1));
    }

    /// Node 0's view of a cluster of five: `up` of them functioning.
    fn status(up: usize) -> Status {
        let peer = |i: u16| haplak_consensus::PeerStatus {
            id: i,
            name: None,
            addr: ([192, 0, 2, 10 + i as u8], 20410).into(),
            last_heard_ms: Some(1_500),
            functioning: (i as usize) < up,
            stopped: false,
            rtt_us: Some(23_900),
            rtt_min_us: Some(21_000),
        };
        Status {
            id: 0,
            name: None,
            cluster: "shop".into(),
            incarnation: 1,
            uptime_ms: 0,
            leader: 0,
            log_len: 10,
            known_decided: 10,
            log_base: 0,
            log_hot: 0,
            log_bytes: 0,
            compactions: 0,
            needs_snapshot: None,
            snapshots_served: 0,
            snapshots_installed: 0,
            snapshot: Default::default(),
            dropped_large: 2,
            alive_ms: 30_000,
            clock_offset_ms: Some(3),
            clock_in_step: true,
            digests: Verdict::Agree,
            nodes: (0..5).map(peer).collect(),
            blobs: Default::default(),
        }
    }

    fn view(up: usize, local: &Local) -> View {
        let s = status(up);
        View::of(&s, &Health::judge(0, up, 5, 10, 10), local)
    }

    #[test]
    fn the_cluster_its_quorum_and_each_node_s_address_and_round_trips() {
        let v = view(3, &Local::default());
        assert_eq!(v.cluster, msg!("haplak-status-cluster", cluster = "shop", nodes = 5usize));
        assert_eq!(v.quorum, msg!("haplak-status-quorum", functioning = 3usize, nodes = 5usize, quorum = 3usize));
        assert!(!v.quorum_short);
        assert!(view(2, &Local::default()).quorum_short, "two of five is short of a quorum");
        let n1 = &v.nodes[1];
        assert_eq!(n1.addr, "192.0.2.11:20410");
        assert_eq!(n1.rtt, Some(msg!("haplak-status-rtt-ms", ms = 23)));
        assert_eq!(n1.rtt_min, Some(msg!("haplak-status-rtt-lowest-ms", ms = 21)));
    }

    #[test]
    fn serving_says_whether_every_node_is_up() {
        let state = |up| view(up, &Local::default()).state;
        assert_eq!(state(5), msg!("haplak-status-serving-all", nodes = 5usize));
        assert_eq!(state(4), msg!("haplak-status-serving-some", functioning = 4usize, nodes = 5usize));
        assert_eq!(state(3), msg!("haplak-status-serving-some", functioning = 3usize, nodes = 5usize));
        assert_eq!(state(2), msg!("haplak-status-no-quorum"));
    }

    #[test]
    fn connections_dropped_messages_and_the_certificate() {
        let day = 86_400;
        let with = |not_after: Option<i64>| Local {
            connections: 4,
            certificate: Some(Certificate { names: vec!["shop.example".into(), "node0.shop.example".into()], not_after }),
            now_s: 1_000 * day,
            failing: Vec::new(),
        };
        let v = view(5, &with(Some(1_060 * day)));
        assert_eq!(v.connections, msg!("haplak-status-connections", n = 4usize));
        assert_eq!(v.dropped, msg!("haplak-status-dropped", n = 2u64));
        assert_eq!(v.certificate, Some(msg!("haplak-status-certificate", names = "shop.example, node0.shop.example", days = 60i64)));
        assert!(!v.certificate_bad);
        // Renewal is due with about 30 days left: under 14, it has failed.
        assert!(view(5, &with(Some(1_010 * day))).certificate_bad);
        assert_eq!(view(5, &with(Some(999 * day))).certificate, Some(msg!("haplak-status-certificate-expired", names = "shop.example, node0.shop.example")));
        let ordering = view(5, &with(None));
        assert_eq!(ordering.certificate, Some(msg!("haplak-status-certificate-none", names = "shop.example, node0.shop.example")));
        assert!(ordering.certificate_bad);
        // Without HTTPS, nothing is said of a certificate.
        assert_eq!(view(5, &Local::default()).certificate, None);
    }

    #[test]
    fn failing_deadlines_are_listed_but_not_without_end() {
        let one = |key: usize| FailingDeadline { model: "Basket".into(), field: "empty_at".into(), key: key.to_string(), attempts: 3, error: "refused: no".into() };
        assert!(view(5, &Local::default()).deadlines.is_empty());
        let v = view(5, &Local { failing: vec![one(7)], ..Local::default() });
        assert_eq!(v.deadlines, [msg!("haplak-status-deadline", field = "Basket.empty_at", key = "7", attempts = 3u32, error = "refused: no")]);
        let v = view(5, &Local { failing: (0..25).map(one).collect(), ..Local::default() });
        assert_eq!((v.deadlines.len(), v.deadlines.last()), (21, Some(&msg!("haplak-status-deadlines-more", n = 5usize))));
    }
}
