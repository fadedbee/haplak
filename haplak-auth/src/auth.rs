//! [`Auth`]: what the pages and routes share, and what they do: logging in, registering,
//! renaming, changing a password, and ending every session of a user. Managing users and
//! sign-ups, and invitations, are in [`crate::admin`]; email addresses and password resets
//! in [`crate::email`]; recovery addresses and admins' one-time links in [`crate::recovery`]
//! and [`crate::links`]; codes from an authenticator app in `two_factor` (with the `totp`
//! feature).

use crate::pure::budget::Budget;
use crate::pure::checks::{check_password, parse_email, parse_username};
use crate::pure::lockout::Lockout;
use crate::pure::models::{AuthSettings, InviteUsed, PasswordLink, PasswordLinkIndex, Recovery, SETTINGS_ID, TwoFactor, User, UserIndex};
use crate::pure::paths;
use crate::hash::{hash_password, verify_password};
use haplak_db::{ClusterTime, Committed, Database, Error, Freshness, Id, Model, Ref, Tx};
use haplak_view::pure::token::Signer;
use haplak_view::{I18n, Message, Network, Rate, Refusal, Session, SessionCookie, msg};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The session keys: the logged-in user's id, the slot of a write they have seen (a token
/// for `Freshness::AtLeast`, so every node knows them at once), and the session generation
/// it was issued under (see [`User::session_generation`]).
pub const USER_KEY: &str = "user";
pub const AT_KEY: &str = "at";
pub const GEN_KEY: &str = "gen";
/// When the session's user registered (ms): with the id, it says which registration the
/// session belongs to. Ids are never reused within a database, but one that was started
/// afresh, or restored from an older backup, gives them out again, and a session from before
/// must not log its holder in as whoever has the id now.
pub const REGISTERED_KEY: &str = "reg";
/// A login waiting for its second factor: the user's id, and when their password was
/// checked (ms). Not a login: no page counts it as one.
pub const PENDING_KEY: &str = "pending";
pub const PENDING_AT_KEY: &str = "pending_at";

/// How long a login may wait for its code.
pub const PENDING: Duration = Duration::from_secs(5 * 60);

/// Whether `session`, which carries `user`'s id, is theirs and hasn't been ended (see
/// [`User::accepts`]). One that doesn't say when its user registered is refused.
fn accepts(user: &User, session: &Session) -> bool {
    let number = |key| session.get(key).and_then(|v| v.parse::<u64>().ok());
    number(REGISTERED_KEY).is_some_and(|registered| user.accepts(ClusterTime::from_unix_ms(registered), number(GEN_KEY).unwrap_or(0)))
}

/// What people register with, and log in with. Whatever the mode, a user logs in with any
/// identifier they have (input with an `@` is an address); the mode decides what
/// registering and the account page ask for, so changing it never locks anyone out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoginWith {
    /// A username, required; an email address optional (added later, for resets).
    #[default]
    Username,
    /// An email address, required; no username. Needs email (`Auth::with_mail`).
    Email,
    /// A username, an email address, or both; at least one. Needs email.
    Either,
}

impl LoginWith {
    /// Whether registering asks for a username, and an address.
    pub fn asks(self) -> (bool, bool) {
        match self {
            LoginWith::Username => (true, false),
            LoginWith::Email => (false, true),
            LoginWith::Either => (true, true),
        }
    }
}

