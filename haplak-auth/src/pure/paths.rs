//! haplak-auth's routes, named: each gives a constant with its pattern (for the router)
//! and a function building its path (for links and redirects), so a renamed route is a
//! build error. Apps link to them as `haplak_auth::paths::login()`.

haplak_view::routes! {
    /// Logging in: the page, and where its form posts.
    login = "/login",
    /// Registering: the page, and where its form posts.
    register = "/register",
    /// Logging in, second step: a code from an authenticator app (or a recovery code).
    login_code = "/login/code",
    /// Logging out (posted).
    logout = "/logout",
    /// The account page: changing the password, and logging out everywhere.
    account = "/account",
    /// Changing the username (posted, from the account page).
    account_username = "/account/username",
    /// Two-factor login: turning it on or off, and recovery codes.
    two_factor = "/account/2fa",
    /// Changing the password (posted, from the account page).
    account_password = "/account/password",
    /// Ending every session of the user, this one included (posted).
    logout_everywhere = "/account/logout-everywhere",
    /// Managing users and sign-ups (admins only).
    users = "/users",
    /// Opening or closing sign-ups (posted).
    users_signups = "/users/signups",
    /// Disabling, enabling, promoting or demoting a user (posted).
    users_update = "/users/update",
    /// Registering someone else (posted, from the invite page).
    users_register = "/users/register",
    /// Adding people: making an invitation link, or registering someone.
    invite = "/invite",
    /// Registering through an invitation link: the page, and where its form posts.
    join = "/join",
    /// Setting the email address (posted, from the account page).
    account_email = "/account/email",
    /// Removing the email address (posted).
    account_email_remove = "/account/email/remove",
    /// Setting the recovery address (posted, from the account page).
    account_recovery = "/account/recovery",
    /// Removing the recovery address (posted).
    account_recovery_remove = "/account/recovery/remove",
    /// The user has read about a link an admin made to their account (posted).
    links_seen = "/account/links-seen",
    /// Confirming an address, from the link sent to it: the page, and where it posts.
    confirm_email = "/confirm-email",
    /// Asking for a reset link: the page, and where its form posts.
    forgot = "/forgot",
    /// Choosing a new password through a reset link: the page, and where its form posts.
    reset = "/reset",
}
