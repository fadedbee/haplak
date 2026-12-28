//! One product, found by its id, kept up to date as it changes on any
//! node; and stock taking.

use super::unavailable;
use crate::App;
use crate::pure::models::Product;
use crate::pure::{paths, stock};
use haplak::db::Error;
use haplak::prelude::*;
use std::any::Any;

#[derive(haplak::Template)]
#[template("product.heex")]
pub struct ProductPage {
    product: Product,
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
        let watch = db.watch::<Product>(id..=id); // <2>
        if let (Some(mailbox), Ok(watch)) = (mailbox, watch) {
            watch.forward(move |_| mailbox.send(Changed).is_ok()); // <3>
        }
        let Some(product) = read(&db, id).await? else {
            let missing = msg!("app-no-such-product");
            return Err(Refusal::not_found(missing));
        };
        ctx.set_title(product.name.clone());
        Ok(ProductPage { product })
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

    // ANCHOR: event
    async fn handle_event(
        &mut self,
        ctx: &mut LiveContext<App>,
        event: &str,
        params: &Params,
    ) {
        if event != "adjust" {
            return;
        }
        let by: i32 = params.value("by").parse().unwrap_or(0);
        let id = self.product.id;
        let db = ctx.state().db.clone();
        let changed = db
            .write_async(move |tx| {
                let found = tx.get::<Product, _>(&id)?;
                let Some(mut product) = found else {
                    let missing = msg!("app-no-such-product");
                    return Err(Error::Refused(missing));
                };
                let stock = stock::adjusted(product.stock, by);
                let Some(stock) = stock else {
                    let none_left = msg!("app-stock-below-none");
                    return Err(Error::Refused(none_left)); // <1>
                };
                product.stock = stock;
                tx.update(product)?; // <2>
                Ok(stock)
            })
            .await;
        match changed {
            Ok(committed) => self.product.stock = committed.value,
            Err(Error::Refused(why)) => ctx.put_flash("error", why), // <3>
            Err(_) => {
                let not_changed = msg!("app-not-changed");
                ctx.put_flash("error", not_changed); // <4>
            }
        }
    }
    // ANCHOR_END: event

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// The product with this id, as this node has it.
async fn read(
    db: &std::sync::Arc<haplak::db::Database>,
    id: u64,
) -> Result<Option<Product>, Refusal> {
    let read = db
        .read_async(Freshness::Local, move |tx| tx.get::<Product, _>(&id));
    read.await.map_err(unavailable)
}