/// See [`AuthConfig::refuses_recovery`].
pub type RefusesRecovery = fn(&mut Tx<'_>, &str) -> Result<bool, Error>;

/// See [`AuthConfig::on_new_user`].
pub type OnNewUser = fn(&mut Tx<'_>, &User) -> Result<(), Error>;

/// How people get in, and the limits on them.
#[derive(Clone, Debug)]
pub struct AuthConfig {
    /// What people register and log in with (default: a username).
    pub login_with: LoginWith,
    /// Whether anyone may register themselves at `/register` (default `true`), until an
    /// admin opens or closes sign-ups (which the database then records, for every node).
    pub open_signup: bool,
    /// The first user, an admin, registered by [`Auth::ensure_first_user`] with a random
    /// password: their username (default `admin`), or with [`LoginWith::Email`] their
    /// address; `None` for none.
    pub first_user: Option<String>,
    /// Whether every user, not just admins, may register others (default `false`).
    pub users_register: bool,
    /// Whether every user, not just admins, may make invitation links (default `false`).
    pub invitations: bool,
    /// Whether admins must log in with a code from an authenticator app (default `false`):
    /// until they set it up, admin pages send them to set it up. Needs the `totp` feature.
    pub admins_need_2fa: bool,
    /// Whether reset links go to a recovery address, which each user may give and confirm,
    /// instead of the address they log in with (default `false`). For an app whose login
    /// address is a mailbox the user can't open without their password (a mail server): a
    /// reset never goes there, and the login address isn't theirs to change. Needs email.
    pub recovery_addresses: bool,
    /// Refuses some recovery addresses (the app's own, say): `true` refuses. In the
    /// transaction that sets one.
    pub refuses_recovery: Option<RefusesRecovery>,
    /// Whether an admin gives a new user, or one who lost their password, a link to choose
    /// one themselves (default `false`: the admin chooses, or sees, a password, and tells
    /// them). It works once, for a week, and the user is told it was made. There are no
    /// invitation links then, as people are added by name.
    pub password_links: bool,
    /// What else the app writes as a user is added, in the same transaction, however they
    /// are (registering, joining, added by an admin, or the first user): a profile, say. Its
    /// refusal (`haplak_db::refused`) refuses the user.
    pub on_new_user: Option<OnNewUser>,
    /// Everyone who registers themselves or through an invitation, across the whole cluster
    /// (default 25 at once, then 100 a day).
    pub signup_budget: Budget,
    /// The site's address, for links sent by email (`https://example.com`); without it, the
    /// request's `Host`, over `http`.
    pub base_url: Option<String>,
    /// The site's name, in emails and authenticator apps (default `Haplak`).
    pub app_name: String,
    /// Asking for a reset link and setting an address (each sends an email), per client
    /// network (or user), on each node (default 2 an hour and 10 a day).
    pub email_rates: Vec<Rate>,
    /// Where logging in and registering go (default `/`).
    pub home: String,
    /// `POST /login`, `/login/code`, and each of the account page's posts, per client
    /// network (or user), on each node (default 10 a minute).
    pub login_rates: Vec<Rate>,
    /// `POST /register`, per client network, on each node (default 5 an hour).
    pub register_rates: Vec<Rate>,
    /// Failed logins in a row from one network before it is locked out (default 5), and for
    /// how long, in ms (default an hour).
    pub lockout_failures: u32,
    pub lockout_ms: u64,
}

impl Default for AuthConfig {
    fn default() -> Self {
        AuthConfig {
            login_with: LoginWith::Username,
            open_signup: true,
            first_user: Some("admin".into()),
            users_register: false,
            invitations: false,
            admins_need_2fa: false,
            recovery_addresses: false,
            refuses_recovery: None,
            password_links: false,
            on_new_user: None,
            signup_budget: Budget::new(25, 100),
            base_url: None,
            app_name: "Haplak".into(),
            email_rates: vec![Rate::per_hour(2), Rate::per_day(10)],
            home: "/".into(),
            login_rates: vec![Rate::per_minute(10)],
            register_rates: vec![Rate::per_hour(5)],
            lockout_failures: 5,
            lockout_ms: 3_600_000,
        }
    }
}

/// The users' database, the session cookie, and this node's lockout of failed logins.
pub struct Auth {
    pub db: Arc<Database>,
    pub sessions: SessionCookie,
    /// The secret the pages' CSRF tokens are signed with (`Live::new`'s).
    pub(crate) secret: Vec<u8>,
    /// Signs the links (invitations, resets, confirmations) with the same secret.
    pub(crate) signer: Signer,
    pub config: AuthConfig,
    pub(crate) lockout: Mutex<Lockout>,
    /// The messages emails are written in, once [`Auth::with_mail`] turns email on.
    pub(crate) mail: Option<Arc<I18n>>,
}

/// An app's state holds an [`Auth`]: the pages and routes reach it through this.
pub trait HasAuth: Send + Sync + 'static {
    fn auth(&self) -> &Auth;
}

/// How a login went.
#[derive(Debug, PartialEq, Eq)]
pub enum Login {
    Ok(Box<User>),
    /// The password is right, and the user logs in with a code too: not logged in yet.
    NeedsCode(Box<User>),
    /// The wrong identifier or password (the page never says which).
    Wrong,
    /// Refused without checking: the client's network is locked out.
    LockedOut,
    /// The password is right, but the account has been disabled.
    Disabled,
    /// The password is right, but the user logs in with a code, and this server (built
    /// without the `totp` feature) can't check one: refused, never skipped.
    CodeUnavailable,
}

/// Why registering, changing a password, or managing users failed.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// What was typed breaks a rule.
    Invalid(Message),
    Taken,
    Closed,
    /// The current password (or code) is wrong (or was changed meanwhile).
    Wrong,
    /// Refused without checking: the client's network is locked out.
    LockedOut,
    /// Too many people have registered across the cluster lately (the sign-up budget).
    Busy,
    /// The user may not do that (they are not an admin, say).
    NotAllowed,
    /// The link is wrong, too old, used, or its maker may no longer make it.
    Link(Message),
    /// Another user has that email address.
    InUse,
    /// The database is unavailable (no quorum, say), or the outcome is unknown.
    Unavailable(Error),
}

