//! Who may join, and managing users (phase 3): opening and closing sign-ups for the whole
//! cluster, users registering others, invitation links, disabling users, admins, and the
//! first user.
//!
//! An **admin** may do all of it. Other users may register others, or make invitation links,
//! only if `AuthConfig::users_register` or `AuthConfig::invitations` says so. An admin can't
//! disable themselves, or stop being an admin, so a cluster always keeps the admin who acts.

use crate::auth::{Auth, LoginWith, Refused, Registration, charge_signup, insert_user, settings_in};
use crate::journal::Event;
use crate::pure::checks::generated_password;
use crate::pure::models::{AuthSettings, InviteUsed, TwoFactor, User, UserIndex};
use crate::pure::{paths, site};
use crate::pure::tokens::{invite_token, read_invite};
use haplak_db::{ClusterTime, Committed, Error, Freshness, Id, Ref};
use haplak_view::{Lang, Message, msg};

/// What an admin does to another user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserAction {
    /// Can't log in, and every session ends.
    Disable,
    Enable,
    MakeAdmin,
    RemoveAdmin,
    /// A new, generated password, shown once to the admin, and every session ends: the
    /// reset for a user with no email address. (Refused with `AuthConfig::password_links`:
    /// see `Auth::password_link`.)
    NewPassword,
    /// Removes their two-factor login (a lost phone, and lost recovery codes), ends every
    /// session, and emails them.
    RemoveTwoFactor,
}

impl UserAction {
    /// As a form sends it: `disable`, `enable`, `make-admin`, `remove-admin`,
    /// `new-password` or `remove-2fa`.
    pub fn parse(s: &str) -> Option<UserAction> {
        Some(match s {
            "disable" => UserAction::Disable,
            "enable" => UserAction::Enable,
            "make-admin" => UserAction::MakeAdmin,
            "remove-admin" => UserAction::RemoveAdmin,
            "new-password" => UserAction::NewPassword,
            "remove-2fa" => UserAction::RemoveTwoFactor,
            _ => return None,
        })
    }
}

/// What an admin's action left: the user, and a new password to show them once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Updated {
    pub user: User,
    pub password: Option<String>,
}

/// 128 random bits, as 32 hex digits.
pub(crate) fn random_hex() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the operating system's randomness");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A new random password, easy to copy: see [`generated_password`].
pub(crate) fn random_password() -> String {
    let mut bytes = [0u8; 64];
    let mut used = bytes.len();
    generated_password(|| {
        if used == bytes.len() {
            getrandom::fill(&mut bytes).expect("the operating system's randomness");
            used = 0;
        }
        used += 1;
        bytes[used - 1]
    })
}

impl Auth {
    /// The settings, on this node's copy.
    pub fn settings(&self) -> AuthSettings {
        let open = self.config.open_signup;
        self.db.read(Freshness::Local, move |tx| settings_in(tx, open)).unwrap_or(AuthSettings { id: 0, open_signup: open, signups_until: ClusterTime::from_unix_ms(0) })
    }

    /// Whether anyone may register themselves, as this node knows.
    pub fn signups_open(&self) -> bool {
        self.settings().open_signup
    }

