//! Email addresses and password resets, once [`Auth::with_mail`] turns email on.
//!
//! - **An address** is a field of the user's row, in lower case, unique, and finds the user.
//!   Setting it (or registering with it) queues a confirmation email, in the same
//!   transaction. Changing or removing it asks for the password again, since a reset goes there,
//!   and tells the address it was, if that was confirmed.
//! - **Confirming** follows the link sent to it: a token for that user and a hash of that
//!   address, so it confirms only the address it was sent to.
//! - **A reset** is asked for by username or address; the page says the same whether or not
//!   there is such an account. Only a confirmed address gets one, but in an app that logs in
//!   by email ([`crate::LoginWith::Email`]), where the login address gets one confirmed or
//!   not, and following the link confirms it: receiving it proves the address is theirs. The
//!   link carries a tag of the current password hash, so it works once (any new password
//!   spends it), for an hour; choosing a new password ends every session, and logs in (or
//!   waits for a code, for a user with one: a reset never removes a second factor).
//!   With `AuthConfig::recovery_addresses`, it goes to the user's recovery address, and
//!   nowhere else (see [`crate::recovery`]).
//!
//! The emails go through haplak-mail's outbox, tagged with the user (`user:42`, so
//! forgetting them clears the emails too), in the language of the page that asked.

use crate::auth::{Auth, LoginWith, Refused};
use crate::pure::checks::{check_password, parse_email};
use crate::pure::models::User;
use crate::pure::paths;
use crate::pure::tokens::{address_tag, confirm_token, hash_tag, read_confirm, read_password_link, read_recovery, read_reset, reset_token};
use haplak_db::{AgreedTime, Committed, Error, Freshness, Tx};
use haplak_mail::Mail;
use haplak_view::pure::token::Signer;
use haplak_view::{Lang, Message, TextTemplate, msg};
use std::net::IpAddr;

#[derive(TextTemplate)]
#[text_template("mail/confirm.txt")]
pub(crate) struct ConfirmMail<'a> {
    pub name: &'a str,
    pub app: &'a str,
    pub link: &'a str,
}

#[derive(TextTemplate)]
#[text_template("mail/reset.txt")]
struct ResetMail<'a> {
    name: &'a str,
    app: &'a str,
    link: &'a str,
}

/// A confirmation email, decided before a transaction but for the user's id, which its link
/// names (a new user's is known only in the registering transaction). Rendering it there is
/// pure, so a retry queues the same email.
pub(crate) struct Confirmation {
    signer: Signer,
    address: String,
    base: String,
    app: String,
    lang: Lang,
    now: i64,
    mail: Mail,
}

impl Confirmation {
    /// Queues it, for `user` (who has the address), in `tx`.
    pub(crate) fn queue(&self, tx: &mut Tx, user: &User) -> Result<(), Error> {
        let token = confirm_token(&self.signer, user.id, &self.address, self.now);
        let link = format!("{}{}?token={}", self.base, paths::confirm_email(), haplak_view::encode(&token));
        let text = ConfirmMail { name: user.name(), app: &self.app, link: &link }.render_text(&self.lang);
        self.mail.clone().about(&user.mail_tag()).text(&text).queue(tx)
    }
}

impl Auth {
    /// The confirmation email for `user`'s address, if they have one and email is on.
    pub(crate) fn confirmation_parts(&self, user: &User, mail: Option<(&Lang, &str)>) -> Option<Confirmation> {
        let (lang, base) = mail?;
        self.mail.as_ref()?;
        let address = user.email.clone()?;
        let app = self.config.app_name.clone();
        let subject = lang.t(&msg!("auth-mail-confirm-subject", app = app.as_str()));
        let mail = Mail::new(&address, &subject, "").ok()?;
        Some(Confirmation { signer: Signer::new(&self.secret), address, base: base.to_string(), app, lang: lang.clone(), now: self.db.now().unix_secs() as i64, mail })
    }

