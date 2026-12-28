//! The admins' stock page: every product, the fewest in stock first, with
//! stock taking, and discontinuing a product (or bringing it back); kept up
//! to date as stock changes on any node.

use super::unavailable;
use crate::App;
use crate::pure::models::{Product, Stock};
use crate::pure::paths;
use crate::pure::stock::{self, LOW, fewest_first};
use haplak::db::{Database, Error};
use haplak::prelude::*;
use std::any::Any;
use std::sync::Arc;

#[derive(haplak::Template)]
#[template("stock.heex")]
pub struct StockPage {
    products: Vec<Stock>,
}

/// A letter to the page: some product has changed, or how many of one
/// baskets hold.
struct Changed;

#[haplak::async_trait]
impl LiveView<App> for StockPage {
    // ANCHOR: mount
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-stock-title")));
        let db = ctx.state().db.clone();
        if let Some(mailbox) = ctx.mailbox()
            && let Ok(watch) = db.watch::<Stock>(..)
        {
            watch.forward(move |_| mailbox.send(Changed).is_ok());
        }
        let products = listed(&db).await.map_err(unavailable)?;
        Ok(StockPage { products })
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
        let id: u64 = params.value("product").parse().unwrap_or(0);
        let db = ctx.state().db.clone();
        let changed = match event {
            "adjust" => {
                let by: i32 = params.value("by").parse().unwrap_or(0);
                adjust(&db, id, by).await
            }
            "discontinue" => discontinue(&db, id, true).await,
            "bring-back" => discontinue(&db, id, false).await,
            _ => return,
        };
        match changed {
            Ok(_) => {} // the watch redraws the page
            Err(Error::Refused(why)) => ctx.put_flash("error", why),
            Err(Error::BelowSum { .. }) => {
                let held = msg!("app-stock-held"); // <1>
                ctx.put_flash("error", held);
            }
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

/// Changes a product's stock by `by`: never below what baskets hold (the
/// database sees to that), and never above none while it's discontinued.
async fn adjust(db: &Arc<Database>, id: u64, by: i32) -> Result<(), Error> {
    db.write_async(move |tx| {
        let found = tx.get::<Product, _>(&id)?;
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
/// Discontinues a product, if the shop has none left; or brings it back.
async fn discontinue(
    db: &Arc<Database>,
    id: u64,
    discontinued: bool,
) -> Result<(), Error> {
    db.write_async(move |tx| {
        let found = tx.get::<Product, _>(&id)?;
        let Some(mut product) = found else {
            let missing = msg!("app-no-such-product");
            return Err(Error::Refused(missing));
        };
        if discontinued {
            stock::can_discontinue(product.stock) // <1>
                .map_err(Error::Refused)?;
        }
        product.discontinued = discontinued;
        tx.update(product)?; // <2>
        Ok(())
    })
    .await?;
    Ok(())
}
// ANCHOR_END: discontinue

/// Every product, the fewest in stock first, as this node has them.
async fn listed(db: &Arc<Database>) -> Result<Vec<Stock>, Error> {
    let mut products = db
        .read_async(Freshness::Local, |tx| tx.range::<Stock>(..))
        .await?;
    fewest_first(&mut products);
    Ok(products)
}
