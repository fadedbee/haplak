//! Everything the shop sells, cheapest first.

use super::unavailable;
use crate::App;
use crate::pure::models::{Product, ProductIndex};
use crate::pure::paths;
use haplak::prelude::*;

// ANCHOR: products
#[derive(haplak::Template)]
#[template("product_list.heex")]
pub struct ProductList {
    products: Vec<Product>,
}

#[haplak::async_trait]
impl LiveView<App> for ProductList {
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-products-title")));
        let db = ctx.state().db.clone();
        let read = db.read_async(Freshness::Local, |tx| {
            // <1>
            tx.range_by(ProductIndex::price_pence, ..) // <2>
        });
        let products = read.await.map_err(unavailable)?; // <3>
        Ok(ProductList { products })
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
// ANCHOR_END: products
