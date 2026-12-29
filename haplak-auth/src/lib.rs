//! haplak-auth: users for apps built on haplak-db and haplak-view: registering, logging in
//! and out, pages only a logged-in user may see, an account page, managing users and
//! sign-ups, invitations, email addresses and password resets, and (with the `totp`
//! feature) two-factor login. Users are ordinary haplak-db rows, numbered by the database,
//! so a login made on one node works on every node, and a username can change (or, with
//! [`LoginWith::Email`], not exist).
//!
//! ```ignore
//! // The models: haplak-auth's `User` beside the app's own.
//! let models = haplak_auth::models(Models::new())?.define::<MyModel>()?;
//! let db = Arc::new(Database::open(node, models, db_config)?);
//!
//! // The messages: haplak-auth's catalogue beside haplak-view's and the app's.
//! let i18n = I18n::new(&[haplak_view::CATALOGUE, haplak_auth::CATALOGUE, CATALOGUE], "en-GB")?;
//!
//! // An `Auth` in the app's state, the pages, the routes.
//! let sessions = SessionCookie::new(&secret, "session");
//! let app = Arc::new(App { auth: Auth::new(db, sessions.clone(), &secret, AuthConfig::default()) });
//! let live = Live::new(app.clone(), &secret).session_cookie(sessions).who(haplak_auth::who);
//! let public = haplak_auth::public_pages(LiveSession::new("public").on_mount(haplak_auth::load_user).layout(chrome));
//! let users = haplak_auth::user_pages(LiveSession::new("users").on_mount(haplak_auth::require_user).layout(chrome));
//! let routes = haplak_auth::web::router(app.clone(), &live);
//! let router = live.live_session(public).live_session(users).router_with(routes);
//!
//! // On every node, once it's serving (haplak's `App` does it).
//! app.auth.start().await?;
//! ```
//!
//! [`load_user`] and [`require_user`] keep the user on the page, so that its view and layout have
//! them from `ctx.get::<User>()`. When a user's sessions end, or they stop being an admin, their
//! open pages close, on every node ([`Auth::start`]).

pub mod admin;
pub mod admin_live;
pub mod auth;
pub mod pure;
pub mod email;
pub mod email_live;
pub mod hash;
mod journal;
pub mod links;
pub mod live;
mod notice;
mod open_pages;
pub mod recovery;
#[cfg(feature = "totp")]
pub mod two_factor;
#[cfg(feature = "totp")]
pub mod two_factor_live;
pub mod web;

pub use crate::auth::{AT_KEY, Auth, AuthConfig, GEN_KEY, HasAuth, Login, LoginWith, PENDING_AT_KEY, PENDING_KEY, REGISTERED_KEY, Refused, Registration, USER_KEY, load_user, remove_user, require_admin, require_user, who};
pub use crate::admin::{Updated, UserAction};
pub use crate::pure::budget::Budget;
pub use crate::pure::models::{AuthSettings, InviteUsed, PasswordLink, Recovery, RecoveryCode, TwoFactor, User, UserIndex, mail_tag};
pub use crate::pure::paths;
use haplak_view::{Catalogue, LiveSession};

/// haplak-auth's messages (keys `auth-*`), for the app's `I18n`.
pub const CATALOGUE: Catalogue = haplak_view::catalogue!();

/// haplak-auth's models (`User`, `AuthSettings`, `InviteUsed`, `TwoFactor`, `RecoveryCode`,
/// `Recovery`, `PasswordLink`, and haplak-mail's outbox), added to the app's.
pub fn models(models: haplak_db::Models) -> Result<haplak_db::Models, haplak_db::Error> {
    // (`Auth::start` migrates the invitations.)
    let models = haplak_mail::models(models)?.define::<User>()?.define::<AuthSettings>()?.define::<InviteUsed>()?.define::<TwoFactor>()?.define::<RecoveryCode>()?.define::<Recovery>()?.define::<PasswordLink>()?;
    Ok(models.reads_older::<InviteUsed>())
}

/// For an app's tests: the code an authenticator app would show now, for a secret as the
/// two-factor page shows it (base32).
pub mod testing {
    /// The current code, or `None` if `secret` isn't base32.
    pub fn current_code(secret: &str) -> Option<String> {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        Some(crate::pure::totp::code(&crate::pure::totp::from_base32(secret)?, crate::pure::totp::step(secs)))
    }
}

/// The pages anyone may see, added to one of the app's live sessions (so they get its
/// layout): `/login`, `/register`, `/join`, (with email on) `/forgot`, `/reset` and
/// `/confirm-email`, and (with the `totp` feature) `/login/code`.
pub fn public_pages<S: HasAuth>(session: LiveSession<S>) -> LiveSession<S> {
    #[cfg(feature = "totp")]
    let session = session.live::<two_factor_live::LoginCodeLive>(paths::LOGIN_CODE);
    session
        .live::<live::LoginLive>(paths::LOGIN)
        .live::<live::RegisterLive>(paths::REGISTER)
        .live::<admin_live::JoinLive>(paths::JOIN)
        .live::<email_live::ForgotLive>(paths::FORGOT)
        .live::<email_live::ResetLive>(paths::RESET)
        .live::<email_live::ConfirmLive>(paths::CONFIRM_EMAIL)
}

/// The pages only a logged-in user may see, added to one of the app's live sessions that
/// has [`require_user`] as its `on_mount`: `/account`, `/invite` (for whoever may add people),
/// `/users` (for admins), and (with the `totp` feature) `/account/2fa`.
pub fn user_pages<S: HasAuth>(session: LiveSession<S>) -> LiveSession<S> {
    #[cfg(feature = "totp")]
    let session = session.live::<two_factor_live::TwoFactorLive>(paths::TWO_FACTOR);
    session.live::<live::AccountLive>(paths::ACCOUNT).live::<admin_live::InviteLive>(paths::INVITE).live::<admin_live::UsersLive>(paths::USERS)
}
