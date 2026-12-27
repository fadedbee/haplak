//! The home page: a welcome, and the brewing guide.

use crate::App;
use crate::core::brewing::Tea;
use crate::core::paths;
use haplak::prelude::*;
use haplak::view::Message;

// ANCHOR: home
/// The home page, and the tea its visitor chose (if they have).
#[derive(haplak::Template)]
#[template("home.heex")]
pub struct Home {
    chosen: Option<Tea>,
}

#[haplak::async_trait]
impl LiveView<App> for Home {
    // ANCHOR: mount
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-home-title"))); // <1>
        Ok(Home { chosen: None }) // <2>
    }
    // ANCHOR_END: mount

    // ANCHOR: event
    async fn handle_event(
        &mut self,
        _: &mut LiveContext<App>,
        event: &str, // <1>
        params: &Params,
    ) {
        if event == "choose" {
            self.chosen = Tea::from_name(params.value("tea")); // <2>
        }
    }
    // ANCHOR_END: event

    // ANCHOR: render
    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
    // ANCHOR_END: render
}

impl Home {
    // ANCHOR: advice
    /// How to brew the chosen tea, for the template.
    fn advice(&self) -> Option<Message> {
        let tea = self.chosen?;
        let (celsius, minutes) = tea.brew();
        Some(msg!(
            "app-brew",
            tea = tea.label(),
            celsius = celsius,
            minutes = minutes
        ))
    }
    // ANCHOR_END: advice
}
// ANCHOR_END: home
