//! The about page: who runs the shop.

use crate::App;
use crate::core::paths;
use haplak::prelude::*;

// ANCHOR: about
#[derive(haplak::Template)]
#[template("about.heex")]
pub struct About {}

#[haplak::async_trait]
impl LiveView<App> for About {
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-about-title")));
        Ok(About {})
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
// ANCHOR_END: about
