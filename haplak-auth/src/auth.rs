//! [`Auth`]: what the pages and routes share, and what they do: logging in, registering,
//! renaming, changing a password, and ending every session of a user. Managing users and
//! sign-ups, and invitations, are in [`crate::admin`]; email addresses and password resets
//! in [`crate::email`]; recovery addresses and admins' one-time links in [`crate::recovery`]
//! and [`crate::links`]; codes from an authenticator app in `two_factor` (with the `totp`
//! feature).

use crate::pure::budget::Budget;
use crate::pure::checks::{check_password, parse_email, parse_username};
use crate::pure::lockout::{Account, Lockout, Wait};
use crate::pure::models::{AuthSettings, InviteUsed, PasswordLink, PasswordLinkIndex, Recovery, SETTINGS_ID, TwoFactor, User, UserIndex};
use crate::pure::paths;
use crate::hash::{Checked, Hasher};
use crate::journal::{Event, Journal};
use haplak_db::{ClusterTime, Committed, Database, Error, Freshness, Id, Model, Ref, Tx};
use haplak_view::pure::token::Signer;
use haplak_view::{I18n, LiveContext, Message, Network, Rate, Refusal, Session, SessionCookie, msg};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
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
/// The id of the first user to register.
const FIRST_ID: u64 = 1;
/// A login waiting for its second factor: the user's id, and when their password was
/// checked (ms). Not a login: no page counts it as one.
pub const PENDING_KEY: &str = "pending";
pub const PENDING_AT_KEY: &str = "pending_at";

/// How long a login may wait for its code.
pub const PENDING: Duration = Duration::from_secs(5 * 60);

