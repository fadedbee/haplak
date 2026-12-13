//! The admins' stock page: every product, the fewest in stock first, with
//! stock taking, and discontinuing a product (or bringing it back); kept up
//! to date as stock changes on any node.

use super::unavailable;
use crate::App;
use crate::core::paths;
use crate::core::stock::{self, LOW, fewest_first};
use crate::models::{Basket, Product};
use haplak::db::{Database, Error};
use haplak::prelude::*;
use std::any::Any;
use std::sync::Arc;

#[derive(haplak::Template)]
#[template("stock.heex")]
pub struct Stock {
    products: Vec<Product>,
}

/// A letter to the page: some product has changed.
struct Changed;

#[haplak::async_trait]
impl LiveView<App> for Stock {
    // ANCHOR: mount
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-stock-title")));
        let db = ctx.state().db.clone();
        if let Some(mailbox) = ctx.mailbox()
            && let Ok(watch) = db.watch::<Product>(..)
        {
            watch.forward(move |_| mailbox.send(Changed).is_ok());
        }
        let products = listed(&db).await.map_err(unavailable)?;
        Ok(Stock { products })
    }
    // ANCHOR_END: mount

    async fn handle_info(
        &mut self,
        ctx: &mut LiveContext<App>,
        message: Box<dyn Any + Send>,
    ) {
        if message.is::<Changed>()
            && let Ok(products) = listed(&ctx.state().db).await
        {
            self.products = products;
        }
    }

    // ANCHOR: event
    async fn handle_event(
        &mut self,
        ctx: &mut LiveContext<App>,
        event: &str,
        params: &Params,
    ) {
        let code = params.value("code").to_string();
        let db = ctx.state().db.clone();
        let changed = match event {
            "adjust" => {
                let by: i32 = params.value("by").parse().unwrap_or(0);
                adjust(&db, code, by).await
            }
            "discontinue" => discontinue(&db, code, true).await,
            "bring-back" => discontinue(&db, code, false).await,
            _ => return,
        };
        match changed {
            Ok(_) => {} // the watch redraws the page
            Err(Error::Refused(why)) => ctx.put_flash("error", why),
            Err(_) => {
                let not_changed = msg!("app-not-changed");
                ctx.put_flash("error", not_changed);
            }
        }
    }
    // ANCHOR_END: event

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// Changes a product's stock by `by`: never below none, and never above
/// none while it's discontinued.
async fn adjust(
    db: &Arc<Database>,
    code: String,
    by: i32,
) -> Result<(), Error> {
    db.write_async(move |tx| {
        let found = tx.get::<Product, _>(&code)?;
        let Some(mut product) = found else {
            let missing = msg!("app-no-such-product");
            return Err(Error::Refused(missing));
        };
        if product.discontinued && by > 0 {
            let first = msg!("app-stock-bring-back-first");
            return Err(Error::Refused(first));
        }
        let stock = stock::adjusted(product.stock, by);
        let Some(stock) = stock else {
            let none_left = msg!("app-stock-below-none");
            return Err(Error::Refused(none_left));
        };
        product.stock = stock;
        tx.update(product)?;
        Ok(())
    })
    .await?;
    Ok(())
}

// ANCHOR: discontinue
/// Discontinues a product, if none is left anywhere; or brings it back.
async fn discontinue(
    db: &Arc<Database>,
    code: String,
    discontinued: bool,
) -> Result<(), Error> {
    db.write_async(move |tx| {
        let found = tx.get::<Product, _>(&code)?;
        let Some(mut product) = found else {
            let missing = msg!("app-no-such-product");
            return Err(Error::Refused(missing));
        };
        if discontinued {
            let held = tx.belonging_to::<Basket>(&product)?; // <1>
            stock::can_discontinue(product.stock, held.len()) // <2>
                .map_err(Error::Refused)?;
        }
        product.discontinued = discontinued;
        tx.update(product)?; // <3>
        Ok(())
    })
    .await?;
    Ok(())
}
// ANCHOR_END: discontinue

/// Every product, the fewest in stock first, as this node has them.
async fn listed(db: &Arc<Database>) -> Result<Vec<Product>, Error> {
    let mut products = db
        .read_async(Freshness::Local, |tx| tx.all::<Product>())
        .await?;
    fewest_first(&mut products);
    Ok(products)
}
