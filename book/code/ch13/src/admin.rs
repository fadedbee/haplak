//! Who may use the shop's own admin pages: its admins.

use crate::App;
use haplak::msg;
use haplak::view::{Refusal, Session};

// ANCHOR: require
/// An `on_mount` check for the admin pages: a visitor who isn't logged in
/// is sent to log in, and one who isn't an admin is refused.
pub fn require_admin(session: &Session, app: &App) -> Result<(), Refusal> {
    match app.auth.current(session) {
        None => Err(Refusal::Redirect(haplak::auth::paths::login())),
        Some(user) if user.admin => Ok(()),
        Some(_) => Err(Refusal::Status(403, msg!("app-admins-only"))),
    }
}
// ANCHOR_END: require

/// Whether the session's user is an admin, as this node knows them.
pub fn is_admin(app: &App, session: &Session) -> bool {
    app.auth.current(session).is_some_and(|user| user.admin)
}
