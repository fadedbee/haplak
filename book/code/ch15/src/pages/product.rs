//! One product, found by its id, kept up to date as it changes on any
//! node.

use super::unavailable;
use crate::App;
use crate::admin::is_admin;
use crate::pure::models::Stock;
use crate::pure::paths;
use haplak::prelude::*;
use haplak::view::Message;
use std::any::Any;

#[derive(haplak::Template)]
#[template("product.heex")]
pub struct ProductPage {
    /// The product, with how many of it baskets hold.
    product: Stock,
    /// For the plain "put in basket" form: its token against forgery.
    csrf: String,
    /// Why the last "put in basket" failed, if it did.
    problem: Option<Message>,
    /// Whether the viewer is an admin, who may change the product.
    admin: bool,
}

/// A letter to the page: its product has changed.
struct Changed;

#[haplak::async_trait]
impl LiveView<App> for ProductPage {
    // ANCHOR: mount
    async fn mount(
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) -> Result<Self, Refusal> {
        let id: u64 = params.value("id").parse().unwrap_or(0);
        let db = ctx.state().db.clone();
        let mailbox = ctx.mailbox(); // <1>
        let watch = db.watch::<Stock>(id..=id); // <2>
        if let (Some(mailbox), Ok(watch)) = (mailbox, watch) {
            watch.forward(move |_| mailbox.send(Changed).is_ok()); // <3>
        }
        let Some(product) = read(&db, id).await? else {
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
        let csrf = ctx.csrf_token().to_string();
        let admin = is_admin(ctx.state(), ctx.session());
        Ok(ProductPage {
            product,
            csrf,
            problem,
            admin,
        })
    }
    // ANCHOR_END: mount

    // ANCHOR: info
    async fn handle_info(
        &mut self,
        ctx: &mut LiveContext<App>,
        message: Box<dyn Any + Send>,
    ) {
        if message.is::<Changed>() {
            let db = ctx.state().db.clone();
            let id = self.product.id;
            if let Ok(Some(product)) = read(&db, id).await {
                self.product = product;
            }
        }
    }
    // ANCHOR_END: info

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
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