impl Refused {
    /// A write's error: the refusals the transactions here make, by their message.
    pub(crate) fn from_write(e: Error) -> Refused {
        match e {
            Error::AlreadyExists { .. } => Refused::Taken,
            Error::UniqueViolation { index, .. } if index == "email" => Refused::InUse,
            Error::UniqueViolation { .. } => Refused::Taken,
            Error::Refused(m) => match m.key.as_ref() {
                "auth-registration-closed" => Refused::Closed,
                "auth-signups-busy" => Refused::Busy,
                "auth-password-wrong" | "auth-code-wrong" => Refused::Wrong,
                "auth-not-allowed" => Refused::NotAllowed,
                "auth-invite-used" | "auth-link-invalid" | "auth-email-changed" => Refused::Link(m),
                _ => Refused::Invalid(m),
            },
            e => Refused::Unavailable(e),
        }
    }
}

/// What someone typed to register: the fields the login mode asks for (the others empty).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registration {
    pub username: String,
    pub email: String,
    pub display_name: String,
    pub password: String,
    pub confirm: String,
}

impl Registration {
    /// A registration with a username (the usual mode's).
    pub fn username(username: &str, password: &str) -> Registration {
        Registration { username: username.into(), password: password.into(), confirm: password.into(), ..Registration::default() }
    }
}

/// The settings as recorded, or as `AuthConfig` says until an admin changes them.
pub(crate) fn settings_in(tx: &mut Tx, open_signup: bool) -> Result<AuthSettings, Error> {
    Ok(tx.get(&SETTINGS_ID)?.unwrap_or(AuthSettings { id: SETTINGS_ID, open_signup, signups_until: ClusterTime::from_unix_ms(0) }))
}

/// Charges a sign-up to the cluster's budget, in the registering transaction; if `own`
/// (registering oneself), sign-ups must be open.
pub(crate) fn charge_signup(tx: &mut Tx, config: &AuthConfig, own: bool, now: ClusterTime) -> Result<(), Error> {
    let mut s = settings_in(tx, config.open_signup)?;
    if own && !s.open_signup {
        return Err(haplak_db::refused("auth-registration-closed"));
    }
    s.signups_until = config.signup_budget.charge(s.signups_until, now).map_err(|_| haplak_db::refused("auth-signups-busy"))?;
    tx.put(s)
}

/// Inserts a new user, numbered by the database: `user`, with the next id, and what else the
/// app adds for them.
pub(crate) fn insert_user(tx: &mut Tx, config: &AuthConfig, user: &User) -> Result<User, Error> {
    let user = tx.insert_serial(|id| User { id, ..user.clone() })?;
    if let Some(add) = config.on_new_user {
        add(tx, &user)?;
    }
    Ok(user)
}

