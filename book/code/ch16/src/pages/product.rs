//! One product, found by its id, kept up to date as it changes on any
//! node.

use super::unavailable;
use crate::App;
use crate::admin::is_admin;
use crate::pure::models::Stock;
use crate::pure::paths;
use haplak::prelude::*;
use haplak::view::Message;

#[derive(haplak::Template)]
#[template("product.heex")]
pub struct ProductPage {
    /// The product, with how many of it baskets hold.
    product: Stock,
    /// Why the last "put in basket" failed, if it did.
    problem: Option<Message>,
    /// Whether the viewer is an admin, who may change the product.
    admin: bool,
}

#[haplak::async_trait]
impl LiveView<App> for ProductPage {
    // ANCHOR: mount
    async fn mount(
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) -> Result<Self, Refusal> {
        let id: u64 = params.value("id").parse().unwrap_or(0);
        ctx.watch::<Stock>(id..=id)?; // <1>
        let read = read(&ctx.state().db, id).await?; // <2>
        let Some(product) = read else {
            let missing = msg!("app-no-such-product");
            return Err(Refusal::not_found(missing));
        };
        ctx.set_title(product.name.clone());
        let problem = match params.value("problem") {
            "sold-out" => Some(msg!("app-sold-out")),
            "expired" => Some(msg!("app-form-expired")),
            "unavailable" => Some(msg!("app-not-changed")),
            _ => None,
        };
        let admin = is_admin(ctx.state(), ctx.session());
        Ok(ProductPage {
            product,
            problem,
            admin,
        })
    }
    // ANCHOR_END: mount

    // ANCHOR: refresh
    async fn refresh(&mut self, ctx: &mut LiveContext<App>) {
        let read = read(&ctx.state().db, self.product.id).await;
        if let Ok(Some(product)) = read {
            self.product = product;
        }
    }
    // ANCHOR_END: refresh

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}

// ANCHOR: read
/// The product with this id, and how many of it baskets hold, as this node
/// has them.
async fn read(
    db: &std::sync::Arc<haplak::db::Database>,
    id: u64,
) -> Result<Option<Stock>, Refusal> {
    let read =
        db.read_async(Freshness::Local, move |tx| tx.get::<Stock, _>(&id));
    read.await.map_err(unavailable)
}
// ANCHOR_END: read