/// Whether `session`, which carries `user`'s id, is theirs and hasn't been ended (see
/// [`User::accepts`]). One that doesn't say when its user registered is refused.
pub(crate) fn accepts(user: &User, session: &Session) -> bool {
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
    /// The site's address (`https://example.com`), for the links that emails and invitations
    /// hold. Without it, only someone using the node's own machine (at `localhost`, say) can have
    /// one made: anyone else is told that links can't be sent.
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
    /// Failed logins from one network before it is locked out (default 5), and for how long, in
    /// ms (default an hour). Logging in forgives those against that account, and no others; the
    /// rest are forgotten after as long without another.
    pub lockout_failures: u32,
    pub lockout_ms: u64,
    /// Failed logins to one account within an hour, from networks that haven't logged in to it
    /// before, until only one a minute from such networks is looked at (default 20). Its owner
    /// can go on logging in from a network they've used.
    pub account_failures: u32,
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
            account_failures: 20,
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
    pub(crate) hasher: Hasher,
    pub(crate) journal: Journal,
    /// The messages emails are written in, once [`Auth::with_mail`] turns email on.
    pub(crate) mail: Option<Arc<I18n>>,
    /// Whether the users are watched yet, to close the pages of those who lose their access.
    following: AtomicBool,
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
    /// Refused without checking: the client's network is locked out, or the account is being
    /// guessed at from many.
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
    /// Refused without checking: the client's network is locked out, or the account is being
    /// guessed at from many.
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
        let lockout = Mutex::new(Lockout::new(config.lockout_failures, Duration::from_millis(config.lockout_ms), config.account_failures));
        Auth { db, sessions, secret: secret.to_vec(), signer: Signer::new(secret), config, lockout, hasher: Hasher::new(), journal: Journal::default(), mail: None, following: AtomicBool::new(false) }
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

    /// What an app does once its database is open, on every node: has the open pages of whoever
    /// loses their access closed from then on (their sessions ended, or they've stopped being an
    /// admin; see [`haplak_view::OpenPages::close_where`]), checks the config, refuses
    /// a database made before user ids, finishes migrating the used invitations, then
    /// registers the first user if there is none ([`Auth::ensure_first_user`]), returning
    /// their password if this node did.
    pub async fn start(&self) -> Result<Option<String>, Error> {
        // First, as the rest may wait for a majority.
        if !self.following.swap(true, Ordering::SeqCst) {
            crate::open_pages::follow(&self.db, self.sessions.pages().clone())?;
        }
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
        let mut user = self.named(identifier, Freshness::Local).await?;
        let account = |user: &Option<User>| Account::of(user.as_ref().map(|u| u.id), identifier);
        if self.refuses(net, account(&user)) {
            return Ok(Login::LockedOut);
        }
        let mut latest = user.is_none();
        if latest {
            user = self.named(identifier, Freshness::Latest).await?;
        }
        let mut admitted = false;
        loop {
            match self.check(net, account(&user), &mut admitted, password, user.as_ref()).await? {
                Checked::Refused => return Ok(Login::LockedOut),
                Checked::Right => break,
                Checked::Wrong => {
                    let now = if latest { None } else { Some(self.named(identifier, Freshness::Latest).await?) };
                    match now.filter(|now| *now != user) {
                        Some(now) => (user, latest) = (now, true),
                        None => return Ok(if self.failed(net, account(&user)) { Login::LockedOut } else { Login::Wrong }),
                    }
                }
            }
        }
        let Some(u) = user else { return Ok(Login::Wrong) }; // (nobody's password is never right)
        if u.disabled {
            return Ok(Login::Disabled);
        }
        if self.has_two_factor(u.id).await? {
            if !cfg!(feature = "totp") {
                return Ok(Login::CodeUnavailable);
            }
            // Not in yet, so its failures aren't forgiven until the code is right too.
            if let Some(n) = net {
                self.lockout.lock().unwrap().recognise(n, Account::User(u.id), self.db.now());
            }
            return Ok(Login::NeedsCode(Box::new(u)));
        }
        self.succeeded(net, u.id);
        Ok(Login::Ok(Box::new(u)))
    }

    /// Whether an attempt to log in to `account` from `net` is refused unseen.
    fn refuses(&self, net: Option<Network>, account: Account) -> bool {
        let wait = net.and_then(|n| self.lockout.lock().unwrap().refuses(n, account, self.db.now()));
        self.waits(wait, account)
    }

    fn waits(&self, wait: Option<Wait>, account: Account) -> bool {
        if wait == Some(Wait::Account) {
            self.tell(Event::AccountGuessedAt(account));
        }
        wait.is_some()
    }

    /// Whether `password` is `user`'s, for an attempt to log in to `account` from `net`: refused
    /// unseen if either has had too many failures, unless this attempt was `admitted` before.
    async fn check(&self, net: Option<Network>, account: Account, admitted: &mut bool, password: &str, user: Option<&User>) -> Result<Checked, Error> {
        if !*admitted && self.refuses(net, account) {
            return Ok(Checked::Refused);
        }
        let admit = || {
            if !*admitted {
                let wait = net.and_then(|n| self.lockout.lock().unwrap().admit(n, account, self.db.now()).err());
                *admitted = !self.waits(wait, account);
            }
            *admitted
        };
        let checked = self.hasher.check(password, user.map(|u| u.password_hash.as_str()), admit).await;
        if matches!(checked, Err(Error::Refused(_))) {
            self.tell(Event::TooBusy);
        }
        checked
    }

    /// Whether an attempt from `client` to log in to `account` (a username or an address) should
    /// be refused without looking, for an app that checks passwords of its own (a protocol's,
    /// say): its network is locked out, or the account is being guessed at from many networks. If
    /// not, the app looks, and tells [`Auth::note_login`] how the attempt went.
    pub fn locked_out(&self, client: IpAddr, account: &str) -> bool {
        self.refuses(Some(Network::of(client)), self.account(account))
    }

    /// Counts an attempt to log in to `account` that the app itself checked, with those on the
    /// login page. Whether the network is now locked out.
    pub fn note_login(&self, client: IpAddr, account: &str, succeeded: bool) -> bool {
        let (net, account) = (Network::of(client), self.account(account));
        if succeeded {
            self.lockout.lock().unwrap().succeeded(net, account, self.db.now());
            return false;
        }
        self.failed(Some(net), account)
    }

    /// The account that `typed` names, as this node knows.
    fn account(&self, typed: &str) -> Account {
        let user = match parse_email(typed) {
            Ok(address) => self.db.read(Freshness::Local, move |tx| tx.get_by(UserIndex::email, &address)),
            Err(_) => match parse_username(typed) {
                Ok(name) => self.db.read(Freshness::Local, move |tx| tx.get_by(UserIndex::username, &name)),
                Err(_) => Ok(None),
            },
        };
        Account::of(user.ok().flatten().map(|u: User| u.id), typed)
    }

    /// User `id` has logged in from `net`, or otherwise shown who they are: that network's
    /// failures against them are forgiven, and it's one they're known to use.
    pub(crate) fn succeeded(&self, net: Option<Network>, id: u64) {
        if let Some(n) = net {
            self.lockout.lock().unwrap().succeeded(n, Account::User(id), self.db.now());
        }
    }

    /// Counts a failed attempt. Whether the network is now locked out.
    pub(crate) fn failed(&self, net: Option<Network>, account: Account) -> bool {
        let locked = net.is_some_and(|n| self.lockout.lock().unwrap().failed(n, account, self.db.now()));
        if locked {
            self.tell(Event::NetworkLockedOut);
        }
        locked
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

    /// A new user from what was typed, as the login mode asks, checked, with the password
    /// hashed (slow, and salted at random, so done before the write, whose closure may run
    /// more than once). No id yet.
    pub(crate) async fn new_user(&self, r: &Registration) -> Result<User, Refused> {
        let mut user = self.named_user(r)?;
        check_password(&r.password).map_err(Refused::Invalid)?;
        if r.password != r.confirm {
            return Err(Refused::Invalid(msg!("auth-passwords-differ")));
        }
        user.password_hash = self.hash(&r.password).await?;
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
        check_password(password).map_err(Refused::Invalid)?;
        if password != confirm {
            return Err(Refused::Invalid(msg!("auth-passwords-differ")));
        }
        let user = self.confirmed(client, id, current).await?;
        let new_hash = self.hash(password).await?;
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
        self.confirmed(client, id, password).await.map(|_| ())
    }

    /// User `id`, if `password` is theirs: see [`Auth::check_password`].
    async fn confirmed(&self, client: Option<IpAddr>, id: u64, password: &str) -> Result<User, Refused> {
        let (net, account) = (client.map(Network::of), Account::User(id));
        // The latest row: a password changed a moment ago on another node is the current one.
        let user = self.find(id, Freshness::Latest).await.map_err(Refused::Unavailable)?.filter(|u| !u.disabled);
        let checked = self.check(net, account, &mut false, password, user.as_ref()).await.map_err(Refused::Unavailable)?;
        match (checked, user) {
            (Checked::Right, Some(user)) => {
                self.succeeded(net, id);
                Ok(user)
            }
            (Checked::Refused, _) => Err(Refused::LockedOut),
            _ => Err(if self.failed(net, account) { Refused::LockedOut } else { Refused::Wrong }),
        }
    }

    /// An argon2id hash of `password`, once it's this one's turn.
    pub(crate) async fn hash(&self, password: &str) -> Result<String, Refused> {
        let hashed = self.hasher.hash(password).await;
        if matches!(hashed, Err(Error::Refused(_))) {
            self.tell(Event::TooBusy);
        }
        hashed.map_err(Refused::Unavailable)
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
    /// called from a layout, which is synchronous; a node that has not yet applied
    /// the change goes on accepting the session until it does (milliseconds, usually). So it
    /// does for a user it doesn't have yet, unless the session is from another database.
    pub fn signed_in(&self, session: &Session) -> Option<Id<User>> {
        let id = Self::session_user(session)?;
        match self.local(id) {
            Some(u) if !accepts(&u, session) => None,
            None if self.issued_elsewhere(id, session) => None,
            _ => Some(Id::new(id)),
        }
    }

    /// Whether this node can tell that `session`, for user `id`, was issued from a database
    /// since wiped (as `./run.sh --fresh` does, keeping the secret) or replaced by a backup:
    /// its user will never turn up here, so there's no point in waiting for them.
    fn issued_elsewhere(&self, id: u64, session: &Session) -> bool {
        let registered = session.get(REGISTERED_KEY).and_then(|v| v.parse().ok()).map(ClusterTime::from_unix_ms);
        registered.is_some_and(|at| [FIRST_ID, id].into_iter().filter_map(|known| self.local(known)).any(|u| u.rules_out(id, at)))
    }

    /// The session's user, as this node's copy has them (`None` if it has no copy yet, or the
    /// session has been ended): quick and synchronous, for layouts deciding what to show.
    pub fn current(&self, session: &Session) -> Option<User> {
        self.local(Self::session_user(session)?).filter(|u| accepts(u, session))
    }

    /// Whether a request, by its `headers`, is from an admin who may use what is for admins: as
    /// [`require_admin`] checks for live pages, for any other route. If not, the response to
    /// send instead: a redirect to log in, or to set up logging in with a code, or a 403.
    ///
    /// ```ignore
    /// let guard: haplak::export::web::Guard = Arc::new(move |parts| auth.check_admin(&parts.headers));
    /// ```
    #[allow(clippy::result_large_err)] // it's the response to send
    pub fn check_admin(&self, headers: &HeaderMap) -> Result<(), Response> {
        match self.admits(self.current(&self.sessions.read(headers)).as_ref()) {
            Admits::Yes => Ok(()),
            Admits::Elsewhere(page) => Err(Redirect::to(&page).into_response()),
            Admits::No => Err(StatusCode::FORBIDDEN.into_response()),
        }
    }

    /// The one rule for who may use what is for admins.
    fn admits(&self, user: Option<&User>) -> Admits {
        match user {
            None => Admits::Elsewhere(paths::login()),
            Some(user) if !user.admin => Admits::No,
            Some(user) if self.needs_two_factor(user) => Admits::Elsewhere(paths::two_factor()),
            Some(_) => Admits::Yes,
        }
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
    /// `None` if the session has been ended, or is from another database (then without
    /// waiting, as that one may have gone much further than this).
    pub async fn user(&self, session: &Session) -> Option<User> {
        self.read_user(session).await.ok().flatten()
    }

    /// As [`Auth::user`], saying when the user couldn't be read (this node is too far behind).
    async fn read_user(&self, session: &Session) -> Result<Option<User>, Error> {
        let Some(id) = Self::session_user(session) else { return Ok(None) };
        let at = session.get(AT_KEY).and_then(|a| a.parse().ok()).unwrap_or(0);
        let freshness = if self.issued_elsewhere(id, session) { Freshness::Local } else { Freshness::AtLeast(at) };
        Ok(self.find(id, freshness).await?.filter(|u| accepts(u, session)))
    }

    pub(crate) fn csrf_valid(&self, token: &str) -> bool {
        haplak_view::csrf_valid(&self.secret, token)
    }
}

/// An `on_mount` for pages anyone may see: keeps the logged-in user, if there is one, for the
/// view and the layout to have from `ctx.get::<User>()`. They're as they were when the page
/// mounted: a new name shows on the next page. (Losing their access closes the page: see
/// [`Auth::start`].)
pub async fn load_user<S: HasAuth>(ctx: &mut LiveContext<S>) -> Result<(), Refusal> {
    // A node too far behind to be sure shows the user as it has them, if it does.
    let _ = keep_user(ctx).await;
    Ok(())
}

/// An `on_mount` for pages only a logged-in user may see: keeps the user, as [`load_user`]
/// does; without a session, or with one that has been ended, the page refuses, redirecting to
/// `/login`. An app's own check (for admins, say) calls it first, then looks at the user.
pub async fn require_user<S: HasAuth>(ctx: &mut LiveContext<S>) -> Result<(), Refusal> {
    // Not sent to log in by a node that can't tell who they are.
    keep_user(ctx).await.map_err(|_| Refusal::unavailable(msg!("auth-unavailable")))?;
    match ctx.get::<User>() {
        Some(_) => Ok(()),
        None => Err(Refusal::Redirect(paths::login())),
    }
}

/// An `on_mount` for pages only an admin may see: as [`require_user`]; then anyone who isn't an
/// admin is refused, and an admin who must log in with a code, but doesn't yet, is sent to set
/// that up ([`AuthConfig::admins_need_2fa`]). For a route that isn't a live page, see
/// [`Auth::check_admin`].
pub async fn require_admin<S: HasAuth>(ctx: &mut LiveContext<S>) -> Result<(), Refusal> {
    let me = page_user(ctx).await?;
    match ctx.state().auth().admits(Some(&me)) {
        Admits::Yes => Ok(()),
        Admits::Elsewhere(page) => Err(Refusal::Redirect(page)),
        Admits::No => Err(Refusal::Status(403, msg!("auth-forbidden"))),
    }
}

/// Whether someone may use what is for admins.
enum Admits {
    Yes,
    /// Not until they have been to this page.
    Elsewhere(String),
    No,
}

/// Keeps the session's user on the page, unless it has them already. An error: this node can't
/// say who they are.
async fn keep_user<S: HasAuth>(ctx: &mut LiveContext<S>) -> Result<(), Error> {
    if ctx.get::<User>().is_some() {
        return Ok(());
    }
    let auth = ctx.state().auth();
    let user = match auth.read_user(ctx.session()).await {
        Ok(user) => user,
        Err(e) => Some(auth.current(ctx.session()).ok_or(e)?),
    };
    if let Some(user) = user {
        ctx.put(user);
    }
    Ok(())
}

/// The user a page is for, whether or not the app's `on_mount` has kept them.
pub(crate) async fn page_user<S: HasAuth>(ctx: &mut LiveContext<S>) -> Result<User, Refusal> {
    require_user(ctx).await?;
    ctx.get::<User>().cloned().ok_or_else(|| Refusal::Redirect(paths::login()))
}

/// Who a session belongs to, for haplak-view's error reports and rate limits (`Live::who`):
/// the user's id (`42`), so logs name no one.
pub fn who(session: &Session) -> Option<String> {
    session.get(USER_KEY).cloned()
}
