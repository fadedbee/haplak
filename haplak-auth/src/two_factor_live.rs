//! The pages for two-factor login (the `totp` feature):
//!
//! - [`LoginCodeLive`] (`/login/code`): the second step of logging in, for a login waiting
//!   for a code. Its form posts straight to the plain route, which checks the code: a live
//!   check would spend the code before the post could.
//! - [`TwoFactorLive`] (`/account/2fa`): turning it on (the password, then the QR code and a
//!   first code, then the recovery codes, shown once), and off, and new recovery codes.

use crate::auth::{HasAuth, Refused};
use crate::core::paths;
use crate::core::totp;
use crate::live::form_with_problem;
use crate::two_factor::qr_svg;
use haplak_view::{Form, LiveContext, LiveView, Message, Params, Refusal, Rendered, Safe, Template, msg};

#[derive(Template)]
#[template("login_code.heex")]
pub struct LoginCodeLive {
    csrf: String,
    form: Form,
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for LoginCodeLive {
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-title-code")));
        if ctx.state().auth().pending(ctx.session()).is_none() {
            return Err(Refusal::Redirect(paths::login()));
        }
        let mut form = form_with_problem(params);
        if params.value("problem") == "wrong" {
            form.set_problem(msg!("auth-code-wrong"));
        }
        Ok(LoginCodeLive { csrf: ctx.csrf_token().to_string(), form })
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

#[derive(Template)]
#[template("two_factor.heex")]
pub struct TwoFactorLive {
    /// They log in with codes now.
    on: bool,
    /// Their unused recovery codes.
    left: usize,
    /// Enrolling: the QR code, and the secret for typing in.
    qr: Option<Safe>,
    secret: Option<String>,
    /// Recovery codes just made, shown once.
    codes: Vec<String>,
    /// They must set it up before using admin pages.
    required: bool,
    problem: Option<String>,
    notice: Option<String>,
    form: Form,
}

impl TwoFactorLive {
    fn refused<S: HasAuth>(&mut self, ctx: &LiveContext<S>, r: Refused) {
        let m: Message = match r {
            Refused::Wrong => msg!("auth-2fa-wrong"),
            Refused::LockedOut => msg!("auth-locked-out"),
            Refused::Invalid(m) => m,
            Refused::NotAllowed => msg!("auth-not-allowed"),
            _ => msg!("auth-unavailable"),
        };
        self.problem = Some(ctx.t(&m));
    }
}

#[haplak_view::async_trait]
impl<S: HasAuth> LiveView<S> for TwoFactorLive {
    async fn mount(ctx: &mut LiveContext<S>, _params: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("auth-2fa-heading")));
        let auth = ctx.state().auth();
        let Some(me) = auth.user(ctx.session()).await else { return Err(Refusal::Redirect(paths::login())) };
        let row = auth.two_factor_of(me.id).filter(|t| t.confirmed);
        Ok(TwoFactorLive {
            on: row.is_some(),
            left: row.map_or(0, |t| t.recovery.len()),
            qr: None,
            secret: None,
            codes: Vec::new(),
            required: auth.needs_two_factor(&me),
            problem: None,
            notice: None,
            form: Form::new(),
        })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        self.form.update(params, false);
        let auth = ctx.state().auth();
        let Some(me) = auth.user(ctx.session()).await else { return };
        let client = ctx.client_addr().map(|a| a.ip());
        let (password, code) = (params.value("password").to_string(), params.value("code").to_string());
        let lang = ctx.lang().clone();
        self.problem = None;
        self.notice = None;
        match event {
            "begin" => match auth.begin_two_factor(client, &me, &password).await {
                Ok(secret) => {
                    self.qr = Some(Safe(qr_svg(&auth.two_factor_uri(&me, &secret))));
                    self.secret = Some(totp::base32(&secret));
                }
                Err(r) => self.refused(ctx, r),
            },
            "confirm" => match auth.confirm_two_factor(&me, &code, Some(&lang)).await {
                Ok(codes) => {
                    self.on = true;
                    self.left = codes.len();
                    self.codes = codes;
                    self.qr = None;
                    self.secret = None;
                    self.required = false;
                }
                Err(r) => self.refused(ctx, r),
            },
            "disable" => match auth.disable_two_factor(client, &me, &password, &code, Some(&lang)).await {
                Ok(()) => {
                    self.on = false;
                    self.left = 0;
                    self.codes.clear();
                    self.required = auth.needs_two_factor(&me);
                    self.notice = Some(ctx.t(&msg!("auth-2fa-turned-off")));
                }
                Err(r) => self.refused(ctx, r),
            },
            "recovery" => match auth.new_recovery_codes(client, &me, &password, &code).await {
                Ok(codes) => {
                    self.left = codes.len();
                    self.codes = codes;
                }
                Err(r) => self.refused(ctx, r),
            },
            _ => {}
        }
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