/// Removes user `id` and everything haplak-auth keeps about them, in `tx`: their two-factor
/// login, their recovery address, the links made for them, their account (with its address;
/// every session ends), and the emails about them not yet sent. Rows of the app's own that refer to them are the app's to deal with first
/// (a `Ref<User>` refuses the removal; an `Option<Ref<User>>` is cleared). The user, if
/// there was one.
pub fn remove_user(tx: &mut Tx, id: u64) -> Result<Option<User>, Error> {
    let Some(user) = tx.get::<User, _>(&id)? else { return Ok(None) };
    if tx.get::<Recovery, _>(&Id::<User>::new(id))?.is_some() {
        tx.delete::<Recovery, _>(&Id::<User>::new(id))?;
    }
    for link in tx.all_by(PasswordLinkIndex::account, &Ref::of(&user))? {
        tx.delete::<PasswordLink, _>(&link.id)?;
    }
    if tx.get::<TwoFactor, _>(&Id::<User>::new(id))?.is_some() {
        tx.delete::<TwoFactor, _>(&Id::<User>::new(id))?;
    }
    let user = tx.delete::<User, _>(&id)?;
    haplak_mail::forget(tx, &user.mail_tag())?;
    Ok(Some(user))
}

impl Auth {
    /// `secret` must be the one the app gives `Live::new` (the CSRF tokens' key).
    pub fn new(db: Arc<Database>, sessions: SessionCookie, secret: &[u8], config: AuthConfig) -> Auth {
        let lockout = Mutex::new(Lockout::new(config.lockout_failures, Duration::from_millis(config.lockout_ms)));
        Auth { db, sessions, secret: secret.to_vec(), signer: Signer::new(secret), config, lockout, mail: None }
    }

    /// Turns on email addresses and password resets, whose emails are written with `i18n`
    /// (the app's, with haplak-auth's catalogue) and queued in haplak-mail's outbox:
    /// the app runs `haplak_mail::deliver` on each node to send them.
    pub fn with_mail(mut self, i18n: Arc<I18n>) -> Auth {
        self.mail = Some(i18n);
        self
    }

    /// Whether email is on (see [`Auth::with_mail`]).
    pub fn mail_enabled(&self) -> bool {
        self.mail.is_some()
    }

