//! The outbox: every email is a row ([`Email`]), and where it stands.
//!
//! An email is **due** (a node may claim it) when it is queued, when its claim has expired
//! ([`CLAIM_MS`] after it was made, so a node that died holding it doesn't stop it), or when
//! a failed attempt's retry time has come. Claiming is a transaction that reads the row, so
//! of two nodes claiming at once one commits, and the other's conflicts and finds it taken.
//! Each email has an **owner** among the nodes (from its id); others claim it only once it
//! has waited [`STEAL_AFTER_MS`], as when its owner is down, so nodes seldom race.
//!
//! After [`MAX_ATTEMPTS`] failures, or one permanent failure, it is **dead**. Times are the
//! claiming node's clock, recorded in the row as data.
//!
//! The content (address, subject, text) is cleared once the email is sent or dead, or when
//! the person it is about is forgotten, so the row keeps only ids, nodes, times and outcomes,
//! never an error text (a server may quote the address). Its old values leave the log as it
//! is compacted.

use serde::{Deserialize, Serialize};

/// How long a claim stops other nodes taking an email: long enough to send it, short enough
/// that one held by a node that died goes soon.
pub const CLAIM_MS: u64 = 300_000;
/// How long an email waits for its owner before another node takes it.
pub const STEAL_AFTER_MS: u64 = 30_000;
/// Attempts before an email is given up on.
pub const MAX_ATTEMPTS: u32 = 8;

/// The wait after failed attempt `n` (1, 2, ...): a minute, doubling, up to a day.
pub fn backoff_ms(attempt: u32) -> u64 {
    (60_000u64 << attempt.saturating_sub(1).min(20)).min(86_400_000)
}

/// What an email says, until it is sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    pub to: String,
    pub subject: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
}

/// Why an email was given up on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dead {
    /// [`MAX_ATTEMPTS`] failures.
    Failures,
    /// A failure that trying again won't mend (an address the server refuses for good).
    Permanent,
    /// The person it was about was forgotten before it went.
    Forgotten,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    Queued,
    /// Node `node` is sending it, until `until_ms`.
    Claimed { node: u16, until_ms: u64 },
    /// Due again at `retry_at_ms`.
    Failed { retry_at_ms: u64 },
    /// It went: the mail server's id for it, if it gave one.
    Sent { at_ms: u64, node: u16, provider_id: Option<String> },
    Dead { at_ms: u64, why: Dead },
}

/// An email in the outbox.
#[haplak_db::model(table_id = 65_100, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Email {
    /// 32 hex digits, random.
    #[primary_key]
    pub id: String,
    /// The address, subject and text, until it is sent, dead or forgotten. Personal data:
    /// left out of exports but backups.
    #[export(skip)]
    pub content: Option<Content>,
    /// Whom it is about (a username, say), so that forgetting them clears it.
    #[index(optional)]
    pub about: Option<String>,
    /// When it is next due, while it is not done: how the workers find it.
    #[index(optional)]
    pub due_ms: Option<u64>,
    pub queued_at_ms: u64,
    pub state: State,
    /// Claims made so far.
    pub attempts: u32,
}

/// The node that owns email `id`, of `nodes`.
pub fn owner(id: &str, nodes: usize) -> u16 {
    let h = id.bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
    (h % nodes.max(1) as u64) as u16
}

impl Email {
    /// A new email, queued at `now_ms`.
    pub fn queued(id: String, content: Content, about: Option<String>, now_ms: u64) -> Email {
        Email { id, content: Some(content), about, due_ms: Some(now_ms), queued_at_ms: now_ms, state: State::Queued, attempts: 0 }
    }

    fn set(&mut self, state: State) {
        self.due_ms = match &state {
            State::Queued => Some(self.queued_at_ms),
            State::Claimed { until_ms, .. } => Some(*until_ms),
            State::Failed { retry_at_ms } => Some(*retry_at_ms),
            State::Sent { .. } | State::Dead { .. } => None,
        };
        self.state = state;
    }

    /// Whether any node may claim it at `now_ms`.
    pub fn due(&self, now_ms: u64) -> bool {
        self.due_ms.is_some_and(|d| d <= now_ms)
    }

