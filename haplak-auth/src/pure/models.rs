//! The models, kept in haplak-db like any other: the users, the cluster's settings (whether
//! sign-ups are open, and the sign-up budget), the invitations used, two-factor logins and
//! their recovery codes, recovery addresses, and the one-time links admins made.
//!
//! Every field holds one value: a user's recovery codes are a table, not a list in a row.

use haplak_db::{AgreedTime, ClusterTime, Ref};
use serde::{Deserialize, Serialize};

/// A registered user, numbered by the database (a serial key): 1 is the first. Everything
/// that refers to a user (sessions, links, logs, other rows' `Ref<User>`) carries the id, so
/// a username can change, and needn't exist at all (see [`crate::LoginWith`]).
///
/// Model ids from 65 000 up are kept for haplak-db's companion crates.
///
/// Version 7 replaced the username key with the id; databases with older rows aren't
/// migrated (`Auth::start` refuses them: until 1.0.0, a new version may need a fresh data
/// directory).
#[haplak_db::model(table_id = 65_000, version = 7)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct User {
    #[primary_key(serial)]
    pub id: u64,
    /// Normalised: lower case, and never with an `@`, so a login can tell it from an
    /// address. Unique, and finds the user; none in an app that logs in by email.
    #[index(unique, optional)]
    pub username: Option<String>,
    /// As typed (trimmed); may be empty in an app that logs in by email.
    pub display_name: String,
    /// argon2id, in PHC string format.
    #[secret]
    pub password_hash: String,
    /// When they registered. Never changed: every session carries it, to say which
    /// registration its user id belongs to. (A `ClusterTime`, not an `AgreedTime`, as the
    /// session is made before the registration is read back.)
    pub registered_at: ClusterTime,
    /// Every session carries the generation it was issued under; ending every session
    /// ("log out everywhere", or a new password) moves this on, so older ones no longer
    /// count. A counter rather than a time, so no node's clock matters.
    pub session_generation: u64,
    /// May manage users and sign-ups (the first user is one).
    pub admin: bool,
    /// Can't log in, until enabled again.
    pub disabled: bool,
    /// Who registered them: none if they signed up (or are the first user); the inviter if
    /// they joined through an invitation (or were registered by an admin). None again if
    /// that account is removed.
    #[index(optional)]
    pub registered_by: Option<Ref<User>>,
    /// Their email address (in lower case), for password resets, or to log in with: unique,
    /// and finds the user. Personal data: left out of exports but backups.
    #[index(unique, optional)]
    #[export(skip)]
    pub email: Option<String>,
    /// They followed the link sent to it: only then does a reset go there (but in an app
    /// that logs in by email, see `Auth::forgot`).
    pub email_confirmed: bool,
}

impl User {
    /// A new user, registered by nobody, with no other rights, and no id yet (the
    /// registering transaction gives it one).
    pub fn new(username: Option<&str>, display_name: &str, password_hash: String, registered_at: ClusterTime) -> User {
        User {
            id: 0,
            username: username.map(str::to_string),
            display_name: display_name.into(),
            password_hash,
            registered_at,
            session_generation: 0,
            admin: false,
            disabled: false,
            registered_by: None,
            email: None,
            email_confirmed: false,
        }
    }

    /// Whether a session for this id is still good, as far as this copy of the row knows: one
    /// issued to the user who registered at `registered_at`, under `generation`. A session
    /// newer than the row (this node has not yet applied the change that issued it) is good.
    /// One with another registration time is someone else's, who had this id in a database
    /// since wiped, or restored from a backup older than they are.
    pub fn accepts(&self, registered_at: ClusterTime, generation: u64) -> bool {
        !self.disabled && registered_at == self.registered_at && generation >= self.session_generation
    }

    /// Whether a session for user `id`, who registered at `registered_at`, must have been issued
    /// from another database than this user's. Ids are given out in order, so within one
    /// database nobody with this user's id, or a later one, registered before them.
    pub fn rules_out(&self, id: u64, registered_at: ClusterTime) -> bool {
        self.id <= id && self.registered_at > registered_at
    }