    /// What an app does once its database is open, on every node: checks the config, refuses
    /// a database made before user ids, finishes migrating the used invitations, then
    /// registers the first user if there is none ([`Auth::ensure_first_user`]), returning
    /// their password if this node did.
    pub async fn start(&self) -> Result<Option<String>, Error> {
        if self.config.login_with != LoginWith::Username && !self.mail_enabled() {
            return Err(Error::Invalid("AuthConfig::login_with needs email: call Auth::with_mail".into()));
        }
        if self.config.recovery_addresses && !self.mail_enabled() {
            return Err(Error::Invalid("AuthConfig::recovery_addresses needs email: call Auth::with_mail".into()));
        }
        if self.config.admins_need_2fa && !cfg!(feature = "totp") {
            return Err(Error::Invalid("AuthConfig::admins_need_2fa needs haplak-auth's totp feature (haplak's auth-totp)".into()));
        }
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            // Rows from before user ids (version 6 and older) can't be read as users.
            let mut old = false;
            let _ = db.snapshot()?.for_each_row(User::TABLE_ID, |_, row| {
                if row.model_version != 0 && row.model_version < 7 {
                    old = true;
                    return Err("old".into());
                }
                Ok(())
            });
            if old {
                return Err(Error::Invalid("this database was made before user ids (haplak-auth's User version 7): start with a fresh data directory".into()));
            }
            db.migrate::<InviteUsed>()
        })
        .await
        .map_err(|e| Error::Stopped(e.to_string()))??;
        self.ensure_first_user().await
    }

    /// User `id`, as `freshness` reads them.
    pub async fn find(&self, id: u64, freshness: Freshness) -> Result<Option<User>, Error> {
        self.db.read_async(freshness, move |tx| tx.get::<User, _>(&id)).await
    }

    /// The user an identifier names: an address if it has an `@`, else a username.
    pub(crate) async fn named(&self, identifier: &str, freshness: Freshness) -> Result<Option<User>, Error> {
        if identifier.contains('@') {
            let Ok(address) = parse_email(identifier) else { return Ok(None) };
            self.db.read_async(freshness, move |tx| tx.get_by(UserIndex::email, &address)).await
        } else {
            let Ok(name) = parse_username(identifier) else { return Ok(None) };
            self.db.read_async(freshness, move |tx| tx.get_by(UserIndex::username, &name)).await
        }
    }

    /// Checks an identifier (a username or address) and password. A miss on this node's
    /// (possibly lagging) copy is checked once more on a linearisable read before it counts,
    /// so someone who registered on another node a moment ago is never told their account
    /// does not exist. A user with a second factor is [`Login::NeedsCode`].
    pub async fn attempt_login(&self, client: Option<IpAddr>, identifier: &str, password: &str) -> Result<Login, Error> {
        let net = client.map(Network::of);
        if let Some(n) = net
            && self.lockout.lock().unwrap().locked(n, self.db.now()).is_some()
        {
            return Ok(Login::LockedOut);
        }
        let mut checked = None;
        for freshness in [Freshness::Local, Freshness::Latest] {
            let user = self.named(identifier, freshness).await?;
            if user == checked {
                continue; // the same row: the same answer
            }
            if let Some(u) = &user
                && verify(password, &u.password_hash).await
            {
                if let Some(n) = net {
                    self.lockout.lock().unwrap().succeeded(n);
                }
                if u.disabled {
                    return Ok(Login::Disabled);
                }
                if self.has_two_factor(u.id).await? {
                    return Ok(if cfg!(feature = "totp") { Login::NeedsCode(Box::new(u.clone())) } else { Login::CodeUnavailable });
                }
                return Ok(Login::Ok(Box::new(u.clone())));
            }
            checked = user;
        }
        self.failed(net)
    }

    /// Whether failed logins from `client`'s network have locked it out, for an app that checks
    /// passwords of its own (a protocol's, say): it should refuse without looking, and tell
    /// [`Auth::note_login`] how each attempt went.
    pub fn locked_out(&self, client: IpAddr) -> bool {
        self.lockout.lock().unwrap().locked(Network::of(client), self.db.now()).is_some()
    }

    /// Counts an attempt to log in that the app itself checked, with those on the login page.
    /// Whether the network is now locked out.
    pub fn note_login(&self, client: IpAddr, succeeded: bool) -> bool {
        let (net, mut lockout) = (Network::of(client), self.lockout.lock().unwrap());
        if succeeded {
            lockout.succeeded(net);
            return false;
        }
        lockout.failed(net, self.db.now()).is_some()
    }

    /// Whether user `id` logs in with a code (a confirmed two-factor login), as the cluster
    /// has it now.
    pub async fn has_two_factor(&self, id: u64) -> Result<bool, Error> {
        let row = self.db.read_async(Freshness::Latest, move |tx| tx.get::<TwoFactor, _>(&Id::<User>::new(id))).await?;
        Ok(row.is_some_and(|t| t.confirmed))
    }

    /// Whether `user` is an admin who must log in with a code (`AuthConfig::admins_need_2fa`)
    /// and hasn't set it up yet, as this node knows: admin pages send them to set it up.
    pub fn needs_two_factor(&self, user: &User) -> bool {
        if !self.config.admins_need_2fa || !user.admin {
            return false;
        }
        let id = user.id;
        !self.db.read(Freshness::Local, move |tx| tx.get::<TwoFactor, _>(&Id::<User>::new(id))).ok().flatten().is_some_and(|t| t.confirmed)
    }

    pub(crate) fn failed(&self, net: Option<Network>) -> Result<Login, Error> {
        if let Some(n) = net
            && self.lockout.lock().unwrap().failed(n, self.db.now()).is_some()
        {
            return Ok(Login::LockedOut);
        }
        Ok(Login::Wrong)
    }

    /// A new user from what was typed, as the login mode asks, checked, with the password
    /// hashed (slow, and salted at random, so done before the write, whose closure may run
    /// more than once). No id yet.
    pub(crate) async fn new_user(&self, r: &Registration) -> Result<User, Refused> {
        let mut user = self.named_user(r)?;
        check_password(&r.password).map_err(Refused::Invalid)?;
        if r.password != r.confirm {
            return Err(Refused::Invalid(msg!("auth-passwords-differ")));
        }
        user.password_hash = hash(&r.password).await?;
        Ok(user)
    }

    /// A new user from the identifiers typed, as the login mode asks, checked; with no
    /// password yet, and no id.
    pub(crate) fn named_user(&self, r: &Registration) -> Result<User, Refused> {
        let (ask_name, ask_email) = self.config.login_with.asks();
        let typed_name = r.username.trim();
        let typed_email = r.email.trim();
        let username = if ask_name && (!typed_name.is_empty() || !ask_email) { Some(parse_username(typed_name).map_err(Refused::Invalid)?) } else { None };
        let email = if ask_email && (!typed_email.is_empty() || !ask_name) { Some(parse_email(typed_email).map_err(Refused::Invalid)?) } else { None };
        if username.is_none() && email.is_none() {
            return Err(Refused::Invalid(msg!("auth-identifier-needed")));
        }
        // The display name as typed; in username mode, the username as typed.
        let display = if self.config.login_with == LoginWith::Username { typed_name.to_string() } else { r.display_name.trim().to_string() };
        let mut user = User::new(username.as_deref(), &display, String::new(), self.db.now());
        user.email = email;
        Ok(user)
    }

    /// Someone registers themselves: if sign-ups are open (as the cluster records them), and
    /// within the sign-up budget. With an address, a confirmation link goes to it (in
    /// `lang`, for links on `base`), in the same transaction.
    pub async fn register(&self, r: &Registration, mail: Option<(&haplak_view::Lang, &str)>) -> Result<Committed<User>, Refused> {
        if !self.signups_open() {
            return Err(Refused::Closed); // a quick answer; the write checks again
        }
        let user = self.new_user(r).await?;
        let confirmation = self.confirmation_parts(&user, mail);
        let (config, now) = (self.config.clone(), self.db.now());
        let written = self
            .db
            .write_async(move |tx| {
                charge_signup(tx, &config, true, now)?;
                let user = insert_user(tx, &config, &user)?;
                if let Some(c) = &confirmation {
                    c.queue(tx, &user)?;
                }
                Ok(user)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// Whether `username` is taken, as far as this node knows: for the form's hint only
    /// (registering is what decides).
    pub async fn taken(&self, username: &str) -> bool {
        self.named(username, Freshness::Local).await.ok().flatten().is_some()
    }

    /// `me` changes their username (or, in a mode that allows it, removes it, if they have
    /// an address): checked as at registration, refused if taken. Sessions carry on, and
    /// nothing else changes, since nothing refers to users by name.
    pub async fn rename(&self, me: u64, typed: &str) -> Result<Committed<User>, Refused> {
        let typed = typed.trim();
        let username = if typed.is_empty() && self.config.login_with == LoginWith::Either { None } else { Some(parse_username(typed).map_err(Refused::Invalid)?) };
        if self.config.login_with == LoginWith::Email {
            return Err(Refused::NotAllowed);
        }
        let written = self
            .db
            .write_async(move |tx| {
                let mut u = tx.get::<User, _>(&me)?.filter(|u| !u.disabled).ok_or_else(|| haplak_db::refused("auth-not-allowed"))?;
                if username.is_none() && u.email.is_none() {
                    return Err(haplak_db::refused("auth-identifier-needed"));
                }
                u.username = username.clone();
                tx.update(u.clone())?;
                Ok(u)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// Changes user `id`'s password, if `current` is it, and ends every session of theirs
    /// (the caller gives this one a new cookie, for the returned row). A wrong current
    /// password counts as a failed login, towards the lockout.
    pub async fn change_password(&self, client: Option<IpAddr>, id: u64, current: &str, password: &str, confirm: &str) -> Result<Committed<User>, Refused> {
        let net = client.map(Network::of);
        if let Some(n) = net
            && self.lockout.lock().unwrap().locked(n, self.db.now()).is_some()
        {
            return Err(Refused::LockedOut);
        }
        check_password(password).map_err(Refused::Invalid)?;
        if password != confirm {
            return Err(Refused::Invalid(msg!("auth-passwords-differ")));
        }
        // The latest row: a password changed a moment ago on another node is the current one.
        let user = self.find(id, Freshness::Latest).await.map_err(Refused::Unavailable)?;
        let Some(user) = user else { return Err(Refused::Wrong) };
        if !verify(current, &user.password_hash).await {
            return match self.failed(net) {
                Ok(Login::LockedOut) => Err(Refused::LockedOut),
                _ => Err(Refused::Wrong),
            };
        }
        let new_hash = hash(password).await?;
        let checked = user.password_hash.clone();
        let written = self
            .db
            .write_async(move |tx| {
                let mut u: User = tx.get(&id)?.ok_or_else(|| haplak_db::refused("auth-password-wrong"))?;
                if u.password_hash != checked {
                    return Err(haplak_db::refused("auth-password-wrong")); // changed meanwhile
                }
                u.password_hash = new_hash.clone();
                u.session_generation += 1;
                tx.update(u.clone())?;
                Ok(u)
            })
            .await;
        written.map_err(Refused::from_write)
    }

    /// Checks `id`'s password, as a login does (counted towards the lockout), without
    /// logging in: for pages that ask for it again.
    pub async fn check_password(&self, client: Option<IpAddr>, id: u64, password: &str) -> Result<(), Refused> {
        let net = client.map(Network::of);
        if let Some(n) = net
            && self.lockout.lock().unwrap().locked(n, self.db.now()).is_some()
        {
            return Err(Refused::LockedOut);
        }
        let user = self.find(id, Freshness::Latest).await.map_err(Refused::Unavailable)?;
        match user {
            Some(u) if !u.disabled && verify(password, &u.password_hash).await => {
                if let Some(n) = net {
                    self.lockout.lock().unwrap().succeeded(n);
                }
                Ok(())
            }
            _ => match self.failed(net) {
                Ok(Login::LockedOut) => Err(Refused::LockedOut),
                _ => Err(Refused::Wrong),
            },
        }
    }

    /// Ends every session of user `id`'s, on every node, this one included ("log out
    /// everywhere"), and any login of theirs waiting for a code.
    pub async fn end_sessions(&self, id: u64) -> Result<Committed<User>, Error> {
        self.db
            .write_async(move |tx| {
                let mut u: User = tx.get(&id)?.ok_or_else(|| haplak_db::refused("auth-unavailable"))?;
                u.session_generation += 1;
                tx.update(u.clone())?;
                Ok(u)
            })
            .await
    }

    /// The `Set-Cookie` header for a session of `user`, who has seen slot `at`. The request's
    /// `session` keeps its other values (the app's: a basket, say); only the user's are
    /// replaced, and a login waiting for a code is over.
    pub fn cookie(&self, session: &Session, user: &User, at: u64) -> [(axum::http::HeaderName, String); 1] {
        let mut kept = session.clone();
        kept.remove(PENDING_KEY);
        kept.remove(PENDING_AT_KEY);
        self.sessions.put_keeping(
            &kept,
            &[
                (USER_KEY, &user.id.to_string()),
                (REGISTERED_KEY, &user.registered_at.unix_ms().to_string()),
                (GEN_KEY, &user.session_generation.to_string()),
                (AT_KEY, &at.to_string()),
            ],
        )
    }

    /// The `Set-Cookie` header for a login waiting for `user`'s code: not logged in (any
    /// login the session had is over).
    pub fn pending_cookie(&self, session: &Session, user: &User) -> [(axum::http::HeaderName, String); 1] {
        let mut kept = session.clone();
        for k in [USER_KEY, REGISTERED_KEY, GEN_KEY, AT_KEY] {
            kept.remove(k);
        }
        self.sessions.put_keeping(
            &kept,
            &[
                (PENDING_KEY, &user.id.to_string()),
                (PENDING_AT_KEY, &self.db.now().unix_ms().to_string()),
                (REGISTERED_KEY, &user.registered_at.unix_ms().to_string()),
                (GEN_KEY, &user.session_generation.to_string()),
            ],
        )
    }

    /// The user a login waiting for a code is for, if it hasn't expired (or been ended).
    pub fn pending(&self, session: &Session) -> Option<u64> {
        let id = session.get(PENDING_KEY)?.parse().ok()?;
        let at = ClusterTime::from_unix_ms(session.get(PENDING_AT_KEY)?.parse().ok()?);
        if self.db.now().since(at) > PENDING {
            return None;
        }
        match self.local(id) {
            Some(u) if !accepts(&u, session) => None,
            _ => Some(id),
        }
    }

    fn session_user(session: &Session) -> Option<u64> {
        session.get(USER_KEY)?.parse().ok()
    }

    /// The session's user, unless this node knows that the session has been ended
    /// (`end_sessions`, or a new password). A local read, so it is quick, and it can be
    /// called from haplak-view's synchronous hooks and layouts; a node that has not yet applied
    /// the change goes on accepting the session until it does (milliseconds, usually).
    pub fn signed_in(&self, session: &Session) -> Option<Id<User>> {
        let id = Self::session_user(session)?;
        match self.local(id) {
            Some(u) if !accepts(&u, session) => None,
            _ => Some(Id::new(id)),
        }
    }

    /// The session's user, as this node's copy has them (`None` if it has no copy yet, or the
    /// session has been ended): quick and synchronous, for layouts deciding what to show.
    pub fn current(&self, session: &Session) -> Option<User> {
        self.local(Self::session_user(session)?).filter(|u| accepts(u, session))
    }

    fn local(&self, id: u64) -> Option<User> {
        self.db.read(Freshness::Local, move |tx| tx.get::<User, _>(&id)).ok().flatten()
    }

    /// A slot this node has applied: a login reads the user, so its session can carry this.
    pub fn applied_slot(&self) -> u64 {
        self.db.applied().0.saturating_sub(1)
    }

    /// The logged-in user, if the session has one: read on this node once it has applied
    /// as far as the session has seen, so a user registered on another node is found.
    /// `None` if the session has been ended.
    pub async fn user(&self, session: &Session) -> Option<User> {
        let id = Self::session_user(session)?;
        let at = session.get(AT_KEY).and_then(|a| a.parse().ok()).unwrap_or(0);
        self.find(id, Freshness::AtLeast(at)).await.ok().flatten().filter(|u| accepts(u, session))
    }

    pub(crate) fn csrf_valid(&self, token: &str) -> bool {
        haplak_view::csrf_valid(&self.secret, token)
    }
}

/// An argon2id hash of `password`, on the blocking pool (it is slow by design).
pub(crate) async fn hash(password: &str) -> Result<String, Refused> {
    let pw = password.to_string();
    tokio::task::spawn_blocking(move || hash_password(&pw))
        .await
        .map_err(|e| Refused::Unavailable(Error::Stopped(e.to_string())))?
        .map_err(|e| Refused::Unavailable(Error::Encode(e)))
}

pub(crate) async fn verify(password: &str, hash: &str) -> bool {
    let (p, h) = (password.to_string(), hash.to_string());
    tokio::task::spawn_blocking(move || verify_password(&p, &h)).await.unwrap_or(false)
}

/// An `on_mount` check for pages only a logged-in user may see: without a session, or with
/// one that has been ended, the page refuses, redirecting to `/login`. (It runs whenever a
/// page mounts, over HTTP or the WebSocket, so an ended session is refused on its next
/// page; one already open stays until then.)
pub fn require_user<S: HasAuth>(session: &Session, state: &S) -> Result<(), Refusal> {
    match state.auth().signed_in(session) {
        Some(_) => Ok(()),
        None => Err(Refusal::Redirect(paths::login())),
    }
}

/// Who a session belongs to, for haplak-view's error reports and rate limits (`Live::who`):
/// the user's id (`42`), so logs name no one.
pub fn who(session: &Session) -> Option<String> {
    session.get(USER_KEY).cloned()
}
