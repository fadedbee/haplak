//! Emails telling a user about a change to how they log in: their two-factor login turned
//! on or off, removed by an admin, or a recovery code used; a link made to their account by an
//! admin; their address, or their recovery address, changed. Sent only to a confirmed address (the recovery
//! address, in an app with them), with email on; queued in the transaction that makes the
//! change.

use crate::auth::Auth;
use crate::pure::models::{Recovery, User};
use haplak_db::{Error, Id, Tx};
use haplak_mail::Mail;
use haplak_view::{Lang, TextTemplate, msg};

#[derive(TextTemplate)]
#[text_template("mail/notice.txt")]
struct NoticeMail<'a> {
    name: &'a str,
    body: String,
}

/// A notice, decided before its transaction but for the user, as the transaction reads
/// them (their address may have changed meanwhile).
pub(crate) struct Notice {
    lang: Lang,
    subject: String,
    body: String,
    /// To the recovery address, not the login address.
    recovery: bool,
}

impl Notice {
    /// Queues it for `user`, in `tx`, if they have a confirmed address.
    pub(crate) fn queue(&self, tx: &mut Tx, user: &User) -> Result<(), Error> {
        let address = if self.recovery {
            tx.get::<Recovery, _>(&Id::of(user))?.filter(|r| r.confirmed).map(|r| r.address)
        } else {
            user.email.clone().filter(|_| user.email_confirmed)
        };
        let Some(address) = address else { return Ok(()) };
        let text = NoticeMail { name: user.name(), body: self.body.clone() }.render_text(&self.lang);
        Mail::new(&address, &self.subject, &text)?.about(&user.mail_tag()).queue(tx)
    }
}

impl Auth {
    /// The notice of `kind` (`on`, `off`, `removed`, `recovery`, `link`, `email` or `address`), in
    /// `lang`, if email is on.
    pub(crate) fn notice_parts(&self, lang: &Lang, kind: &str) -> Option<Notice> {
        self.mail.as_ref()?;
        let app = self.config.app_name.as_str();
        let body = match kind {
            "on" => msg!("auth-mail-2fa-on", app = app),
            "off" => msg!("auth-mail-2fa-off", app = app),
            "removed" => msg!("auth-mail-2fa-removed", app = app),
            "link" => msg!("auth-mail-link-made", app = app),
            "email" => msg!("auth-mail-email-changed", app = app),
            "address" => msg!("auth-mail-recovery-changed", app = app),
            _ => msg!("auth-mail-2fa-recovery", app = app),
        };
        Some(Notice { lang: lang.clone(), subject: lang.t(&msg!("auth-mail-2fa-subject", app = app)), body: lang.t(&body), recovery: self.config.recovery_addresses })
    }
}
