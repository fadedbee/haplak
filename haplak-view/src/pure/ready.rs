//! Whether a node would take a page's socket now: asked by a page over plain HTTP before it opens
//! a socket, and decided the same way when the socket arrives.
//!
//! A page whose sockets fail can't tell why (browsers don't say), and Firefox makes each new one
//! to that address wait, for up to a minute, so trying sockets until one opens is slow, or
//! never works. An HTTP answer can be read, and isn't held back. So after a loss the page tries
//! one socket, and then asks ([`PATH`]) until a node says to come.

use crate::pure::leave::Leave;
use serde::{Deserialize, Serialize};

/// Where a page asks, by `POST`, with a [`Question`] as JSON, sent as `text/plain`: a browser
/// sends that to another of the app's names without asking permission first.
pub const PATH: &str = "/live/ready";
/// The longest question read, in bytes: a token, and a ticket holding a session.
pub const MAX_QUESTION: usize = 8 * 1024;

/// What a page asks with. They're in the body, not the address, so they aren't logged.
#[derive(Debug, Default, Deserialize)]
pub struct Question {
    /// The page's CSRF token, which its socket would bring.
    #[serde(default)]
    pub csrf: String,
    /// Its ticket, when asking at a name other than its own ([`crate::pure::rehome`]).
    #[serde(default)]
    pub ticket: Option<String>,
}

/// The answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Ready {
    /// The node would take the socket.
    Come,
    /// The page's token, or its ticket, isn't accepted: the app's secret has changed, or the page
    /// is too old. At its own address, it must be loaded again.
    Old,
    /// The node would take the socket, but can't save changes just now (it has no majority, say):
    /// somewhere to go only if no other node says to come.
    Limited,
    /// The node is stopping: ask again later, or elsewhere.
    Away,
}

/// Decides, from why the node is telling pages to leave (if it is), whether the page's token is
/// accepted, and whether its ticket is (`None` at the page's own name, which needs none).
pub fn judge(leaving: Option<Leave>, token: bool, ticket: Option<bool>) -> Ready {
    match (leaving, token && ticket.unwrap_or(true)) {
        (None, true) => Ready::Come,
        (None, false) => Ready::Old,
        (Some(Leave::CannotServe), true) => Ready::Limited,
        // A page isn't told to reload from a node that can't serve it.
        (Some(Leave::CannotServe), false) | (Some(Leave::Stopping), _) => Ready::Away,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_may_come_with_a_good_token_and_elsewhere_a_good_ticket() {
        assert_eq!(judge(None, true, None), Ready::Come);
        assert_eq!(judge(None, true, Some(true)), Ready::Come);
        assert_eq!(judge(None, true, Some(false)), Ready::Old);
        assert_eq!(judge(None, false, None), Ready::Old);
        assert_eq!(judge(None, false, Some(true)), Ready::Old);
        // A stopping node takes none, whatever they bring.
        assert_eq!(judge(Some(Leave::Stopping), true, None), Ready::Away);
        assert_eq!(judge(Some(Leave::Stopping), false, None), Ready::Away);
        // One that can't serve takes them if there's nowhere better, but has none reload.
        assert_eq!(judge(Some(Leave::CannotServe), true, None), Ready::Limited);
        assert_eq!(judge(Some(Leave::CannotServe), true, Some(true)), Ready::Limited);
        assert_eq!(judge(Some(Leave::CannotServe), true, Some(false)), Ready::Away);
        assert_eq!(judge(Some(Leave::CannotServe), false, None), Ready::Away);
    }

    #[test]
    fn questions_and_answers_are_json() {
        let q: Question = serde_json::from_str(r#"{"csrf": "a.b", "ticket": "c.d"}"#).unwrap();
        assert_eq!((q.csrf.as_str(), q.ticket.as_deref()), ("a.b", Some("c.d")));
        let q: Question = serde_json::from_str("{}").unwrap();
        assert_eq!((q.csrf.as_str(), q.ticket), ("", None));
        assert_eq!(serde_json::json!({"ready": Ready::Come}).to_string(), r#"{"ready":"come"}"#);
    }
}
