//! Recovery addresses, for an app whose users can't read what is sent to the address they log
//! in with until they have logged in (`AuthConfig::recovery_addresses`).
//!
//! - **The address** is one elsewhere, kept beside the user ([`Recovery`]), not unique, and
//!   finding no one. Setting it asks for the password again, since a reset then goes there,
//!   and sends it a confirmation; the address it replaces, if confirmed, is told.
//! - **A reset** goes to it once it is confirmed, and never to the login address.

use crate::auth::{Auth, Refused};
use crate::pure::checks::parse_email;
use crate::pure::models::{Recovery, User};
use crate::pure::paths;
use crate::pure::tokens::{address_tag, recovery_token};
use crate::email::ConfirmMail;
use haplak_db::{Committed, Error, Freshness, Id, Ref};
use haplak_mail::Mail;
use haplak_view::{Lang, TextTemplate, msg};
use std::net::IpAddr;

impl Auth {
    /// User `id`'s recovery address, confirmed or not, as the cluster has it now.
    pub async fn recovery(&self, id: u64) -> Result<Option<Recovery>, Error> {
        self.db.read_async(Freshness::Latest, move |tx| tx.get::<Recovery, _>(&Id::<User>::new(id))).await
    }

    /// `me` sets their recovery address, giving their password (`current`) again:
    /// unconfirmed until they follow the link it is sent, in `lang`. It replaces the one
    /// they had.
    pub async fn set_recovery(&self, client: Option<IpAddr>, me: &User, current: &str, typed: &str, lang: &Lang, base: &str) -> Result<Committed<()>, Refused> {
        if self.mail.is_none() || !self.config.recovery_addresses {
            return Err(Refused::NotAllowed);
        }
        let address = parse_email(typed).map_err(Refused::Invalid)?;
        if me.email.as_deref() == Some(address.as_str()) {
            return Err(Refused::Invalid(msg!("auth-recovery-elsewhere")));
        }
        self.check_password(client, me.id, current).await?;
        let app = self.config.app_name.as_str();
        let token = recovery_token(&self.signer, me.id, &address, self.db.now().unix_secs() as i64);
        let link = format!("{base}{}?token={}", paths::confirm_email(), haplak_view::encode(&token));
        let text = ConfirmMail { name: me.name(), app, link: &link }.render_text(lang);
        let subject = lang.t(&msg!("auth-mail-confirm-subject", app = app));
        let mail = Mail::new(&address, &subject, &text).map_err(Refused::Unavailable)?.about(&me.mail_tag());
        let changed = self.notice_parts(lang, "address");
        let (id, refuses) = (me.id, self.config.refuses_recovery);
        let written = self
            .db
            .write_async(move |tx| {
                let user = tx.get::<User, _>(&id)?.filter(|u| !u.disabled).ok_or_else(|| haplak_db::refused("auth-not-allowed"))?;
                if let Some(refuses) = refuses
                    && refuses(tx, &address)?
                {
                    return Err(haplak_db::refused("auth-recovery-elsewhere"));
                }
                let before = tx.get::<Recovery, _>(&Id::<User>::new(id))?;
                if let (Some(n), Some(_)) = (&changed, before.filter(|r| r.address != address)) {
                    n.queue(tx, &user)?; // to the one being replaced
                }
                tx.put(Recovery { account: Ref::of(&user), address: address.clone(), confirmed: false })?;
                mail.clone().queue(tx)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// `me` removes their recovery address, giving their password again. The address is told.
    pub async fn remove_recovery(&self, client: Option<IpAddr>, me: &User, current: &str, lang: Option<&Lang>) -> Result<Committed<()>, Refused> {
        self.check_password(client, me.id, current).await?;
        let changed = lang.and_then(|l| self.notice_parts(l, "address"));
        let id = me.id;
        let written = self
            .db
            .write_async(move |tx| {
                let user = tx.get::<User, _>(&id)?.ok_or_else(|| haplak_db::refused("auth-not-allowed"))?;
                if tx.get::<Recovery, _>(&Id::<User>::new(id))?.is_some() {
                    if let Some(n) = &changed {
                        n.queue(tx, &user)?;
                    }
                    tx.delete::<Recovery, _>(&Id::<User>::new(id))?;
                }
                Ok(())
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// Confirms a recovery address, given what its link says: whose it is, and which address.
    pub(crate) async fn confirm_recovery(&self, (id, tag): (u64, String)) -> Result<Committed<User>, Refused> {
        let written = self
            .db
            .write_async(move |tx| {
                let user = tx.get::<User, _>(&id)?.ok_or_else(|| haplak_db::refused("auth-link-invalid"))?;
                let Some(mut r) = tx.get::<Recovery, _>(&Id::<User>::new(id))?.filter(|r| address_tag(&r.address) == tag) else {
                    return Err(haplak_db::refused("auth-email-changed"));
                };
                r.confirmed = true;
                tx.update(r)?;
                Ok(user)
            })
            .await;
        written.map_err(Refused::from_write)
    }
}
