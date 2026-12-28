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

use crate::pure::outbox::{Email, EmailContent, EmailIndex};
use haplak_db::{Error, Id, Ref, Tx};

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
    to: String,
    subject: String,
    text: String,
    html: Option<String>,
    about: Option<String>,
}

impl Mail {
    /// A text email.
    pub fn new(to: &str, subject: &str, text: &str) -> Result<Mail, Error> {
        Ok(Mail { id: random_id()?, to: to.into(), subject: subject.into(), text: text.into(), html: None, about: None })
    }

    /// An email with text and HTML parts (the HTML is shown where it can be).
    pub fn with_html(to: &str, subject: &str, text: &str, html: &str) -> Result<Mail, Error> {
        Ok(Mail { html: Some(html.into()), ..Mail::new(to, subject, text)? })
    }

    /// The same email (its id, recipient and subject), with this text: for words known
    /// only inside the transaction that queues it. Pure.
    pub fn text(&self, text: &str) -> Mail {
        Mail { text: text.to_string(), ..self.clone() }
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
        let email = Email::queued(self.id.clone(), self.about.clone(), tx.began());
        let content = EmailContent { email: Ref::of(&email), to: self.to.clone(), subject: self.subject.clone(), text: self.text.clone(), html: self.html.clone() };
        tx.put(email)?;
        tx.put(content)
    }
}

/// Deletes what email `id` says, in `tx`, if it is still there.
pub(crate) fn clear(tx: &mut Tx, id: &str) -> Result<(), Error> {
    let email = Id::<Email>::new(id.to_string());
    if tx.get::<EmailContent, _>(&email)?.is_some() {
        tx.delete::<EmailContent, _>(&email)?;
    }
    Ok(())
}

/// Forgets every email about `who`, in `tx`: their content is deleted, and those not yet
/// sent never will be. It finds the emails the transaction's snapshot holds, and a
/// write that finds none writes nothing (so nothing checks that none were missed): for a
/// request to be forgotten, bring the node up to date first
/// (`db.catch_up(Freshness::Latest)`).
pub fn forget(tx: &mut Tx, who: &str) -> Result<usize, Error> {
    let emails = tx.all_by(EmailIndex::about, who)?;
    for mut e in emails.iter().cloned() {
        clear(tx, &e.id)?;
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
        assert_eq!((filled.to.as_str(), filled.subject.as_str(), filled.text.as_str()), ("ann@example.com", "Your order", "Order #42"));
        assert_eq!(filled.about.as_deref(), Some("ann"));
        assert_eq!(mail.text("Order #42").text, filled.text, "pure");
    }
}
