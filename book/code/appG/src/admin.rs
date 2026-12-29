//! Who the shop's admins are, for what its other pages show them.

use crate::App;
use haplak::view::Session;

/// Whether the session's user is an admin, as this node knows them.
pub fn is_admin(app: &App, session: &Session) -> bool {
    app.auth.current(session).is_some_and(|user| user.admin)
}
