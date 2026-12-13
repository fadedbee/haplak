//! Queueing an email, in the transaction that causes it: both commit, or neither.
//!
//! ```ignore
//! let mail = Mail::new("ann@example.com", "Your order", &text)?.about("ann");
//! db.write(|tx| {
//!     tx.insert(order.clone())?;
//!     mail.queue(tx)                   // the same email, however often the closure runs
//! })?;
//! ```
//!
//! Make the `Mail` before `write`: its id is chosen once, and a retried closure queues the
//! same email. Words known only inside the transaction (a new order's number, from
//! `insert_serial`) go in there, with [`Mail::text`], which is pure: a retry makes the same
//! email again.
//!
//! ```ignore
//! let mail = Mail::new("ann@example.com", "Your order", "")?.about("ann");
//! db.write(|tx| {
//!     let order = tx.insert_serial(|id| Order { id, .. })?;
//!     mail.text(&confirmation(&order)).queue(tx)
//! })?;
//! ```

use crate::core::outbox::{Content, Email, EmailIndex};
use haplak_db::{Error, Tx};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// 128 random bits, as 32 hex digits.
fn random_id() -> Result<String, Error> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| Error::Encode(format!("randomness: {e}")))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// An email, ready to queue.
#[derive(Clone, Debug)]
pub struct Mail {
    email: Email,
}

impl Mail {
    /// A text email.
    pub fn new(to: &str, subject: &str, text: &str) -> Result<Mail, Error> {
        Mail::with(Content { to: to.into(), subject: subject.into(), text: text.into(), html: None })
    }

    /// An email with text and HTML parts (the HTML is shown where it can be).
    pub fn with_html(to: &str, subject: &str, text: &str, html: &str) -> Result<Mail, Error> {
        Mail::with(Content { to: to.into(), subject: subject.into(), text: text.into(), html: Some(html.into()) })
    }

    fn with(content: Content) -> Result<Mail, Error> {
        Ok(Mail { email: Email::queued(random_id()?, content, None, now_ms()) })
    }

    /// The same email (its id, time, recipient and subject), with this text: for words known
    /// only inside the transaction that queues it. Pure.
    pub fn text(&self, text: &str) -> Mail {
        let mut email = self.email.clone();
        if let Some(content) = &mut email.content {
            content.text = text.to_string();
        }
        Mail { email }
    }

    /// Whom it is about, so [`forget`] clears it: a tag naming no one (haplak-auth's is the
    /// user's id, `user:42`, from `User::mail_tag`).
    pub fn about(mut self, who: &str) -> Mail {
        self.email.about = Some(who.to_string());
        self
    }

    pub fn id(&self) -> &str {
        &self.email.id
    }

    /// Adds it to the outbox, in `tx`.
    pub fn queue(&self, tx: &mut Tx) -> Result<(), Error> {
        tx.put(self.email.clone())
    }
}

/// Forgets every email about `who`, in `tx`: their content is cleared, and those not yet
/// sent never will be. It finds the emails the transaction's snapshot holds, and a
/// write that finds none writes nothing (so nothing checks that none were missed): for a
/// request to be forgotten, bring the node up to date first
/// (`db.catch_up(Freshness::Latest)`).
pub fn forget(tx: &mut Tx, who: &str) -> Result<usize, Error> {
    let emails = tx.all_by(EmailIndex::about, who)?;
    let now = now_ms();
    for mut e in emails.iter().cloned() {
        e.forgotten(now);
        tx.put(e)?;
    }
    Ok(emails.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_keeps_the_email_and_changes_its_words() {
        let mail = Mail::new("ann@example.com", "Your order", "").unwrap().about("ann");
        let filled = mail.text("Order #42");
        assert_eq!(filled.id(), mail.id(), "the same email, so a retry queues it once");
        assert_eq!(filled.email.queued_at_ms, mail.email.queued_at_ms);
        let content = filled.email.content.as_ref().unwrap();
        assert_eq!((content.to.as_str(), content.subject.as_str(), content.text.as_str()), ("ann@example.com", "Your order", "Order #42"));
        assert_eq!(filled.email.about.as_deref(), Some("ann"));
        assert_eq!(mail.text("Order #42").email, filled.email, "pure");
    }
}
