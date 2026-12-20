//! The pages, as live views for any app state that holds an [`Auth`](crate::Auth) ([`HasAuth`]). An app
//! mounts them in its own live session (see [`crate::public_pages`]), so they get its layout.
//!
//! A WebSocket can't set cookies, so a form that logs someone in ends with a real form post,
//! as LiveView apps do: the live form checks what was typed, then sets
//! `phx-trigger-action`, and the browser posts the same form to the plain route (see
//! [`crate::web`]), which checks it again and does the work. Without JavaScript the form
//! posts straight there.
//!
//! - [`LoginLive`] (`/login`) and [`RegisterLive`] (`/register`), for anyone;
//! - [`AccountLive`] (`/account`), for a logged-in user: changing the username and the
//!   password, logging out everywhere, and (with email on) the email address, or the recovery
//!   address; and the links admins have made for them.

use crate::auth::{HasAuth, Login, LoginWith};
use crate::core::checks::{check_password, parse_email, parse_username};
use crate::core::paths;
use haplak_view::{Form, LiveContext, LiveView, Message, Params, Refusal, Rendered, Template, msg};

/// The account page's problems: there, "wrong" is the current password.
fn account_problem(code: &str) -> Option<Message> {
    match code {
        "wrong" => Some(msg!("auth-password-wrong")),
        _ => problem_message(code),
    }
}

/// The problem a failed plain post sends back (`?problem=wrong`), as a message.
pub(crate) fn problem_message(code: &str) -> Option<Message> {
    Some(match code {
        "wrong" => msg!("auth-login-wrong"),
        "locked" => msg!("auth-locked-out"),
        "taken" => msg!("auth-username-taken"),
        "expired" => msg!("auth-form-expired"),
        "closed" => msg!("auth-registration-closed"),
        "disabled" => msg!("auth-disabled"),
        "busy" => msg!("auth-signups-busy"),
        "forbidden" => msg!("auth-not-allowed"),
        "self" => msg!("auth-not-yourself"),
        "link" => msg!("auth-link-invalid"),
        "used" => msg!("auth-invite-used"),
        "email" => msg!("auth-email-invalid"),
        "in-use" => msg!("auth-email-in-use"),
        "changed" => msg!("auth-email-changed"),
        "elsewhere" => msg!("auth-recovery-elsewhere"),
        "identifier" => msg!("auth-identifier-needed"),
        "username" => msg!("auth-username-invalid", min = crate::core::checks::USERNAME_MIN, max = crate::core::checks::USERNAME_MAX),
        "code-locked" => msg!("auth-code-locked"),
        "code-unavailable" => msg!("auth-2fa-unavailable"),
        "invalid" | "unavailable" => msg!("auth-unavailable"),
        _ => return None,
    })
}

pub(crate) fn form_with_problem(params: &Params) -> Form {
    let mut form = Form::new();
    if let Some(m) = problem_message(params.value("problem")) {
        form.set_problem(m);
    }
    form
}

/// The login form's label for the identifier, for the mode.
fn identifier_label(mode: LoginWith) -> Message {
    match mode {
        LoginWith::Username => msg!("auth-field-username"),
        LoginWith::Email => msg!("auth-field-email"),
        LoginWith::Either => msg!("auth-field-who"),
    }
}

/// The login form's problem when the identifier or password is wrong, naming what the mode
/// asks for (so an app that logs in by address doesn't invite a bare name).
fn login_wrong(mode: LoginWith) -> Message {
    match mode {
        LoginWith::Username => msg!("auth-login-wrong"),
        LoginWith::Email => msg!("auth-login-wrong-email"),
        LoginWith::Either => msg!("auth-login-wrong-either"),
    }
}

