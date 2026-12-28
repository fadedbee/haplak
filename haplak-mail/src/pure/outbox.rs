//! The outbox: every email is a row ([`Email`]), which says where it stands, and what it says
//! is another ([`EmailContent`]).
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
//! The content (address, subject, text) is deleted once the email is sent or dead, or when
//! the person it is about is forgotten, so what stays is only ids, nodes, times and outcomes,
//! never an error text (a server may quote the address). It leaves the log as that is
//! compacted.

use haplak_db::{AgreedTime, ClusterTime, Describe, Ref, Shape};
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

/// Where an email stands. What goes with each (which node, until when) is in the row's other
/// fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    /// `node` is sending it. Another may claim it at `due_at`, if it hasn't said how it went.
    Claimed,
    /// An attempt failed: due again at `due_at`.
    Failed,
    /// `node` sent it, at `done_at`.
    Sent,
    /// Given up on at `done_at`, for `why`.
    Dead,
}

/// Text to tools and exports: `queued`.
impl Describe for State {
    fn shape() -> Shape {
        Shape::String
    }
}

/// Text to tools and exports: `failures`.
impl Describe for Dead {
    fn shape() -> Shape {
        Shape::String
    }
}

/// An email in the outbox: what has happened to it. What it says is an [`EmailContent`], until
/// it is sent, dead or forgotten.
#[haplak_db::model(table_id = 65_100, version = 2)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Email {
    /// 32 hex digits, random.
    #[primary_key]
    pub id: String,
    /// Whom it is about (a username, say), so that forgetting them clears it.
    #[index(optional)]
    pub about: Option<String>,
    pub queued_at: AgreedTime,
    pub state: State,
    /// Claims made so far.
    pub attempts: u32,
    /// When it is next due (a claim's end, or a failure's retry), while it is not done: how
    /// the workers find it.
    #[index(optional)]
    pub due_at: Option<ClusterTime>,
    /// The node sending it, or that sent it.
    pub node: Option<u16>,
    /// When it was sent, or given up on.
    pub done_at: Option<AgreedTime>,
    /// Why it was given up on, if it was.
    pub why: Option<Dead>,
    /// The mail server's id for it, once sent, if it gave one.
    pub provider_id: Option<String>,
}

/// What an email says: a row while the email waits, deleted once it is sent, dead or
/// forgotten. Personal data: left out of exports but backups.
#[haplak_db::model(table_id = 65_101, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct EmailContent {
    #[primary_key]
    #[reference(on_delete = "cascade")]
    pub email: Ref<Email>,
    #[export(skip)]
    pub to: String,
    #[export(skip)]
    pub subject: String,
    #[export(skip)]
    pub text: String,
    /// Shown where it can be.
    #[export(skip)]
    pub html: Option<String>,
}

/// The node that owns email `id`, of `nodes`.
pub fn owner(id: &str, nodes: usize) -> u16 {
    let h = id.bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
    (h % nodes.max(1) as u64) as u16
}

impl Email {
    /// A new email, due at once.
    pub fn queued(id: String, about: Option<String>, now: ClusterTime) -> Email {
        Email { id, about, queued_at: AgreedTime::on_commit(), state: State::Queued, attempts: 0, due_at: Some(now), node: None, done_at: None, why: None, provider_id: None }
    }

    /// Given up on.
    fn give_up(&mut self, why: Dead) {
        self.state = State::Dead;
        self.due_at = None;
        self.node = None;
        self.done_at = Some(AgreedTime::on_commit());
        self.why = Some(why);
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
        self.state = State::Claimed;
        self.attempts += 1;
        self.due_at = Some(now + CLAIM);
        self.node = Some(node);
    }

    /// Whether node `node` holds the claim (so it may record the outcome).
    pub fn claimed_by(&self, node: u16) -> bool {
        self.state == State::Claimed && self.node == Some(node)
    }

    pub fn sent(&mut self, node: u16, provider_id: Option<String>) {
        self.state = State::Sent;
        self.due_at = None;
        self.node = Some(node);
        self.done_at = Some(AgreedTime::on_commit());
        self.provider_id = provider_id;
    }

    /// A failed attempt: tried again after a backoff, or given up on.
    pub fn failed(&mut self, now: ClusterTime, permanent: bool) {
        if permanent {
            self.give_up(Dead::Permanent);
        } else if self.attempts >= MAX_ATTEMPTS {
            self.give_up(Dead::Failures);
        } else {
            self.state = State::Failed;
            self.due_at = Some(now + backoff(self.attempts));
            self.node = None;
        }
    }

    /// The person it is about is forgotten: if it hasn't gone, it never will. (Its content is
    /// a row of its own, which goes too.)
    pub fn forgotten(&mut self) {
        if !self.done() {
            self.give_up(Dead::Forgotten);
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
        e.state == State::Dead && e.why == Some(reason)
    }

    fn email(id: &str) -> Email {
        Email::queued(id.into(), None, at(1_000))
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
        assert_eq!((e.state, e.due_at, e.node), (State::Failed, Some(at(63_000)), None));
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
        assert_eq!((e.state, e.node, e.why), (State::Sent, Some(0), None), "a sent email stays sent");
        let mut f = email("def");
        f.forgotten();
        assert!(dead(&f, Dead::Forgotten));
        let mut g = email("ghi");
        g.claim(1, at(1_000));
        g.failed(at(1_500), true);
        assert!(dead(&g, Dead::Permanent));
    }
}
