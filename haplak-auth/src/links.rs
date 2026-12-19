//! One-time links an admin makes, through which a user chooses their own password, for an app
//! with `AuthConfig::password_links`: for a new user, or for one who lost theirs.
//!
//! - **A link** works once, for a week, until any change of the user's password, and only the
//!   latest made for a user works. It opens the same page as a reset link.
//! - **The admin could follow it themselves.** That can't be prevented, but it can't go
//!   unnoticed: the old password stops working, each link is recorded ([`PasswordLink`], who
//!   made it and when), the account page shows them, an app can show the ones its user hasn't
//!   seen ([`Auth::links_unseen`]), and the recovery address, if there is one, is told at
//!   once.

use crate::auth::{Auth, Refused, Registration, insert_user};
use crate::core::models::{PasswordLink, PasswordLinkIndex, User};
use crate::core::paths;
use crate::core::tokens::{hash_tag, password_link_token};
use haplak_db::{AgreedTime, ClusterTime, Committed, Error, Freshness, Ref, Tx};
use haplak_view::{Lang, msg};

/// What a password hash is until the user chooses one: no password matches it. (Random, so a
/// link's tag of it is this user's own.)
fn no_password() -> String {
    format!("none:{}", crate::admin::random_hex())
}

/// Whether a user has never chosen a password.
fn never_chose(user: &User) -> bool {
    user.password_hash.starts_with("none:")
}

/// The user and the row of a link, given what its token says, if it may still be used.
pub(crate) fn usable(tx: &mut Tx, (link, user, tag): &(u64, u64, String)) -> Result<Option<(User, PasswordLink)>, Error> {
    let Some(user) = tx.get::<User, _>(user)?.filter(|u| !u.disabled && hash_tag(&u.password_hash) == *tag) else { return Ok(None) };
    let latest = tx.all_by(PasswordLinkIndex::account, &Ref::of(&user))?.into_iter().max_by_key(|l| l.id);
    Ok(latest.filter(|l| l.id == *link && l.used_at.is_none()).map(|l| (user, l)))
}

/// Records a link made by `by`, for `user`.
fn insert_link(tx: &mut Tx, user: &User, by: &User) -> Result<PasswordLink, Error> {
    let first = never_chose(user);
    tx.insert_serial(|id| PasswordLink { id, account: Ref::of(user), by: Some(Ref::of(by)), made_at: AgreedTime::on_commit(), used_at: None, first, seen: first })
}

/// A link an admin made, as its user is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkMade {
    /// Who made it, by name: none if their account has gone.
    pub by: Option<String>,
    pub made_at: Option<ClusterTime>,
    pub used: bool,
    /// They had not chosen a password before.
    pub first: bool,
    pub seen: bool,
}

impl Auth {
    /// `by` adds a user, who chooses their own password through the link returned (on
    /// `base`), to be passed on to them. Only what names them is read from `r`.
    pub async fn add_user(&self, by: &User, r: &Registration, base: &str) -> Result<Committed<(User, String)>, Refused> {
        if !self.config.password_links || !self.may_register_others(by) {
            return Err(Refused::NotAllowed);
        }
        let mut user = self.named_user(r)?;
        user.password_hash = no_password();
        user.registered_by = Some(Ref::of(by));
        let (by, config) = (by.id, self.config.clone());
        let written = self
            .db
            .write_async(move |tx| {
                let by = acting(tx, by, |u| u.admin || config.users_register)?;
                let user = insert_user(tx, &config, &user)?;
                let link = insert_link(tx, &user, &by)?;
                Ok((user, link.id))
            })
            .await
            .map_err(Refused::from_write)?;
        Ok(written.map(|(user, link)| {
            let url = self.link_url(&user, link, base);
            (user, url)
        }))
    }

    /// An admin makes a link for user `id` to choose a new password through: for a lost
    /// password, or a first link that went astray. Their password and sessions go on until
    /// it is used. Their recovery address, if any, is told (in `lang`).
    pub async fn password_link(&self, by: &User, id: u64, base: &str, lang: Option<&Lang>) -> Result<Committed<(User, String)>, Refused> {
        if !self.config.password_links || !by.admin {
            return Err(Refused::NotAllowed);
        }
        if by.id == id {
            return Err(Refused::Invalid(msg!("auth-not-yourself")));
        }
        let notice = lang.and_then(|l| self.notice_parts(l, "link"));
        let by = by.id;
        let written = self
            .db
            .write_async(move |tx| {
                let by = acting(tx, by, |u| u.admin)?;
                let user = tx.get::<User, _>(&id)?.ok_or_else(|| haplak_db::refused("auth-no-such-user"))?;
                let link = insert_link(tx, &user, &by)?;
                if let Some(n) = &notice {
                    n.queue(tx, &user)?;
                }
                Ok((user, link.id))
            })
            .await
            .map_err(Refused::from_write)?;
        Ok(written.map(|(user, link)| {
            let url = self.link_url(&user, link, base);
            (user, url)
        }))
    }

    fn link_url(&self, user: &User, link: u64, base: &str) -> String {
        let token = password_link_token(&self.signer, link, user.id, &user.password_hash, self.db.now().unix_secs() as i64);
        format!("{base}{}?token={}", paths::reset(), haplak_view::encode(&token))
    }

    /// The links made for user `id`, newest first, as this node knows them.
    pub async fn links_made(&self, id: u64) -> Result<Vec<LinkMade>, Error> {
        self.db
            .read_async(Freshness::Local, move |tx| {
                let Some(user) = tx.get::<User, _>(&id)? else { return Ok(Vec::new()) };
                let mut links = tx.all_by(PasswordLinkIndex::account, &Ref::of(&user))?;
                links.sort_by_key(|l| std::cmp::Reverse(l.id));
                let mut made = Vec::new();
                for l in links {
                    let by = match &l.by {
                        Some(r) => tx.get::<User, _>(r.key())?.map(|u| u.name().to_string()),
                        None => None,
                    };
                    made.push(LinkMade { by, made_at: l.made_at.time(), used: l.used_at.is_some(), first: l.first, seen: l.seen });
                }
                Ok(made)
            })
            .await
    }

    /// The links made for user `id` that they haven't been told about (a new user's first
    /// isn't news to them): for an app to show once they log in, until
    /// [`Auth::saw_links`].
    pub async fn links_unseen(&self, id: u64) -> Result<Vec<LinkMade>, Error> {
        Ok(self.links_made(id).await?.into_iter().filter(|l| !l.seen).collect())
    }

    /// User `id` has seen the links made for them.
    pub async fn saw_links(&self, id: u64) -> Result<Committed<()>, Error> {
        self.db
            .write_async(move |tx| {
                let Some(user) = tx.get::<User, _>(&id)? else { return Ok(()) };
                for l in tx.all_by(PasswordLinkIndex::account, &Ref::of(&user))?.into_iter().filter(|l| !l.seen) {
                    tx.update(PasswordLink { seen: true, ..l })?;
                }
                Ok(())
            })
            .await
    }
}

/// The acting user, as the log has them now, if they still `may`.
fn acting(tx: &mut Tx, id: u64, may: impl Fn(&User) -> bool) -> Result<User, Error> {
    tx.get::<User, _>(&id)?.filter(|u| !u.disabled && may(u)).ok_or_else(|| haplak_db::refused("auth-not-allowed"))
}
