//! The pages for email (phase 4):
//!
//! - [`ForgotLive`] (`/forgot`): asking for a reset link, by username or address;
//! - [`ResetLive`] (`/reset?token=`): choosing a new password through one;
//! - [`ConfirmLive`] (`/confirm-email?token=`): confirming an address, with a button (a link
//!   that confirmed by itself would be followed by mail scanners too).
//!
//! The address itself is set and removed on the account page ([`crate::live::AccountLive`]).

use crate::auth::HasAuth;
use crate::core::checks::check_password;
use crate::core::paths;
use crate::live::{form_with_problem, problem_message};
use haplak_view::{Form, LiveContext, LiveView, Params, Refusal, Rendered, Template, msg};

#[derive(Template)]
#[template("forgot.heex")]
pub struct ForgotLive {
    /// Resets go to a recovery address.
    recovery: bool,
    csrf: String,
    sent: bool,
    form: Form,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for ForgotLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-forgot")));
        if !ctx.state().auth().mail_enabled() {
            return Err(Refusal::not_found(msg!("auth-forbidden")));
        }
        Ok(ForgotLive { recovery: ctx.state().auth().config.recovery_addresses, csrf: ctx.csrf_token().to_string(), sent: params.value("done") == "sent", form: form_with_problem(params) })
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

#[derive(Template)]
#[template("reset.heex")]
pub struct ResetLive {
    csrf: String,
    token: String,
    /// Why the link can't be used, if it can't.
    link_problem: Option<String>,
    /// A reset link can be asked for, if this one doesn't work.
    mail: bool,
    /// Whose password it is.
    who: String,
    form: Form,
    trigger: bool,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for ResetLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-reset")));
        let token = params.value("token").to_string();
        let auth = ctx.state().auth();
        let mail = auth.mail_enabled();
        let (who, link_problem) = match auth.check_reset(&token).await {
            Ok(u) => (u.email.clone().or(u.username.clone()).unwrap_or_default(), None),
            Err(m) => (String::new(), Some(ctx.t(&m))),
        };
        Ok(ResetLive { mail, who, csrf: ctx.csrf_token().to_string(), token, link_problem, form: form_with_problem(params), trigger: false })
    }

    async fn handle_event(&mut self, _ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        let submit = event == "reset";
        self.form.update(params, submit);
        if let Err(m) = check_password(self.form.value("password")) {
            self.form.set_error("password", m);
        }
        if self.form.value("password") != self.form.value("confirm") {
            self.form.set_error("confirm", msg!("auth-passwords-differ"));
        }
        if submit && !self.form.has_errors() {
            self.trigger = true;
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

#[derive(Template)]
#[template("confirm.heex")]
pub struct ConfirmLive {
    csrf: String,
    token: String,
    confirmed: bool,
    problem: Option<String>,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for ConfirmLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-confirm")));
        let problem = problem_message(params.value("problem")).map(|m| ctx.t(&m));
        Ok(ConfirmLive { csrf: ctx.csrf_token().to_string(), token: params.value("token").to_string(), confirmed: params.value("done") == "email-confirmed", problem })
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
