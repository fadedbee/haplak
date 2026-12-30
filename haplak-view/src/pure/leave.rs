//! Telling a node's live pages to leave it ("abandon ship"): the message each socket sends,
//! and when, so that the nodes taking the pages aren't sent them all at once. A page whose node
//! can't serve keeps its socket until it finds another, as there may be none: it's told at once,
//! so that it can say so, and how long to wait before it asks the others.

use crate::pure::protocol::ChanMsg;
use serde_json::json;
use std::time::Duration;

/// The topic the message is sent on: no channel's, so the client hands it only to the
/// script's own listener.
pub const TOPIC: &str = "haplak";
/// Its event.
pub const EVENT: &str = "leave";
/// The event telling a page that was sent [`EVENT`], and is still here, that it may stay.
pub const STAY_EVENT: &str = "stay";
/// The reason sent to a page whose session has ended ([`EVENT`], just before its socket closes).
/// It connects again as itself, and isn't counted as having lost its node (`pure::figures`).
pub const ENDED: &str = "ended";
/// How long the pages' leaving is spread over (or, if the node can't serve, their asking others).
pub const SPREAD: Duration = Duration::from_secs(2);

/// Why a node tells its pages to leave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    /// It's stopping (a deploy, `systemctl stop`, Ctrl-C).
    Stopping,
    /// It can't serve: no majority, far behind, or its database stopped. Its pages stay, saying
    /// that changes can't be saved, until another node can take them.
    CannotServe,
}

impl Leave {
    /// As the message says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Leave::Stopping => "stopping",
            Leave::CannotServe => "cannot-serve",
        }
    }
}

/// The message, in Phoenix's form: `[null, null, "haplak", "leave", {"reason": ..}]`.
pub fn message(why: Leave) -> String {
    message_with(why, &[], None)
}

/// As [`message`], with `"go"`: the nodes' names to try first, nearest first, when the node
/// can tell (it's stopping, and the others' DNS may name it for a few seconds more), and `"wait"`:
/// how many ms to wait before asking the other nodes, for a page that stays meanwhile.
pub fn message_with(why: Leave, go: &[String], wait: Option<Duration>) -> String {
    let mut payload = json!({"reason": why.as_str()});
    if !go.is_empty() {
        payload["go"] = json!(go);
    }
    if let Some(wait) = wait {
        payload["wait"] = json!(wait.as_millis() as u64);
    }
    ChanMsg { join_ref: None, msg_ref: None, topic: TOPIC.into(), event: EVENT.into(), payload }.encode()
}

/// The message to a page whose session has ended: `[null, null, "haplak", "leave", {"reason": "ended"}]`.
pub fn ended_message() -> String {
    ChanMsg { join_ref: None, msg_ref: None, topic: TOPIC.into(), event: EVENT.into(), payload: json!({"reason": ENDED}) }.encode()
}

/// The message that the node serves again: `[null, null, "haplak", "stay", {}]`.
pub fn stay_message() -> String {
    ChanMsg { join_ref: None, msg_ref: None, topic: TOPIC.into(), event: STAY_EVENT.into(), payload: json!({}) }.encode()
}

/// How long after being told the socket opened `n`th on the node sends the message (or, if the
/// node can't serve, has its page wait before asking the others): a fraction of `over`, from the
/// golden ratio's sequence, so that any run of sockets (all of
/// them, or the few opened lately) is spread across it, not bunched.
pub fn delay(n: u64, over: Duration) -> Duration {
    const PHI: f64 = 0.618_033_988_749_894_9;
    over.mul_f64((n as f64 * PHI).fract())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_is_a_channel_message_on_no_channel_s_topic() {
        assert_eq!(message(Leave::Stopping), r#"[null,null,"haplak","leave",{"reason":"stopping"}]"#);
        assert_eq!(message_with(Leave::Stopping, &["node2.c.example".into()], None), r#"[null,null,"haplak","leave",{"go":["node2.c.example"],"reason":"stopping"}]"#);
        assert_eq!(
            message_with(Leave::CannotServe, &[], Some(Duration::from_millis(1236))),
            r#"[null,null,"haplak","leave",{"reason":"cannot-serve","wait":1236}]"#
        );
        assert_eq!(stay_message(), r#"[null,null,"haplak","stay",{}]"#);
        assert_eq!(ended_message(), r#"[null,null,"haplak","leave",{"reason":"ended"}]"#);
        let m = ChanMsg::parse(&message(Leave::CannotServe)).unwrap();
        assert_eq!((m.topic.as_str(), m.event.as_str(), m.payload["reason"].as_str()), (TOPIC, EVENT, Some("cannot-serve")));
    }

    #[test]
    fn sockets_send_it_spread_over_the_time_given() {
        let over = Duration::from_secs(2);
        let delays: Vec<Duration> = (0..1000).map(|n| delay(n, over)).collect();
        assert!(delays.iter().all(|d| *d < over));
        // Every tenth of the time gets about a tenth of the sockets, and so does any run of
        // ten sockets opened one after another (one in each tenth, give or take).
        for tenth in 0..10 {
            let (from, to) = (over / 10 * tenth, over / 10 * (tenth + 1));
            let here = delays.iter().filter(|d| **d >= from && **d < to).count();
            assert!((90..=110).contains(&here), "tenth {tenth}: {here}");
        }
        let mut run: Vec<Duration> = (500..510).map(|n| delay(n, over)).collect();
        run.sort();
        assert!(run.windows(2).all(|w| w[1] - w[0] < over / 4), "{run:?}");
    }
}