#[derive(Template)]
#[template("login.heex")]
pub struct LoginLive {
    form: Form,
    trigger: bool,
    csrf: String,
    open_signup: bool,
    /// Email is on, so a reset link can be asked for.
    mail: bool,
    /// The identifier field's label.
    label: String,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for LoginLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-login")));
        let auth = ctx.state().auth();
        let (open_signup, mail) = (auth.signups_open(), auth.mail_enabled());
        let label = ctx.t(&identifier_label(auth.config.login_with));
        let mut form = form_with_problem(params);
        if params.value("problem") == "wrong" {
            form.set_problem(login_wrong(auth.config.login_with));
        }
        Ok(LoginLive { form, trigger: false, csrf: ctx.csrf_token().to_string(), open_signup, mail, label })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        self.form.update(params, event == "login");
        if event != "login" {
            return;
        }
        let client = ctx.client_addr().map(|a| a.ip());
        let (who, password) = (self.form.value("username").to_string(), self.form.value("password").to_string());
        match ctx.state().auth().attempt_login(client, &who, &password).await {
            // The plain post checks again, and sets the cookie (or asks for a code).
            Ok(Login::Ok(_)) | Ok(Login::NeedsCode(_)) => self.trigger = true,
            Ok(Login::Wrong) => self.form.set_problem(login_wrong(ctx.state().auth().config.login_with)),
            Ok(Login::LockedOut) => self.form.set_problem(msg!("auth-locked-out")),
            Ok(Login::Disabled) => self.form.set_problem(msg!("auth-disabled")),
            Ok(Login::CodeUnavailable) => self.form.set_problem(msg!("auth-2fa-unavailable")),
            Err(_) => self.form.set_problem(msg!("auth-unavailable")),
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// A new user's fields, as the mode asks for them (and a password, if `password`), field by
/// field; true if every one holds.
pub(crate) fn check_registration(form: &mut Form, mode: LoginWith, password: bool) -> bool {
    let (ask_name, ask_email) = mode.asks();
    let (name, email) = (form.value("username").trim().to_string(), form.value("email").trim().to_string());
    if ask_name && (!name.is_empty() || !ask_email)
        && let Err(m) = parse_username(&name)
    {
        form.set_error("username", m);
    }
    if ask_email && (!email.is_empty() || !ask_name)
        && let Err(m) = parse_email(&email)
    {
        form.set_error("email", m);
    }
    if ask_name && ask_email && name.is_empty() && email.is_empty() {
        form.set_error("username", msg!("auth-identifier-needed"));
    }
    if password {
        if let Err(m) = check_password(form.value("password")) {
            form.set_error("password", m);
        }
        if form.value("password") != form.value("confirm") {
            form.set_error("confirm", msg!("auth-passwords-differ"));
        }
    }
    !form.has_errors()
}

/// The rules, then (a hint as you type, on this node's copy) whether the username or
/// address is taken; true if the form may be posted.
pub(crate) async fn check_new_user<S: HasAuth>(form: &mut Form, ctx: &LiveContext<S>) -> bool {
    let auth = ctx.state().auth();
    if !check_registration(form, auth.config.login_with, true) {
        return false;
    }
    for (field, taken) in [("username", msg!("auth-username-taken")), ("email", msg!("auth-email-in-use"))] {
        let typed = form.value(field).trim().to_string();
        if !typed.is_empty() && auth.taken(&typed).await {
            form.set_error(field, taken);
            return false;
        }
    }
    true
}

#[derive(Template)]
#[template("register.heex")]
pub struct RegisterLive {
    form: Form,
    trigger: bool,
    csrf: String,
    open_signup: bool,
    /// What the mode asks for.
    ask_name: bool,
    ask_email: bool,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for RegisterLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-register")));
        let auth = ctx.state().auth();
        let open_signup = auth.signups_open();
        let (ask_name, ask_email) = auth.config.login_with.asks();
        Ok(RegisterLive { form: form_with_problem(params), trigger: false, csrf: ctx.csrf_token().to_string(), open_signup, ask_name, ask_email })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        let submit = event == "register";
        self.form.update(params, submit);
        // Registering is what decides; this is a hint as you type.
        if check_new_user(&mut self.form, ctx).await && submit {
            self.trigger = true;
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// A link an admin made for them, as the account page lists it.
pub struct LinkRow {
    key: usize,
    text: String,
}

#[derive(Template)]
#[template("account.heex")]
pub struct AccountLive {
    /// What to call them.
    name: String,
    username: Option<String>,
    /// The mode lets them change their username.
    may_rename: bool,
    /// What a plain post did (`?done=password`), to show.
    notice: Option<String>,
    form: Form,
    trigger: bool,
    csrf: String,
    /// Email is on.
    mail: bool,
    /// Their address may be removed (they log in otherwise).
    may_remove_email: bool,
    /// Their address, opened, and whether it is confirmed.
    email: Option<String>,
    email_confirmed: bool,
    /// Resets go to a recovery address, not the login address; theirs, and whether it is
    /// confirmed.
    recovery_on: bool,
    recovery: Option<String>,
    recovery_confirmed: bool,
    /// The links admins have made for them to choose a password, newest first.
    links: Vec<LinkRow>,
    /// Two-factor login is built in (the `totp` feature), and whether they have it.
    totp: bool,
    two_factor: bool,
    id: u64,
}

/// What to tell a user about a link an admin made for them: who made it, when, and whether
/// it was used.
pub fn link_text<S>(ctx: &LiveContext<S>, link: &crate::links::LinkMade) -> String {
    let when = link.made_at.map(|t| ctx.lang().time(t.into())).unwrap_or_default();
    let by = link.by.clone().unwrap_or_else(|| ctx.t(&msg!("auth-link-by-nobody")));
    let m = if link.used { msg!("auth-link-made-used", by = by.as_str(), when = when.as_str()) } else { msg!("auth-link-made-unused", by = by.as_str(), when = when.as_str()) };
    ctx.t(&m)
}

impl AccountLive {
    /// The new password's rules; true if they hold.
    fn check(&mut self) -> bool {
        if let Err(m) = check_password(self.form.value("password")) {
            self.form.set_error("password", m);
        }
        if self.form.value("password") != self.form.value("confirm") {
            self.form.set_error("confirm", msg!("auth-passwords-differ"));
        }
        !self.form.has_errors()
    }
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for AccountLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-account")));
        // `require_user` normally refused already; this page never shows without a user.
        let Some(user) = ctx.state().auth().user(ctx.session()).await else { return Err(Refusal::Redirect(paths::login())) };
        let mut form = Form::new();
        if let Some(m) = account_problem(params.value("problem")) {
            form.set_problem(m);
        }
        let notice = match params.value("done") {
            "password" => Some(msg!("auth-password-changed")),
            "username" => Some(msg!("auth-done-username")),
            "email-sent" => Some(msg!("auth-done-email-sent")),
            "email-removed" => Some(msg!("auth-done-email-removed")),
            "recovery-removed" => Some(msg!("auth-done-recovery-removed")),
            _ => None,
        };
        let auth = ctx.state().auth();
        let mode = auth.config.login_with;
        let recovery_on = auth.config.recovery_addresses;
        let recovery = if recovery_on { auth.recovery(user.id).await.ok().flatten() } else { None };
        let made = if auth.config.password_links { auth.links_made(user.id).await.unwrap_or_default() } else { Vec::new() };
        let links = made.iter().enumerate().map(|(key, l)| LinkRow { key, text: link_text(ctx, l) }).collect();
        Ok(AccountLive {
            recovery_on,
            recovery_confirmed: recovery.as_ref().is_some_and(|r| r.confirmed),
            recovery: recovery.map(|r| r.address),
            links,
            notice: notice.map(|m| ctx.t(&m)),
            mail: auth.mail_enabled() && !recovery_on,
            may_rename: mode != LoginWith::Email,
            may_remove_email: mode != LoginWith::Email && user.username.is_some(),
            name: user.name().to_string(),
            email: user.email.clone(),
            email_confirmed: user.email_confirmed,
            username: user.username.clone(),
            totp: cfg!(feature = "totp"),
            two_factor: auth.has_two_factor(user.id).await.unwrap_or(false),
            id: user.id,
            form,
            trigger: false,
            csrf: ctx.csrf_token().to_string(),
        })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        let submit = event == "change";
        self.form.update(params, submit);
        if !self.check() || !submit {
            return;
        }
        // The current password, checked as a login is (and counted towards the lockout); the
        // plain post checks it again and does the work.
        let client = ctx.client_addr().map(|a| a.ip());
        let current = self.form.value("current").to_string();
        match ctx.state().auth().check_password(client, self.id, &current).await {
            Ok(()) => self.trigger = true,
            Err(crate::Refused::Wrong) => self.form.set_error("current", msg!("auth-password-wrong")),
            Err(crate::Refused::LockedOut) => self.form.set_problem(msg!("auth-locked-out")),
            Err(_) => self.form.set_problem(msg!("auth-unavailable")),
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