    /// Whether node `me`, of `nodes`, should claim it at `now_ms`: its owner once it is due,
    /// another once it has waited [`STEAL_AFTER_MS`] more.
    pub fn may_claim(&self, me: u16, nodes: usize, now_ms: u64) -> bool {
        let Some(due) = self.due_ms else { return false };
        due <= now_ms && (owner(&self.id, nodes) == me || due + STEAL_AFTER_MS <= now_ms)
    }

    pub fn claim(&mut self, node: u16, now_ms: u64) {
        self.attempts += 1;
        self.set(State::Claimed { node, until_ms: now_ms + CLAIM_MS });
    }

    /// Whether node `node` holds the claim (so it may record the outcome).
    pub fn claimed_by(&self, node: u16) -> bool {
        matches!(self.state, State::Claimed { node: n, .. } if n == node)
    }

    pub fn sent(&mut self, node: u16, now_ms: u64, provider_id: Option<String>) {
        self.set(State::Sent { at_ms: now_ms, node, provider_id });
    }

    /// A failed attempt: tried again after a backoff, or given up on.
    pub fn failed(&mut self, now_ms: u64, permanent: bool) {
        if permanent {
            self.set(State::Dead { at_ms: now_ms, why: Dead::Permanent });
        } else if self.attempts >= MAX_ATTEMPTS {
            self.set(State::Dead { at_ms: now_ms, why: Dead::Failures });
        } else {
            self.set(State::Failed { retry_at_ms: now_ms + backoff_ms(self.attempts) });
        }
    }

    /// The person it is about is forgotten: its content is cleared, and if it hasn't gone,
    /// it never will.
    pub fn forgotten(&mut self, now_ms: u64) {
        self.content = None;
        if self.due_ms.is_some() {
            self.set(State::Dead { at_ms: now_ms, why: Dead::Forgotten });
        }
    }

    /// Sent or dead.
    pub fn done(&self) -> bool {
        self.due_ms.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(id: &str) -> Email {
        let content = Content { to: "ann@example.com".into(), subject: "s".into(), text: "t".into(), html: None };
        Email::queued(id.into(), content, None, 1_000)
    }

    #[test]
    fn the_owner_claims_first_and_others_after_a_wait() {
        let e = email("abc");
        let own = owner("abc", 3);
        let other = (own + 1) % 3;
        assert!(!e.may_claim(own, 3, 999), "not due yet");
        assert!(e.may_claim(own, 3, 1_000));
        assert!(!e.may_claim(other, 3, 1_000));
        assert!(e.may_claim(other, 3, 1_000 + STEAL_AFTER_MS));
    }

    #[test]
    fn a_claim_expires_failures_back_off_and_give_up() {
        let mut e = email("abc");
        e.claim(0, 2_000);
        assert!(e.claimed_by(0) && !e.claimed_by(1));
        assert!(!e.due(2_000 + CLAIM_MS - 1));
        assert!(e.due(2_000 + CLAIM_MS), "a dead node's claim expires");
        e.failed(3_000, false);
        assert_eq!(e.state, State::Failed { retry_at_ms: 3_000 + 60_000 });
        for _ in 1..MAX_ATTEMPTS {
            e.claim(0, 10_000);
            e.failed(10_000, false);
        }
        assert_eq!(e.state, State::Dead { at_ms: 10_000, why: Dead::Failures });
        assert!(e.done() && !e.due(u64::MAX));
        assert_eq!(backoff_ms(2), 120_000);
        assert_eq!(backoff_ms(30), 86_400_000);
    }

    #[test]
    fn sent_and_permanent_failures_are_done_and_forgetting_kills_only_pending_ones() {
        let mut e = email("abc");
        e.claim(0, 2_000);
        e.sent(0, 2_500, Some("250 ok".into()));
        assert!(e.done());
        e.forgotten(3_000);
        assert!(matches!(e.state, State::Sent { .. }), "a sent email stays sent");
        assert_eq!(e.content, None);
        let mut f = email("def");
        f.forgotten(3_000);
        assert_eq!(f.state, State::Dead { at_ms: 3_000, why: Dead::Forgotten });
        let mut g = email("ghi");
        g.claim(1, 1_000);
        g.failed(1_500, true);
        assert_eq!(g.state, State::Dead { at_ms: 1_500, why: Dead::Permanent });
    }
}