    /// What to call them, on their own pages and to admins: their display name, else their
    /// username, else their address.
    pub fn name(&self) -> &str {
        if !self.display_name.is_empty() {
            return &self.display_name;
        }
        self.username.as_deref().or(self.email.as_deref()).unwrap_or("")
    }

    /// The tag of emails about them (`Mail::about`), which forgetting them clears:
    /// `user:42`.
    pub fn mail_tag(&self) -> String {
        mail_tag(self.id)
    }
}

/// The tag of emails about user `id` (see [`User::mail_tag`]).
pub fn mail_tag(id: u64) -> String {
    format!("user:{id}")
}

/// A user's two-factor login (authenticator codes), if they have one: always defined, so
/// every build can see that a user has it, and refuses them if it can't check codes.
///
/// Version 2 moved the recovery codes to [`RecoveryCode`]. A database with older rows is
/// refused as it opens, rather than opened without them.
#[haplak_db::model(table_id = 65_003, version = 2)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TwoFactor {
    /// Whose it is: a user can't be removed while this names them (`crate::remove_user`
    /// removes both).
    #[primary_key]
    pub account: Ref<User>,
    /// The shared secret, sealed (AES-256-GCM, under a key from the app's secret, with the
    /// user's id as associated data). Personal: left out of exports but backups.
    #[export(skip)]
    #[secret]
    pub secret: String,
    /// False while enrolling, until the first correct code.
    pub confirmed: bool,
    /// The last time step a code was accepted for: a code for it, or an earlier one, is
    /// refused (so a code works once, on any node).
    pub last_step: u64,
    /// Wrong codes in a row, and until when they lock it (`None`: they never have).
    pub failures: u32,
    pub locked_until: Option<ClusterTime>,
    /// When it was turned on (confirmed).
    pub enabled_at: Option<AgreedTime>,
}

/// An unused recovery code of a two-factor login: deleted as it's used, and with the login.
#[haplak_db::model(table_id = 65_006, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RecoveryCode {
    #[primary_key]
    #[reference(on_delete = "cascade")]
    pub two_factor: Ref<TwoFactor>,
    /// Which of the codes made together it is, from 1.
    #[primary_key]
    pub number: u32,
    /// Its SHA-256 (hex).
    #[export(skip)]
    #[secret]
    pub hash: String,
}

/// The cluster's settings for users: one row ([`SETTINGS_ID`]). Until an admin first changes
/// them, there is no row, and `AuthConfig::open_signup` says whether sign-ups are open.
#[haplak_db::model(table_id = 65_001, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AuthSettings {
    #[primary_key]
    pub id: u32,
    /// Whether anyone may register themselves at `/register`.
    pub open_signup: bool,
    /// When the sign-ups so far are paid off (see [`crate::pure::budget`]).
    pub signups_until: ClusterTime,
}

/// The settings row's key.
pub const SETTINGS_ID: u32 = 0;

/// An invitation that has been used (its nonce), so it registers one user only. The record
/// outlives the user (the invitation stays used), without naming them. Version 4 refers to
/// users by id.
#[haplak_db::model(table_id = 65_002, version = 4)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct InviteUsed {
    #[primary_key]
    pub nonce: String,
    /// Who registered with it: none once their account is removed.
    #[index(optional)]
    pub user: Option<Ref<User>>,
}

/// Where a user's reset links go, in an app with `AuthConfig::recovery_addresses`: an address
/// that isn't the one they log in with, so it may be shared (a family's, say), and finds no
/// one.
#[haplak_db::model(table_id = 65_004, version = 2)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Recovery {
    /// Whose it is (`crate::remove_user` removes both).
    #[primary_key]
    pub account: Ref<User>,
    /// In lower case. Personal data: left out of exports but backups.
    #[export(skip)]
    pub address: String,
    /// They followed the link sent to it: only then does a reset go there.
    pub confirmed: bool,
}

