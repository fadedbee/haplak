//! `/metrics`' text: a node's figures in Prometheus's text format, for a monitoring system
//! to collect and graph, and alert on.

use crate::pure::health::Health;
use haplak_consensus::{Status, Verdict};
use haplak_view::pure::figures::Snapshot;
use std::fmt::Write;

/// The HTTP responses a node has given since it started, by class (1xx to 5xx).
pub type Responses = [u64; 5];

/// Every figure, for `status` and `health` (the same node's, at the same moment), the
/// database file's size, and the responses given.
pub fn render(status: &Status, health: &Health, db_bytes: Option<u64>, responses: &Responses) -> String {
    render_with(status, health, db_bytes, responses, None)
}

/// As [`render`], with the live pages' figures too, if given: how many are open, the round
/// trips to their browsers, and the sockets that came back after their page lost one.
pub fn render_with(status: &Status, health: &Health, db_bytes: Option<u64>, responses: &Responses, pages: Option<(usize, &Snapshot)>) -> String {
    let mut out = String::new();
    let mut metric = |name: &str, kind: &str, help: &str, samples: &[(String, f64)]| {
        let _ = writeln!(out, "# HELP haplak_{name} {help}\n# TYPE haplak_{name} {kind}");
        for (labels, value) in samples {
            let _ = writeln!(out, "haplak_{name}{labels} {value}");
        }
    };
    let one = |v: f64| vec![(String::new(), v)];
    let per_node = |f: &dyn Fn(&haplak_consensus::PeerStatus) -> Option<f64>| -> Vec<(String, f64)> {
        status.nodes.iter().filter_map(|n| f(n).map(|v| (format!("{{node=\"{}\"}}", n.id), v))).collect()
    };
    let flag = |b: bool| if b { 1.0 } else { 0.0 };

    metric("up", "gauge", "1 if this node serves: most nodes are up, and it has caught up (as /up says).", &one(flag(health.is_up())));
    metric("nodes", "gauge", "The cluster's nodes.", &one(status.nodes.len() as f64));
    metric("nodes_functioning", "gauge", "The nodes this node has heard from recently, itself included.", &one(health.functioning as f64));
    metric("node_functioning", "gauge", "1 for each node this node has heard from recently.", &per_node(&|n| Some(flag(n.functioning))));
    metric("peer_rtt_seconds", "gauge", "The smoothed round trip to each other node.", &per_node(&|n| n.rtt_us.map(|us| us as f64 / 1e6)));
    metric("peer_last_heard_seconds", "gauge", "How long since this node heard from each other node.", &per_node(&|n| (n.id != status.id).then_some(n.last_heard_ms).flatten().map(|ms| ms as f64 / 1e3)));
    metric("leader", "gauge", "The leader, as this node sees it.", &one(status.leader as f64));
    metric("applied_slots", "gauge", "The changes this node has applied.", &one(health.next_slot as f64));
    metric("known_decided_slots", "gauge", "The changes this node knows the cluster has decided.", &one(health.known_decided as f64));
    metric("log_base_slot", "gauge", "The first change the log still holds.", &one(status.log_base as f64));
    metric("log_bytes", "gauge", "The log's size on disk.", &one(status.log_bytes as f64));
    metric("log_compactions_total", "counter", "Compactions of the log since this node started.", &one(status.compactions as f64));
    metric("snapshots_served_total", "counter", "Snapshots of the database sent to other nodes since this node started.", &one(status.snapshots_served as f64));
    metric("snapshots_installed_total", "counter", "Snapshots of another node's database installed since this node started.", &one(status.snapshots_installed as f64));
    metric("frames_dropped_total", "counter", "Large frames dropped because a node's queue was full.", &one(status.dropped_large as f64));
    if let Some(ms) = status.clock_offset_ms {
        metric("clock_offset_seconds", "gauge", "How far this node's clock is behind the cluster's (negative: ahead of it).", &one(ms as f64 / 1e3));
    }
    metric("clock_in_step", "gauge", "1 if this node's clock is within a minute of the cluster's.", &one(flag(status.clock_in_step)));
    metric("digests_agree", "gauge", "1 if this node's database agrees with every other node's it has heard.", &one(flag(status.digests == Verdict::Agree)));
    metric("blobs", "gauge", "Blobs (files) kept beside the log.", &one(status.blobs.blobs as f64));
    metric("blob_bytes", "gauge", "The size of the blobs kept beside the log.", &one(status.blobs.blob_bytes as f64));
    if let Some(bytes) = db_bytes {
        metric("db_bytes", "gauge", "The database file's size.", &one(bytes as f64));
    }
    metric("uptime_seconds", "gauge", "How long this node has run.", &one(status.uptime_ms as f64 / 1e3));
    metric("incarnation", "gauge", "How many times this node has started.", &one(status.incarnation as f64));
    let classes: Vec<(String, f64)> = responses.iter().enumerate().map(|(i, n)| (format!("{{class=\"{}xx\"}}", i + 1), *n as f64)).collect();
    metric("http_responses_total", "counter", "HTTP responses since this node started, by class.", &classes);
    if let Some((open, figures)) = pages {
        live_pages(&mut out, open, figures);
    }
    out
}

