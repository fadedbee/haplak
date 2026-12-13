//! The models, kept in haplak-db like any other: the users, the cluster's settings (whether
//! sign-ups are open, and the sign-up budget), and the invitations used.

use haplak_db::Ref;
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
    pub password_hash: String,
    /// The registering node's clock when it registered, in ms since the Unix epoch (data
    /// the submitter chose, not something applying computes).
    pub registered_at_ms: u64,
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
    pub fn new(username: Option<&str>, display_name: &str, password_hash: String, registered_at_ms: u64) -> User {
        User {
            id: 0,
            username: username.map(str::to_string),
            display_name: display_name.into(),
            password_hash,
            registered_at_ms,
            session_generation: 0,
            admin: false,
            disabled: false,
            registered_by: None,
            email: None,
            email_confirmed: false,
        }
    }

    /// Whether a session issued under `generation` is still good, as far as this copy of
    /// the row knows. A session newer than the row (this node has not yet applied the change
    /// that issued it) is good.
    pub fn accepts(&self, generation: u64) -> bool {
        !self.disabled && generation >= self.session_generation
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
#[haplak_db::model(table_id = 65_003, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TwoFactor {
    /// The user's id.
    #[primary_key]
    pub user: u64,
    /// The same, as a checked reference: a user can't be removed while this names them
    /// (`crate::remove_user` removes both).
    pub account: Ref<User>,
    /// The shared secret, sealed (AES-256-GCM, under a key from the app's secret, with the
    /// user's id as associated data). Personal: left out of exports but backups.
    #[export(skip)]
    pub secret: String,
    /// False while enrolling, until the first correct code.
    pub confirmed: bool,
    /// The last time step a code was accepted for: a code for it, or an earlier one, is
    /// refused (so a code works once, on any node).
    pub last_step: u64,
    /// Wrong codes in a row, and the lock they cause (ms).
    pub failures: u32,
    pub locked_until_ms: u64,
    /// SHA-256 hashes (hex) of the unused recovery codes.
    #[export(skip)]
    pub recovery: Vec<String>,
    /// When it was turned on (confirmed), in ms.
    pub enabled_at_ms: u64,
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
    /// When the sign-ups so far are paid off (see [`crate::core::budget`]), in ms.
    pub signups_until_ms: u64,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: u64, name: &str) -> User {
        User { id, ..User::new(Some(name), "", String::new(), 0) }
    }

    #[test]
    fn a_session_is_good_until_its_generation_is_ended() {
        let mut u = user(1, "ann");
        assert!(u.accepts(0));
        u.session_generation = 1;
        assert!(!u.accepts(0), "ended");
        assert!(u.accepts(1));
        assert!(u.accepts(2), "issued by a change this copy has not seen yet");
        u.disabled = true;
        assert!(!u.accepts(1), "a disabled user has no sessions");
    }

    #[test]
    fn who_registered_whom_is_cleared_when_that_account_goes() {
        use haplak_db::{Model, OnDelete, RefDef};
        let cleared = |index: &str| [RefDef { index: index.into(), model: User::TABLE_ID, name: "User", on_delete: OnDelete::SetNull }];
        assert_eq!(User::references(), cleared("registered_by"));
        assert_eq!(InviteUsed::references(), cleared("user"));
        assert_eq!(TwoFactor::references(), [RefDef { index: "account".into(), model: User::TABLE_ID, name: "User", on_delete: OnDelete::Restrict }]);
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
        let mut e = User::new(None, "", String::new(), 0);
        e.email = Some("ann@example.com".into());
        assert_eq!(e.name(), "ann@example.com");
    }
}
