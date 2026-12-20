//! The admins' stock page: every product, the fewest in stock first, with
//! how many have been sold, stock taking, and discontinuing a product (or
//! bringing it back); kept up to date as stock changes, and orders are
//! placed, on any node.

use super::unavailable;
use crate::App;
use crate::core::paths;
use crate::core::stock::{self, fewest_first};
use crate::models::{Basket, Order, OrderSum, Product, ProductIndex};
use haplak::db::{Database, Date, Error, Tx};
use haplak::prelude::*;
use haplak::view::Money;
use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

#[derive(haplak::Template)]
#[template("stock.heex")]
pub struct Stock {
    /// Every product, with how many of it have been sold.
    products: Vec<(Product, u32)>,
    /// Each day's takings, in pence, over the last week: only days with
    /// orders.
    takings: Vec<(Date, u128)>,
    /// Few enough to mark (the shop's `low_stock` setting).
    low: u32,
}

/// A letter to the page: some product, or order, has changed.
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
            && let Ok(products) = db.watch::<Product>(..)
            && let Ok(orders) = db.watch::<Order>(..)
        {
            let to_orders = mailbox.clone();
            products.forward(move |_| mailbox.send(Changed).is_ok());
            orders.forward(move |_| to_orders.send(Changed).is_ok());
        }
        let products = listed(&db).await.map_err(unavailable)?;
        let takings = last_week(&db).await.map_err(unavailable)?;
        let low = ctx.state().settings.low_stock;
        Ok(Stock { products, takings, low })
    }
    // ANCHOR_END: mount

    async fn handle_info(
        &mut self,
        ctx: &mut LiveContext<App>,
        message: Box<dyn Any + Send>,
    ) {
        if message.is::<Changed>()
            && let Ok(products) = listed(&ctx.state().db).await
            && let Ok(takings) = last_week(&ctx.state().db).await
        {
            self.products = products;
            self.takings = takings;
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
/// Discontinues a product, if none is left anywhere; or brings it back.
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
            let held = tx.belonging_to::<Basket>(&product)?; // <1>
            stock::can_discontinue(product.stock, held.len()) // <2>
                .map_err(Error::Refused)?;
        }
        let old = product.clone();
        product.discontinued = discontinued;
        tx.update(product.clone())?; // <3>
        crate::search::reindex(tx, &old, &product)
    })
    .await?;
    Ok(())
}
// ANCHOR_END: discontinue

/// Every product, the fewest in stock first, with how many have been sold,
/// as this node has them.
// ANCHOR: listed
async fn listed(db: &Arc<Database>) -> Result<Vec<(Product, u32)>, Error> {
    let read = db.read_async(Freshness::Local, |tx| {
        let products = match tx.range_by(ProductIndex::stock, ..) {
            // While a migration builds the index, read them all.
            Err(Error::IndexBuilding { .. }) => {
                let mut products = tx.all::<Product>()?; // <2>
                fewest_first(&mut products);
                products
            }
            found => found?, // <1>
        };
        with_sold(tx, products) // <3>
    });
    read.await
}
// ANCHOR_END: listed

// ANCHOR: sold
/// Each product, with how many of it the orders hold: found through the
/// orders' index of their lines' products, not by reading every order.
fn with_sold(
    tx: &mut Tx<'_>,
    products: Vec<Product>,
) -> Result<Vec<(Product, u32)>, Error> {
    let mut listed = Vec::with_capacity(products.len());
    for product in products {
        let orders = tx.belonging_to::<Order>(&product)?; // <1>
        let sold = stock::sold(product.id, &orders); // <2>
        listed.push((product, sold));
    }
    Ok(listed)
}
// ANCHOR_END: sold

// ANCHOR: takings
/// Each day's takings over the last week, the earliest first, as this node
/// has them: totals the database keeps as orders are written, so no order
/// is read.
async fn last_week(
    db: &Arc<Database>,
) -> Result<Vec<(Date, u128)>, Error> {
    let six_days = Duration::from_secs(6 * 24 * 60 * 60);
    let from = (db.now() - six_days).date();
    db.read_async(Freshness::Local, move |tx| {
        let by_day = OrderSum::total_pence_by_placed_on; // <1>
        tx.sums_by(by_day, from.., 7) // <2>
    })
    .await
}
// ANCHOR_END: takings