    /// An admin opens or closes sign-ups, for every node.
    pub async fn set_signups(&self, by: &User, open: bool) -> Result<Committed<()>, Refused> {
        if !by.admin {
            return Err(Refused::NotAllowed);
        }
        let config_open = self.config.open_signup;
        let written = self
            .db
            .write_async(move |tx| {
                let mut s = settings_in(tx, config_open)?;
                s.open_signup = open;
                tx.put(s)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// Whether `user` may register others.
    pub fn may_register_others(&self, user: &User) -> bool {
        user.admin || self.config.users_register
    }

    /// Whether `user` may make invitation links (nobody, with `AuthConfig::password_links`).
    pub fn may_invite(&self, user: &User) -> bool {
        (user.admin || self.config.invitations) && !self.config.password_links
    }

    /// `by` registers someone else (who is not charged to the sign-up budget, and may
    /// register while sign-ups are closed).
    pub async fn register_by(&self, by: &User, r: &Registration, mail: Option<(&Lang, &str)>) -> Result<Committed<User>, Refused> {
        if !self.may_register_others(by) {
            return Err(Refused::NotAllowed);
        }
        if self.config.password_links {
            return Err(Refused::NotAllowed); // see `Auth::add_user`
        }
        let mut user = self.new_user(r).await?;
        user.registered_by = Some(Ref::of(by));
        let confirmation = self.confirmation_parts(&user, mail);
        let config = self.config.clone();
        let written = self
            .db
            .write_async(move |tx| {
                let user = insert_user(tx, &config, &user)?;
                if let Some(c) = &confirmation {
                    c.queue(tx, &user)?;
                }
                Ok(user)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// The site's address, for links: [`AuthConfig::base_url`], else `http://` and the `host` a
    /// request names, if that's this machine (`localhost:8080`). `None`: nobody has said what it
    /// is, so no link can be made, and the journal says what to set. (Any other `host` is only
    /// what somebody claims: a link made from it, in someone else's email, could lead anywhere.)
    pub fn base_url(&self, host: Option<&str>) -> Option<String> {
        let url = site::base_url(self.config.base_url.as_deref(), host);
        if url.is_none() {
            self.tell(Event::NoBaseUrl);
        }
        url
    }

    /// An invitation link made by `by`, which registers one person, for a week, even while
    /// sign-ups are closed. Nothing is written until it is used.
    pub fn invite_link(&self, by: &User, base: &str) -> Result<String, Refused> {
        if !self.may_invite(by) {
            return Err(Refused::NotAllowed);
        }
        let token = invite_token(&self.signer, by.id, &random_hex(), self.db.now().unix_secs() as i64);
        Ok(format!("{base}{}?token={}", paths::join(), haplak_view::encode(&token)))
    }

    /// Who made an invitation, and its nonce, if it may still be used (as this node knows:
    /// joining checks again).
    pub async fn check_invite(&self, token: &str) -> Result<(User, String), Message> {
        let (by, nonce) = read_invite(&self.signer, token, self.db.now().unix_secs() as i64)?;
        let inviter = self.find(by, Freshness::Local).await.ok().flatten();
        let Some(inviter) = inviter.filter(|u| !u.disabled && self.may_invite(u)) else { return Err(msg!("auth-link-invalid")) };
        let n = nonce.clone();
        if self.db.read_async(Freshness::Local, move |tx| tx.get::<InviteUsed, str>(&n)).await.ok().flatten().is_some() {
            return Err(msg!("auth-invite-used"));
        }
        Ok((inviter, nonce))
    }

    /// Someone registers through an invitation: once per link, charged to the sign-up
    /// budget, whether or not sign-ups are open.
    pub async fn join(&self, token: &str, r: &Registration, mail: Option<(&Lang, &str)>) -> Result<Committed<User>, Refused> {
        let (inviter, nonce) = self.check_invite(token).await.map_err(Refused::Link)?;
        let mut user = self.new_user(r).await?;
        user.registered_by = Some(Ref::of(&inviter));
        let confirmation = self.confirmation_parts(&user, mail);
        let (config, now) = (self.config.clone(), self.db.now());
        let written = self
            .db
            .write_async(move |tx| {
                // The inviter as the log has them now, and the link not yet used.
                match tx.get::<User, _>(&inviter.id)? {
                    Some(u) if !u.disabled && (u.admin || config.invitations) && !config.password_links => {}
                    _ => return Err(haplak_db::refused("auth-link-invalid")),
                }
                if tx.get::<InviteUsed, str>(&nonce)?.is_some() {
                    return Err(haplak_db::refused("auth-invite-used"));
                }
                charge_signup(tx, &config, false, now)?;
                let user = insert_user(tx, &config, &user)?;
                tx.insert(InviteUsed { nonce: nonce.clone(), user: Some(Ref::of(&user)) })?;
                if let Some(c) = &confirmation {
                    c.queue(tx, &user)?;
                }
                Ok(user)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// Every user, as this node knows them, by id.
    pub fn users(&self) -> Result<Vec<User>, Error> {
        self.db.read(Freshness::Local, |tx| tx.all::<User>())
    }

    /// The users with a two-factor login, as this node knows them.
    pub fn two_factor_users(&self) -> Result<Vec<u64>, Error> {
        self.db.read(Freshness::Local, |tx| Ok(tx.all::<TwoFactor>()?.into_iter().filter(|t| t.confirmed).map(|t| *t.account.key()).collect()))
    }

    /// An admin acts on another user (see [`UserAction`]). Removing a second factor emails
    /// the user (in `lang`), if they have a confirmed address and email is on.
    pub async fn update_user(&self, by: &User, id: u64, action: UserAction, lang: Option<&Lang>) -> Result<Committed<Updated>, Refused> {
        if !by.admin {
            return Err(Refused::NotAllowed);
        }
        if by.id == id {
            return Err(Refused::Invalid(msg!("auth-not-yourself")));
        }
        // With links, no admin knows a user's password.
        if action == UserAction::NewPassword && self.config.password_links {
            return Err(Refused::NotAllowed);
        }
        let password = (action == UserAction::NewPassword).then(random_password);
        let new_hash = match &password {
            Some(p) => Some(self.hash(p).await?),
            None => None,
        };
        let notice = match (action, lang) {
            (UserAction::RemoveTwoFactor, Some(lang)) => self.notice_parts(lang, "removed"),
            _ => None,
        };
        let admin = by.id;
        let written = self
            .db
            .write_async(move |tx| {
                // The admin acting must still be one.
                if !tx.get::<User, _>(&admin)?.is_some_and(|a| a.admin && !a.disabled) {
                    return Err(haplak_db::refused("auth-not-allowed"));
                }
                let mut u: User = tx.get(&id)?.ok_or_else(|| haplak_db::refused("auth-no-such-user"))?;
                match action {
                    UserAction::Disable => {
                        u.disabled = true;
                        u.session_generation += 1;
                    }
                    UserAction::Enable => u.disabled = false,
                    UserAction::MakeAdmin => u.admin = true,
                    UserAction::RemoveAdmin => u.admin = false,
                    UserAction::NewPassword => {
                        u.password_hash = new_hash.clone().expect("hashed above");
                        u.session_generation += 1;
                    }
                    UserAction::RemoveTwoFactor => {
                        if tx.get::<TwoFactor, _>(&Id::<User>::new(id))?.is_some() {
                            tx.delete::<TwoFactor, _>(&Id::<User>::new(id))?;
                        }
                        u.session_generation += 1;
                        if let Some(n) = &notice {
                            n.queue(tx, &u)?;
                        }
                    }
                }
                tx.update(u.clone())?;
                Ok(u)
            })
            .await;
        written.map(|c| c.map(|user| Updated { user, password: password.clone() })).map_err(Refused::from_write)
    }

    /// Adds a user with the password in `r`, unless there is one by that name: for an app's
    /// own use (samples to try it with, tests), as nothing is checked but the form of what is
    /// given. Every node may call it at start: the one that added them gets the user.
    pub async fn ensure_user(&self, r: &Registration, admin: bool) -> Result<Option<User>, Refused> {
        let name = if r.email.trim().is_empty() { r.username.trim() } else { r.email.trim() };
        if self.named(name, Freshness::Latest).await.map_err(Refused::Unavailable)?.is_some() {
            return Ok(None);
        }
        let mut user = self.new_user(r).await?;
        user.admin = admin;
        let config = self.config.clone();
        match self.db.write_async(move |tx| insert_user(tx, &config, &user)).await.map_err(Refused::from_write) {
            Ok(c) => Ok(Some(c.value)),
            Err(Refused::Taken | Refused::InUse) => Ok(None),
            Err(r) => Err(r),
        }
    }

    /// Registers the first user (`AuthConfig::first_user`), an admin, with a random password,
    /// unless they exist. Every node may call it at start: the cluster keeps one, and the
    /// node that registered them returns the password, to show once. `None`: nothing to do.
    pub async fn ensure_first_user(&self) -> Result<Option<String>, Error> {
        let Some(name) = self.config.first_user.clone() else { return Ok(None) };
        if self.named(&name, Freshness::Latest).await?.is_some() {
            return Ok(None);
        }
        let password = random_password();
        let hashed = self.hash(&password).await.map_err(|r| match r {
            Refused::Unavailable(e) => e,
            _ => Error::Encode("hashing the first user's password".into()),
        })?;
        let by_email = self.config.login_with == LoginWith::Email;
        let mut user = if by_email { User::new(None, "", hashed, self.db.now()) } else { User::new(Some(&name), &name, hashed, self.db.now()) };
        if by_email {
            user.email = Some(name.clone());
        }
        user.admin = true;
        let config = self.config.clone();
        let made = self
            .db
            .write_async(move |tx| {
                let there = if by_email { tx.get_by(UserIndex::email, &name)? } else { tx.get_by(UserIndex::username, &name)? };
                if there.is_some() {
                    return Ok(false);
                }
                insert_user(tx, &config, &user)?;
                Ok(true)
            })
            .await;
        match made {
            Ok(c) if c.value => Ok(Some(password)),
            Ok(_) | Err(Error::AlreadyExists { .. }) | Err(Error::UniqueViolation { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }
}
