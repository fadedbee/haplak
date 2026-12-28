//! Everything the shop sells, cheapest first, with how many are left to
//! buy, kept up to date as products and baskets change on any node.

use super::unavailable;
use crate::App;
use crate::admin::is_admin;
use crate::pure::models::{ProductIndex, Stock};
use crate::pure::paths;
use haplak::db::Database;
use haplak::prelude::*;
use std::any::Any;
use std::sync::Arc;

#[derive(haplak::Template)]
#[template("product_list.heex")]
pub struct ProductList {
    products: Vec<Stock>,
    /// Whether the viewer is an admin, who may add products.
    admin: bool,
}

/// A letter to the page: some product has changed.
struct Changed;

#[haplak::async_trait]
impl LiveView<App> for ProductList {
    // ANCHOR: products
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-products-title")));
        let db = ctx.state().db.clone();
        if let Some(mailbox) = ctx.mailbox()
            && let Ok(watch) = db.watch::<Stock>(..)
        {
            watch.forward(move |_| mailbox.send(Changed).is_ok());
        }
        let products = cheapest_first(&db).await.map_err(unavailable)?;
        let admin = is_admin(ctx.state(), ctx.session());
        Ok(ProductList { products, admin })
    }

    async fn handle_info(
        &mut self,
        ctx: &mut LiveContext<App>,
        message: Box<dyn Any + Send>,
    ) {
        if message.is::<Changed>()
            && let Ok(products) = cheapest_first(&ctx.state().db).await
        {
            self.products = products;
        }
    }
    // ANCHOR_END: products

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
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
        tx.views::<Stock>(products) // <1>
    })
    .await
}
// ANCHOR_END: cheapest
