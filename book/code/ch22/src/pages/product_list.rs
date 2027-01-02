//! Everything the shop sells, cheapest first: the first few, and more each
//! time the visitor asks, with how many are left to buy, kept up to date as
//! products and baskets change on any node.

use super::quick_view::QuickView;
use super::unavailable;
use crate::App;
use crate::admin::is_admin;
use crate::pure::components::ProductCard;
use crate::pure::models::{ProductIndex, Stock};
use crate::pure::pages::PAGE;
use crate::pure::paths;
use haplak::prelude::*;

/// The most products the page will show at once.
const MOST: usize = 200;

#[derive(haplak::Template)]
#[template("product_list.heex")]
pub struct ProductList {
    products: Vec<Stock>,
    /// How many the visitor has asked to see, and whether there are more.
    shown: usize,
    more: bool,
    /// Whether the viewer is an admin, who may add products.
    admin: bool,
}

#[haplak::async_trait]
impl LiveView<App> for ProductList {
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-products-title")));
        ctx.watch::<Stock>(..)?;
        let admin = is_admin(ctx.state(), ctx.session());
        Ok(ProductList {
            products: Vec::new(),
            shown: PAGE,
            more: false,
            admin,
        })
    }

    // ANCHOR: params
    async fn handle_params(
        &mut self,
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) {
        let asked = params.value("shown").parse().unwrap_or(PAGE); // <1>
        self.shown = asked.clamp(PAGE, MOST);
        self.refresh(ctx).await;
    }
    // ANCHOR_END: params

    // ANCHOR: reload
    /// Reads the first products, as many as the visitor has asked to see,
    /// and whether there are more.
    async fn refresh(&mut self, ctx: &mut LiveContext<App>) {
        let want = self.shown + 1;
        // ANCHOR: query
        let read = ctx.state().db.read_async(Freshness::Local, move |tx| {
            let rows = tx.first_n_by(ProductIndex::on_sale, .., want)?;
            tx.view_each::<Stock>(rows)
        });
        // ANCHOR_END: query
        if let Ok(mut rows) = read.await.map_err(unavailable) {
            self.more = rows.len() > self.shown;
            rows.truncate(self.shown);
            self.products = rows; // <1>
        }
    }

    // ANCHOR_END: reload

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}

impl ProductList {
    // ANCHOR: reload
    /// The address that shows a page more.
    fn more_path(&self) -> String {
        format!("{}?shown={}", paths::products(), self.shown + PAGE) // <2>
    }
    // ANCHOR_END: reload
}