/// A one-time link an admin made, through which a user chooses a password
/// (`AuthConfig::password_links`): kept, so the user can see who made one, and when. (The
/// link itself isn't kept.)
#[haplak_db::model(table_id = 65_005, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PasswordLink {
    #[primary_key(serial)]
    pub id: u64,
    /// Whose password it sets. The links go with the user (`crate::remove_user`).
    pub account: Ref<User>,
    /// Who made it: none once their account is removed.
    pub by: Option<Ref<User>>,
    pub made_at: AgreedTime,
    /// When a password was chosen through it: it works once.
    pub used_at: Option<AgreedTime>,
    /// For a new user, who hadn't chosen a password yet.
    pub first: bool,
    /// The user has seen that it was made.
    pub seen: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> ClusterTime {
        ClusterTime::from_unix_ms(ms)
    }

    fn user(id: u64, name: &str) -> User {
        User { id, ..User::new(Some(name), "", String::new(), at(0)) }
    }

    #[test]
    fn a_session_is_good_until_its_generation_is_ended() {
        let mut u = user(1, "ann");
        assert!(u.accepts(at(0), 0));
        u.session_generation = 1;
        assert!(!u.accepts(at(0), 0), "ended");
        assert!(u.accepts(at(0), 1));
        assert!(u.accepts(at(0), 2), "issued by a change this copy has not seen yet");
        u.disabled = true;
        assert!(!u.accepts(at(0), 1), "a disabled user has no sessions");
    }

    #[test]
    fn a_session_is_only_good_for_the_registration_it_was_issued_to() {
        // Ann was user 2; the database was started afresh, and now Bob is.
        let ann = User { registered_at: at(1_000), ..user(2, "ann") };
        let bob = User { registered_at: at(2_000), ..user(2, "bob") };
        assert!(ann.accepts(at(1_000), 0) && bob.accepts(at(2_000), 0));
        assert!(!bob.accepts(at(1_000), 0), "Ann's session");
        assert!(!bob.accepts(at(1_000), 9), "whatever its generation");
    }

    #[test]
    fn an_earlier_user_who_registered_later_shows_a_session_is_from_another_database() {
        // The database was started afresh at 2 000: its first user registered then.
        let first = User { registered_at: at(2_000), ..user(1, "admin") };
        assert!(first.rules_out(8, at(1_000)), "user 8 of the old one");
        assert!(first.rules_out(1, at(1_000)), "its first user");
        assert!(!first.rules_out(1, at(2_000)) && !first.rules_out(8, at(3_000)), "users of this one");
        let later = User { registered_at: at(3_000), ..user(9, "ann") };
        assert!(!later.rules_out(8, at(2_500)), "someone registered before them, as they should have");
    }

    #[test]
    fn who_registered_whom_is_cleared_when_that_account_goes() {
        use haplak_db::{Model, OnDelete, RefDef};
        let cleared = |index: &str| [RefDef { index: index.into(), model: User::TABLE_ID, name: "User", on_delete: OnDelete::SetNull }];
        assert_eq!(User::references(), cleared("registered_by"));
        assert_eq!(InviteUsed::references(), cleared("user"));
        assert_eq!(TwoFactor::references(), [RefDef { index: "account".into(), model: User::TABLE_ID, name: "User", on_delete: OnDelete::Restrict }]);
        assert_eq!(RecoveryCode::references(), [RefDef { index: "two_factor".into(), model: TwoFactor::TABLE_ID, name: "TwoFactor", on_delete: OnDelete::Cascade }]);
        let ann = user(1, "ann");
        let mut u = user(2, "bob");
        u.registered_by = Some(Ref::of(&ann));
        assert!(u.clear_reference("registered_by") && u.registered_by.is_none());
        const { assert!(User::SERIAL) };
    }

    #[test]
    fn names_and_tags() {
        let mut u = user(42, "ann");
        assert_eq!((u.name(), u.mail_tag().as_str()), ("ann", "user:42"));
        u.display_name = "Ann Smith".into();
        assert_eq!(u.name(), "Ann Smith");
        let mut e = User::new(None, "", String::new(), at(0));
        e.email = Some("ann@example.com".into());
        assert_eq!(e.name(), "ann@example.com");
    }
}
