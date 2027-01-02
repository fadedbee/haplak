//! Everything the shop sells, cheapest first, with how many are left to
//! buy, kept up to date as products and baskets change on any node.

use super::unavailable;
use crate::App;
use crate::admin::is_admin;
use crate::pure::models::{ProductIndex, Stock};
use crate::pure::paths;
use haplak::db::Database;
use haplak::prelude::*;
use std::sync::Arc;

#[derive(haplak::Template)]
#[template("product_list.heex")]
pub struct ProductList {
    products: Vec<Stock>,
    /// Whether the viewer is an admin, who may add products.
    admin: bool,
}

#[haplak::async_trait]
impl LiveView<App> for ProductList {
    // ANCHOR: products
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-products-title")));
        ctx.watch::<Stock>(..)?;
        let products = cheapest_first(&ctx.state().db).await;
        let products = products.map_err(unavailable)?;
        let admin = is_admin(ctx.state(), ctx.session());
        Ok(ProductList { products, admin })
    }

    async fn refresh(&mut self, ctx: &mut LiveContext<App>) {
        if let Ok(products) = cheapest_first(&ctx.state().db).await {
            self.products = products;
        }
    }
    // ANCHOR_END: products

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}

// ANCHOR: cheapest
/// Every product still sold, cheapest first, as this node has them.
async fn cheapest_first(
    db: &Arc<Database>,
) -> Result<Vec<Stock>, haplak::db::Error> {
    db.read_async(Freshness::Local, |tx| {
        let mut products = tx.range_by(ProductIndex::price_pence, ..)?;
        products.retain(|p| !p.discontinued);
        tx.view_each::<Stock>(products) // <1>
    })
    .await
}
// ANCHOR_END: cheapest