fn live_pages(out: &mut String, open: usize, f: &Snapshot) {
    let help = |out: &mut String, name: &str, kind: &str, help: &str| {
        let _ = writeln!(out, "# HELP haplak_{name} {help}\n# TYPE haplak_{name} {kind}");
    };
    help(out, "live_pages", "gauge", "Live pages (WebSockets) open on this node.");
    let _ = writeln!(out, "haplak_live_pages {open}");
    help(out, "live_page_rtt_seconds", "histogram", "Round trips to visitors' browsers, timed by this node's WebSocket pings (one per page every 30 s).");
    for (le, n) in &f.rtt_buckets {
        let le = if le.is_infinite() { "+Inf".to_string() } else { le.to_string() };
        let _ = writeln!(out, "haplak_live_page_rtt_seconds_bucket{{le=\"{le}\"}} {n}");
    }
    let _ = writeln!(out, "haplak_live_page_rtt_seconds_sum {}\nhaplak_live_page_rtt_seconds_count {}", f.rtt_sum_seconds, f.rtt_count);
    help(out, "live_pages_moved_total", "counter", "Live pages whose socket came back here after they lost one, by why (lost, stopping, cannot-serve) and by the name it came back at (own, node, fresh, host, name). Only pages that may move say.");
    for m in &f.moves {
        let _ = writeln!(out, "haplak_live_pages_moved_total{{why=\"{}\",by=\"{}\"}} {}", m.why.as_str(), m.by.as_str(), m.sockets);
    }
    help(out, "live_page_move_tries_total", "counter", "The attempts those pages made, all told, by why and by the name: divided by the pages, how many each took.");
    for m in &f.moves {
        let _ = writeln!(out, "haplak_live_page_move_tries_total{{why=\"{}\",by=\"{}\"}} {}", m.why.as_str(), m.by.as_str(), m.tries);
    }
}

/// The index into [`Responses`] for an HTTP status code.
pub fn class(code: u16) -> Option<usize> {
    (100..600).contains(&code).then(|| (code / 100 - 1) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_pages_are_a_histogram_and_counters() {
        use haplak_view::pure::figures::{By, Figures, Why};
        let mut f = Figures::default();
        f.round_trip(std::time::Duration::from_millis(30));
        f.came_back(Why::Stopping, By::Node, 2);
        let mut out = String::new();
        live_pages(&mut out, 3, &f.snapshot());
        assert!(out.contains("# TYPE haplak_live_page_rtt_seconds histogram\n"), "{out}");
        assert!(out.contains("haplak_live_pages 3\n"));
        assert!(out.contains("haplak_live_page_rtt_seconds_bucket{le=\"0.025\"} 0\n"));
        assert!(out.contains("haplak_live_page_rtt_seconds_bucket{le=\"0.05\"} 1\n"));
        assert!(out.contains("haplak_live_page_rtt_seconds_bucket{le=\"+Inf\"} 1\n"));
        assert!(out.contains("haplak_live_page_rtt_seconds_sum 0.03\nhaplak_live_page_rtt_seconds_count 1\n"));
        assert!(out.contains("haplak_live_pages_moved_total{why=\"stopping\",by=\"node\"} 1\n"));
        assert!(out.contains("haplak_live_pages_moved_total{why=\"lost\",by=\"fresh\"} 0\n"));
        assert!(out.contains("haplak_live_page_move_tries_total{why=\"stopping\",by=\"node\"} 2\n"));
    }

    #[test]
    fn classes() {
        assert_eq!(class(200), Some(1));
        assert_eq!(class(503), Some(4));
        assert_eq!(class(99), None);
        assert_eq!(class(600), None);
    }
}
