//! Everything the shop sells, cheapest first, kept up to date as products
//! change on any node.

use super::unavailable;
use crate::App;
use crate::pure::models::{Product, ProductIndex};
use crate::pure::paths;
use haplak::db::Database;
use haplak::prelude::*;
use std::sync::Arc;

#[derive(haplak::Template)]
#[template("product_list.heex")]
pub struct ProductList {
    products: Vec<Product>,
}

#[haplak::async_trait]
impl LiveView<App> for ProductList {
    // ANCHOR: products
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-products-title")));
        ctx.watch::<Product>(..)?;
        let products = cheapest_first(&ctx.state().db).await;
        let products = products.map_err(unavailable)?;
        Ok(ProductList { products })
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

/// Every product, cheapest first, as this node has them.
async fn cheapest_first(
    db: &Arc<Database>,
) -> Result<Vec<Product>, haplak::db::Error> {
    db.read_async(Freshness::Local, |tx| {
        tx.range_by(ProductIndex::price_pence, ..)
    })
    .await
}
