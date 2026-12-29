//! Who may use the shop's own admin pages: its admins.

use crate::App;
use haplak::prelude::*;
use haplak::view::Session;

// ANCHOR: require
/// An `on_mount` check for the admin pages: a visitor who isn't logged in
/// is sent to log in, and one who isn't an admin is refused.
pub async fn require_admin(
    ctx: &mut LiveContext<App>,
) -> Result<(), Refusal> {
    haplak::auth::require_user(ctx).await?;
    match ctx.get::<User>() {
        Some(user) if user.admin => Ok(()),
        _ => Err(Refusal::Status(403, msg!("app-admins-only"))),
    }
}
// ANCHOR_END: require

/// Whether the session's user is an admin, as this node knows them.
pub fn is_admin(app: &App, session: &Session) -> bool {
    app.auth.current(session).is_some_and(|user| user.admin)
}
