//! The home page.

use crate::App;
use haplak::prelude::*;

#[derive(haplak::Template)]
#[template("home.heex")]
pub struct Home {}

#[haplak::async_trait]
impl LiveView<App> for Home {
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-home-title")));
        Ok(Home {})
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
