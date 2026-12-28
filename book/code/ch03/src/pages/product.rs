//! One product, found by its id.

use super::unavailable;
use crate::App;
use crate::pure::models::Product;
use crate::pure::paths;
use haplak::prelude::*;

// ANCHOR: product
#[derive(haplak::Template)]
#[template("product.heex")]
pub struct ProductPage {
    product: Product,
}

#[haplak::async_trait]
impl LiveView<App> for ProductPage {
    async fn mount(
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) -> Result<Self, Refusal> {
        let id: u64 = params.value("id").parse().unwrap_or(0); // <1>
        let db = ctx.state().db.clone();
        let read = db.read_async(Freshness::Local, move |tx| {
            tx.get::<Product, _>(&id) // <2>
        });
        let Some(product) = read.await.map_err(unavailable)? else {
            let missing = msg!("app-no-such-product");
            return Err(Refusal::not_found(missing)); // <3>
        };
        ctx.set_title(product.name.clone());
        Ok(ProductPage { product })
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
// ANCHOR_END: product
