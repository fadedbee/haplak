//! The page where a customer asks to be forgotten.

use crate::App;
use crate::core::paths;
use haplak::prelude::*;

#[derive(haplak::Template)]
#[template("forget.heex")]
pub struct Forget {
    csrf: String,
    /// Why the last request was sent back, if it was.
    problem: Option<haplak::view::Message>,
}

#[haplak::async_trait]
impl LiveView<App> for Forget {
    async fn mount(
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-forget-title")));
        let problem = match params.value("problem") {
            "confirm" => Some(msg!("app-forget-confirm-wrong")),
            "admin" => Some(msg!("app-forget-admin")),
            "expired" => Some(msg!("app-form-expired")),
            "unavailable" => Some(msg!("app-not-changed")),
            _ => None,
        };
        let csrf = ctx.csrf_token().to_string();
        Ok(Forget { csrf, problem })
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