    /// `me` sets their address, giving their password (`current`) again: unconfirmed until they
    /// follow the link it is sent, in `lang`, on `base` (see [`Auth::base_url`]). It replaces the
    /// address they had, which is told, if it was confirmed.
    pub async fn set_email(&self, client: Option<IpAddr>, me: &User, current: &str, typed: &str, lang: &Lang, base: &str) -> Result<Committed<User>, Refused> {
        // With recovery addresses, the login address is the app's to give.
        if self.mail.is_none() || self.config.recovery_addresses {
            return Err(Refused::NotAllowed);
        }
        let address = parse_email(typed).map_err(Refused::Invalid)?;
        let with = User { email: Some(address.clone()), ..me.clone() };
        let confirmation = self.confirmation_parts(&with, Some((lang, base))).ok_or(Refused::NotAllowed)?;
        self.check_password(client, me.id, current).await?;
        let changed = self.notice_parts(lang, "email");
        let id = me.id;
        let written = self
            .db
            .write_async(move |tx| {
                let mut u: User = tx.get::<User, _>(&id)?.filter(|u| !u.disabled).ok_or_else(|| haplak_db::refused("auth-not-allowed"))?;
                if let Some(n) = changed.as_ref().filter(|_| u.email.as_ref() != Some(&address)) {
                    n.queue(tx, &u)?; // to the one being replaced
                }
                u.email = Some(address.clone());
                u.email_confirmed = false;
                tx.update(u.clone())?;
                confirmation.queue(tx, &u)?;
                Ok(u)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// `me` removes their address, giving their password (`current`) again, and the emails about
    /// them not yet sent: not in an app that logs in by email, nor if it is how they log in (they
    /// have no username). The address is told (in `lang`), if it was confirmed.
    pub async fn remove_email(&self, client: Option<IpAddr>, me: &User, current: &str, lang: Option<&Lang>) -> Result<Committed<User>, Refused> {
        // With recovery addresses, the login address is the app's to give, and to take.
        if self.config.login_with == LoginWith::Email || self.config.recovery_addresses {
            return Err(Refused::NotAllowed);
        }
        self.check_password(client, me.id, current).await?;
        let changed = lang.and_then(|l| self.notice_parts(l, "email"));
        let id = me.id;
        let written = self
            .db
            .write_async(move |tx| {
                let mut u: User = tx.get(&id)?.ok_or_else(|| haplak_db::refused("auth-not-allowed"))?;
                if u.username.is_none() {
                    return Err(haplak_db::refused("auth-identifier-needed"));
                }
                haplak_mail::forget(tx, &u.mail_tag())?;
                if let Some(n) = &changed {
                    n.queue(tx, &u)?;
                }
                u.email = None;
                u.email_confirmed = false;
                tx.update(u.clone())?;
                Ok(u)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// Confirms the address a confirmation link was sent to, if it is still the user's: the
    /// login address, or a recovery address.
    pub async fn confirm_email(&self, token: &str) -> Result<Committed<User>, Refused> {
        if let Ok(recovery) = read_recovery(&self.signer, token, self.db.now().unix_secs() as i64) {
            return self.confirm_recovery(recovery).await;
        }
        let (id, c) = read_confirm(&self.signer, token, self.db.now().unix_secs() as i64).map_err(Refused::Link)?;
        let written = self
            .db
            .write_async(move |tx| {
                let mut u: User = tx.get(&id)?.ok_or_else(|| haplak_db::refused("auth-link-invalid"))?;
                if u.email.as_deref().map(address_tag) != Some(c.clone()) {
                    return Err(haplak_db::refused("auth-email-changed"));
                }
                u.email_confirmed = true;
                tx.update(u.clone())?;
                Ok(u)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// Someone asks for a reset link, by username or address: sent, in `lang`, if there is
    /// such a user, who may log in and has an address a reset may go to (see the module's
    /// docs). `Ok` either way, so the page says the same whether or not the account exists.
    pub async fn forgot(&self, who: &str, lang: &Lang, base: &str) -> Result<(), Refused> {
        if self.mail.is_none() {
            return Err(Refused::NotAllowed);
        }
        let Some(u) = self.named(who, Freshness::Latest).await.map_err(Refused::Unavailable)? else { return Ok(()) };
        if u.disabled {
            return Ok(());
        }
        let address = if self.config.recovery_addresses {
            self.recovery(u.id).await.map_err(Refused::Unavailable)?.filter(|r| r.confirmed).map(|r| r.address)
        } else {
            u.email.clone().filter(|_| u.email_confirmed || self.config.login_with == LoginWith::Email)
        };
        let Some(address) = address else { return Ok(()) };
        let token = reset_token(&self.signer, u.id, &u.password_hash, self.db.now().unix_secs() as i64);
        let link = format!("{base}{}?token={}", paths::reset(), haplak_view::encode(&token));
        let app = &self.config.app_name;
        let text = ResetMail { name: u.name(), app, link: &link }.render_text(lang);
        let subject = lang.t(&msg!("auth-mail-reset-subject", app = app.as_str()));
        let mail = Mail::new(&address, &subject, &text).map_err(Refused::Unavailable)?.about(&u.mail_tag());
        self.db.write_async(move |tx| mail.queue(tx)).await.map(|_| ()).map_err(Refused::Unavailable)
    }

    /// The user a reset link (or an admin's link) is for, if it may still be used (as this
    /// node knows: resetting checks again).
    pub async fn check_reset(&self, token: &str) -> Result<User, Message> {
        if let Ok(link) = read_password_link(&self.signer, token, self.db.now().unix_secs() as i64) {
            let checked = self.db.read_async(Freshness::Local, move |tx| crate::links::usable(tx, &link)).await;
            return checked.ok().flatten().map(|(u, _)| u).ok_or_else(|| msg!("auth-link-invalid"));
        }
        let (id, tag) = read_reset(&self.signer, token, self.db.now().unix_secs() as i64)?;
        match self.find(id, Freshness::Local).await.ok().flatten() {
            Some(u) if !u.disabled && hash_tag(&u.password_hash) == tag => Ok(u),
            _ => Err(msg!("auth-link-invalid")),
        }
    }

    /// Chooses a new password through a reset link: once, for the password the link was
    /// made for. Every session ends; the caller logs this one in (or, for a user with a
    /// second factor, has it wait for a code), for the returned row. In an app that logs in
    /// by email, following the link also confirms the address it was sent to. An admin's
    /// link ([`Auth::password_link`]) works the same way, and confirms nothing.
    pub async fn reset_password(&self, token: &str, password: &str, confirm: &str) -> Result<Committed<User>, Refused> {
        let now = self.db.now().unix_secs() as i64;
        let link = read_password_link(&self.signer, token, now).ok();
        let (id, tag) = match &link {
            Some((_, user, tag)) => (*user, tag.clone()),
            None => read_reset(&self.signer, token, now).map_err(Refused::Link)?,
        };
        check_password(password).map_err(Refused::Invalid)?;
        if password != confirm {
            return Err(Refused::Invalid(msg!("auth-passwords-differ")));
        }
        let new_hash = self.hash(password).await?;
        let confirms = self.config.login_with == LoginWith::Email && !self.config.recovery_addresses && link.is_none();
        let written = self
            .db
            .write_async(move |tx| {
                let mut u: User = tx.get(&id)?.ok_or_else(|| haplak_db::refused("auth-link-invalid"))?;
                if u.disabled || hash_tag(&u.password_hash) != tag {
                    return Err(haplak_db::refused("auth-link-invalid")); // used, or the password changed
                }
                if let Some(l) = &link {
                    let (_, mut row) = crate::links::usable(tx, l)?.ok_or_else(|| haplak_db::refused("auth-link-invalid"))?;
                    row.used_at = Some(AgreedTime::on_commit());
                    tx.update(row)?;
                }
                u.password_hash = new_hash.clone();
                u.session_generation += 1;
                if confirms && u.email.is_some() {
                    u.email_confirmed = true;
                }
                tx.update(u.clone())?;
                Ok(u)
            })
            .await;
        written.map_err(Refused::from_write)
    }
}
