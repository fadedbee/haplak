//! Everything the shop sells, cheapest first, kept up to date as products
//! change on any node.

use super::unavailable;
use crate::App;
use crate::admin::is_admin;
use crate::core::paths;
use crate::models::{Product, ProductIndex};
use haplak::db::Database;
use haplak::prelude::*;
use std::any::Any;
use std::sync::Arc;

#[derive(haplak::Template)]
#[template("product_list.heex")]
pub struct ProductList {
    products: Vec<Product>,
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
            && let Ok(watch) = db.watch::<Product>(..)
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

/// Every product still sold, cheapest first, as this node has them.
async fn cheapest_first(
    db: &Arc<Database>,
) -> Result<Vec<Product>, haplak::db::Error> {
    let all = db.read_async(Freshness::Local, |tx| {
        tx.range_by(ProductIndex::price_pence, ..)
    });
    let mut products = all.await?;
    products.retain(|p| !p.discontinued);
    Ok(products)
}
