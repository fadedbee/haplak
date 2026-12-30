//! A quick look at a product, on the catalogue: a button that opens its
//! description, and a way to buy it, without leaving the page.

use crate::App;
use crate::pure::models::Stock;
use crate::pure::paths;
use haplak::prelude::*;

// ANCHOR: component
#[derive(haplak::Template)]
#[template("quick_view.heex")]
pub struct QuickView {
    product: Stock,
    /// Whether the visitor has opened it: nobody else's business.
    open: bool,
}

#[haplak::async_trait]
impl LiveComponent<App> for QuickView {
    type Assigns = Stock; // <1>

    async fn mount(_: &mut LiveContext<App>, product: Stock) -> Self {
        QuickView {
            product,
            open: false,
        }
    }

    async fn update(&mut self, _: &mut LiveContext<App>, product: Stock) {
        self.product = product; // <2>
    }

    async fn handle_event(
        &mut self,
        _: &mut LiveContext<App>,
        event: &str,
        _: &Params,
    ) {
        if event == "toggle" {
            self.open = !self.open; // <3>
        }
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}
// ANCHOR_END: component
