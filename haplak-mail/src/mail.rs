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

/// 128 random bits, as 32 hex digits.
fn random_id() -> Result<String, Error> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| Error::Encode(format!("randomness: {e}")))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// An email, ready to queue.
#[derive(Clone, Debug)]
pub struct Mail {
    id: String,
    content: Content,
    about: Option<String>,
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
        Ok(Mail { id: random_id()?, content, about: None })
    }

    /// The same email (its id, recipient and subject), with this text: for words known
    /// only inside the transaction that queues it. Pure.
    pub fn text(&self, text: &str) -> Mail {
        let mut mail = self.clone();
        mail.content.text = text.to_string();
        mail
    }

    /// Whom it is about, so [`forget`] clears it: a tag naming no one (haplak-auth's is the
    /// user's id, `user:42`, from `User::mail_tag`).
    pub fn about(mut self, who: &str) -> Mail {
        self.about = Some(who.to_string());
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Adds it to the outbox, in `tx`, to go once that commits.
    pub fn queue(&self, tx: &mut Tx) -> Result<(), Error> {
        tx.put(Email::queued(self.id.clone(), self.content.clone(), self.about.clone(), tx.began()))
    }
}

/// Forgets every email about `who`, in `tx`: their content is cleared, and those not yet
/// sent never will be. It finds the emails the transaction's snapshot holds, and a
/// write that finds none writes nothing (so nothing checks that none were missed): for a
/// request to be forgotten, bring the node up to date first
/// (`db.catch_up(Freshness::Latest)`).
pub fn forget(tx: &mut Tx, who: &str) -> Result<usize, Error> {
    let emails = tx.all_by(EmailIndex::about, who)?;
    for mut e in emails.iter().cloned() {
        e.forgotten();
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
        let content = &filled.content;
        assert_eq!((content.to.as_str(), content.subject.as_str(), content.text.as_str()), ("ann@example.com", "Your order", "Order #42"));
        assert_eq!(filled.about.as_deref(), Some("ann"));
        assert_eq!(mail.text("Order #42").content, filled.content, "pure");
    }
}
