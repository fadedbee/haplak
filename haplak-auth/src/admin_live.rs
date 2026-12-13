//! The pages for adding people and managing users (phase 3):
//!
//! - [`UsersLive`] (`/users`, admins only): opening and closing registration, and every
//!   user, with buttons to disable, enable, promote or demote them, remove their second
//!   factor, or give them a new password (shown here, once);
//! - [`InviteLive`] (`/invite`, for whoever may add people): making an invitation link, and
//!   registering someone;
//! - [`JoinLive`] (`/join?token=`, for anyone with a link): registering through it.
//!
//! As elsewhere, the plain posts do the work (see [`crate::web`]); the pages show, and the
//! forms that register check as you type.

use crate::admin::UserAction;
use crate::auth::HasAuth;
use crate::core::paths;
use crate::live::{check_new_user, form_with_problem, problem_message};
use haplak_view::{Form, LiveContext, LiveView, Params, Refusal, Rendered, Template, msg};

/// What a successful post sends back (`?done=registered`), as text to show.
fn notice<S: HasAuth>(ctx: &LiveContext<S>, params: &Params) -> Option<String> {
    let m = match params.value("done") {
        "signups-opened" => msg!("auth-done-signups-opened"),
        "signups-closed" => msg!("auth-done-signups-closed"),
        "updated" => msg!("auth-done-updated"),
        "registered" => msg!("auth-done-registered"),
        _ => return None,
    };
    Some(ctx.t(&m))
}

/// One user, as the users page lists them.
pub struct Row {
    pub id: u64,
    /// What to call them (see `User::name`).
    pub name: String,
    pub admin: bool,
    pub disabled: bool,
    /// They log in with a code too.
    pub two_factor: bool,
    /// Who registered them, by name.
    pub registered_by: Option<String>,
    /// The admin looking: no buttons for their own account.
    pub me: bool,
}

#[derive(Template)]
#[template("users.heex")]
pub struct UsersLive {
    csrf: String,
    open_signup: bool,
    notice: Option<String>,
    problem: Option<String>,
    /// A new password just given to a user, to read out once.
    shown: Option<String>,
    rows: Vec<Row>,
}

/// The users page's rows, as this node knows them, for admin `me`.
fn rows<S: HasAuth>(ctx: &LiveContext<S>, me: u64) -> Result<Vec<Row>, Refusal> {
    let auth = ctx.state().auth();
    let users = auth.users().map_err(|_| Refusal::Status(503, msg!("auth-unavailable")))?;
    let with_codes = auth.two_factor_users().unwrap_or_default();
    let name_of = |id: u64| users.iter().find(|u| u.id == id).map(|u| u.name().to_string()).unwrap_or_else(|| format!("#{id}"));
    Ok(users
        .iter()
        .map(|u| Row {
            id: u.id,
            name: u.name().to_string(),
            admin: u.admin,
            disabled: u.disabled,
            two_factor: with_codes.contains(&u.id),
            registered_by: u.registered_by.as_ref().map(|r| name_of(*r.key())),
            me: u.id == me,
        })
        .collect())
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for UsersLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-users")));
        let auth = ctx.state().auth();
        let Some(me) = auth.user(ctx.session()).await else { return Err(Refusal::Redirect(paths::login())) };
        if !me.admin {
            return Err(Refusal::Status(403, msg!("auth-forbidden")));
        }
        if auth.needs_two_factor(&me) {
            return Err(Refusal::Redirect(paths::two_factor()));
        }
        Ok(UsersLive {
            csrf: ctx.csrf_token().to_string(),
            open_signup: auth.signups_open(),
            notice: notice(ctx, params),
            problem: problem_message(params.value("problem")).map(|m| ctx.t(&m)),
            shown: None,
            rows: rows(ctx, me.id)?,
        })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        if event != "new-password" {
            return;
        }
        let auth = ctx.state().auth();
        let (Some(me), Ok(id)) = (auth.user(ctx.session()).await, params.value("user").parse::<u64>()) else { return };
        if auth.needs_two_factor(&me) {
            return;
        }
        match auth.update_user(&me, id, UserAction::NewPassword, None).await {
            Ok(c) => {
                let password = c.value.password.unwrap_or_default();
                self.shown = Some(ctx.t(&msg!("auth-new-password-shown", name = c.value.user.name(), password = password.as_str())));
                self.problem = None;
            }
            Err(r) => self.problem = Some(ctx.t(&problem_message(match r {
                crate::Refused::Invalid(m) if m.key == "auth-not-yourself" => "self",
                crate::Refused::NotAllowed => "forbidden",
                _ => "unavailable",
            }).expect("a known problem"))),
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

#[derive(Template)]
#[template("invite.heex")]
pub struct InviteLive {
    csrf: String,
    may_invite: bool,
    may_register: bool,
    ask_name: bool,
    ask_email: bool,
    /// A link just made (`?make=1`).
    link: Option<String>,
    notice: Option<String>,
    form: Form,
    trigger: bool,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for InviteLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-invite")));
        let auth = ctx.state().auth();
        let Some(me) = auth.user(ctx.session()).await else { return Err(Refusal::Redirect(paths::login())) };
        let (may_invite, may_register) = (auth.may_invite(&me), auth.may_register_others(&me));
        if !may_invite && !may_register {
            return Err(Refusal::Status(403, msg!("auth-forbidden")));
        }
        if auth.needs_two_factor(&me) {
            return Err(Refusal::Redirect(paths::two_factor()));
        }
        let link = if params.value("make") == "1" { auth.invite_link(&me, &auth.base_url(ctx.host())).ok() } else { None };
        let (ask_name, ask_email) = auth.config.login_with.asks();
        Ok(InviteLive {
            csrf: ctx.csrf_token().to_string(),
            may_invite,
            may_register,
            ask_name,
            ask_email,
            link,
            notice: notice(ctx, params),
            form: form_with_problem(params),
            trigger: false,
        })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        let submit = event == "register";
        self.form.update(params, submit);
        if check_new_user(&mut self.form, ctx).await && submit {
            self.trigger = true;
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

#[derive(Template)]
#[template("join.heex")]
pub struct JoinLive {
    csrf: String,
    token: String,
    ask_name: bool,
    ask_email: bool,
    /// Who invited, if the link is good.
    inviter: Option<String>,
    /// Why the link can't be used, if it can't.
    link_problem: Option<String>,
    form: Form,
    trigger: bool,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for JoinLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-join")));
        let token = params.value("token").to_string();
        let auth = ctx.state().auth();
        let (inviter, link_problem) = match auth.check_invite(&token).await {
            Ok((u, _)) => (Some(u.name().to_string()), None),
            Err(m) => (None, Some(ctx.t(&m))),
        };
        let (ask_name, ask_email) = auth.config.login_with.asks();
        Ok(JoinLive { csrf: ctx.csrf_token().to_string(), token, ask_name, ask_email, inviter, link_problem, form: form_with_problem(params), trigger: false })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        let submit = event == "join";
        self.form.update(params, submit);
        if check_new_user(&mut self.form, ctx).await && submit {
            self.trigger = true;
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
