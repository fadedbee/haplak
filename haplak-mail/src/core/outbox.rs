//! The outbox: every email is a row ([`Email`]), and where it stands.
//!
//! An email is **due** (a node may claim it) when it is queued, when its claim has expired
//! ([`CLAIM`] after it was made, so a node that died holding it doesn't stop it), or when
//! a failed attempt's retry time has come. Claiming is a transaction that reads the row, so
//! of two nodes claiming at once one commits, and the other's conflicts and finds it taken.
//! Each email has an **owner** among the nodes (from its id); others claim it only once it
//! has waited [`STEAL_AFTER`], as when its owner is down, so nodes seldom race.
//!
//! After [`MAX_ATTEMPTS`] failures, or one permanent failure, it is **dead**. When it is next due
//! is by the cluster's clock (`db.now()`), and what has happened to it has the time the cluster
//! agreed that.
//!
//! The content (address, subject, text) is cleared once the email is sent or dead, or when
//! the person it is about is forgotten, so the row keeps only ids, nodes, times and outcomes,
//! never an error text (a server may quote the address). Its old values leave the log as it
//! is compacted.

use haplak_db::{AgreedTime, ClusterTime};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How long a claim stops other nodes taking an email: long enough to send it, short enough
/// that one held by a node that died goes soon.
pub const CLAIM: Duration = Duration::from_secs(300);
/// How long an email waits for its owner before another node takes it.
pub const STEAL_AFTER: Duration = Duration::from_secs(30);
/// Attempts before an email is given up on.
pub const MAX_ATTEMPTS: u32 = 8;

/// The wait after failed attempt `n` (1, 2, ...): a minute, doubling, up to a day.
pub fn backoff(attempt: u32) -> Duration {
    Duration::from_secs((60u64 << attempt.saturating_sub(1).min(20)).min(86_400))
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
    /// Node `node` is sending it, until `until`.
    Claimed { node: u16, until: ClusterTime },
    /// Due again at `retry_at`.
    Failed { retry_at: ClusterTime },
    /// It went: the mail server's id for it, if it gave one.
    Sent { at: AgreedTime, node: u16, provider_id: Option<String> },
    Dead { at: AgreedTime, why: Dead },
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
    pub due_at: Option<ClusterTime>,
    pub queued_at: AgreedTime,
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
    /// A new email, due at once.
    pub fn queued(id: String, content: Content, about: Option<String>, now: ClusterTime) -> Email {
        Email { id, content: Some(content), about, due_at: Some(now), queued_at: AgreedTime::on_commit(), state: State::Queued, attempts: 0 }
    }

    fn set(&mut self, state: State) {
        self.due_at = match &state {
            State::Queued => self.due_at,
            State::Claimed { until, .. } => Some(*until),
            State::Failed { retry_at } => Some(*retry_at),
            State::Sent { .. } | State::Dead { .. } => None,
        };
        self.state = state;
    }

    /// Whether any node may claim it at `now`.
    pub fn due(&self, now: ClusterTime) -> bool {
        self.due_at.is_some_and(|d| d <= now)
    }

    /// Whether node `me`, of `nodes`, should claim it at `now`: its owner once it is due,
    /// another once it has waited [`STEAL_AFTER`] more.
    pub fn may_claim(&self, me: u16, nodes: usize, now: ClusterTime) -> bool {
        let Some(due) = self.due_at else { return false };
        due <= now && (owner(&self.id, nodes) == me || due + STEAL_AFTER <= now)
    }

    pub fn claim(&mut self, node: u16, now: ClusterTime) {
        self.attempts += 1;
        self.set(State::Claimed { node, until: now + CLAIM });
    }

    /// Whether node `node` holds the claim (so it may record the outcome).
    pub fn claimed_by(&self, node: u16) -> bool {
        matches!(self.state, State::Claimed { node: n, .. } if n == node)
    }

    pub fn sent(&mut self, node: u16, provider_id: Option<String>) {
        self.set(State::Sent { at: AgreedTime::on_commit(), node, provider_id });
    }

    /// A failed attempt: tried again after a backoff, or given up on.
    pub fn failed(&mut self, now: ClusterTime, permanent: bool) {
        let at = AgreedTime::on_commit();
        if permanent {
            self.set(State::Dead { at, why: Dead::Permanent });
        } else if self.attempts >= MAX_ATTEMPTS {
            self.set(State::Dead { at, why: Dead::Failures });
        } else {
            self.set(State::Failed { retry_at: now + backoff(self.attempts) });
        }
    }

    /// The person it is about is forgotten: its content is cleared, and if it hasn't gone,
    /// it never will.
    pub fn forgotten(&mut self) {
        self.content = None;
        if self.due_at.is_some() {
            self.set(State::Dead { at: AgreedTime::on_commit(), why: Dead::Forgotten });
        }
    }

    /// Sent or dead.
    pub fn done(&self) -> bool {
        self.due_at.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> ClusterTime {
        ClusterTime::from_unix_ms(ms)
    }

    fn dead(e: &Email, reason: Dead) -> bool {
        matches!(e.state, State::Dead { why, .. } if why == reason)
    }

    fn email(id: &str) -> Email {
        let content = Content { to: "ann@example.com".into(), subject: "s".into(), text: "t".into(), html: None };
        Email::queued(id.into(), content, None, at(1_000))
    }

    #[test]
    fn the_owner_claims_first_and_others_after_a_wait() {
        let e = email("abc");
        let own = owner("abc", 3);
        let other = (own + 1) % 3;
        assert!(!e.may_claim(own, 3, at(999)), "not due yet");
        assert!(e.may_claim(own, 3, at(1_000)));
        assert!(!e.may_claim(other, 3, at(1_000)));
        assert!(e.may_claim(other, 3, at(1_000) + STEAL_AFTER));
    }

    #[test]
    fn a_claim_expires_failures_back_off_and_give_up() {
        let mut e = email("abc");
        e.claim(0, at(2_000));
        assert!(e.claimed_by(0) && !e.claimed_by(1));
        assert!(!e.due(at(1_999) + CLAIM));
        assert!(e.due(at(2_000) + CLAIM), "a dead node's claim expires");
        e.failed(at(3_000), false);
        assert_eq!(e.state, State::Failed { retry_at: at(63_000) });
        for _ in 1..MAX_ATTEMPTS {
            e.claim(0, at(10_000));
            e.failed(at(10_000), false);
        }
        assert!(dead(&e, Dead::Failures));
        assert!(e.done() && !e.due(at(u64::MAX)));
        assert_eq!(backoff(2), Duration::from_secs(120));
        assert_eq!(backoff(30), Duration::from_secs(86_400));
    }

    #[test]
    fn sent_and_permanent_failures_are_done_and_forgetting_kills_only_pending_ones() {
        let mut e = email("abc");
        e.claim(0, at(2_000));
        e.sent(0, Some("250 ok".into()));
        assert!(e.done());
        e.forgotten();
        assert!(matches!(e.state, State::Sent { .. }), "a sent email stays sent");
        assert_eq!(e.content, None);
        let mut f = email("def");
        f.forgotten();
        assert!(dead(&f, Dead::Forgotten));
        let mut g = email("ghi");
        g.claim(1, at(1_000));
        g.failed(at(1_500), true);
        assert!(dead(&g, Dead::Permanent));
    }
}
