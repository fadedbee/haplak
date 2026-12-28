//! haplak-mail: email for apps built on haplak-db. Sending is a side effect, so no
//! transaction may do it: if every node sent it, it would go once per node; if only the node
//! that took the request sent it, and crashed first, it would never go. So an email is a row,
//! queued in the transaction that causes it, and each node's worker takes turns sending what
//! is due.
//!
//! ```ignore
//! // The models: the outbox beside the app's (haplak-auth's `models` adds it already).
//! let models = haplak_mail::models(Models::new())?.define::<Order>()?;
//!
//! // Queued with the change that causes it: both commit, or neither.
//! let mail = Mail::new(&address, "Your order", &text)?.about(&user.mail_tag()); // "user:42"
//! db.write(|tx| { tx.insert(order.clone())?; mail.queue(tx) })?;
//!
//! // On each node: send what is due, through the configured transport.
//! let deliverer = haplak_mail::deliver(db.clone(), cfg.mail.transport("n0")?, cfg.mail.from_address("Shop"));
//! ```
//!
//! See [`pure::outbox`] for how nodes share the work, [`transport`] for where emails go,
//! and [`config`] for the `"mail"` config object.

pub mod config;
pub mod pure;
mod mail;
pub mod transport;
mod worker;

pub use crate::config::{MailConfig, Security};
pub use crate::pure::message::Outgoing;
pub use crate::pure::outbox::{Dead, Email, EmailContent, EmailIndex, State};
pub use crate::mail::{Mail, forget};
pub use crate::transport::{Journal, Memory, SendError, Smtp, Transport};
pub use crate::worker::{Deliverer, deliver};

/// haplak-mail's models (the outbox: each email, and what it says), added to the app's.
pub fn models(models: haplak_db::Models) -> Result<haplak_db::Models, haplak_db::Error> {
    models.define::<Email>()?.define::<EmailContent>()
}
