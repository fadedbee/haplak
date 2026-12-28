//! The visitor's basket: what's in it, what it costs, and putting things
//! back.

use super::unavailable;
use crate::App;
use crate::baskets;
use crate::pure::basket::{SESSION_KEY, total};
use crate::pure::models::{Basket, BasketLine};
use crate::pure::paths;
use haplak::db::{Database, Id};
use haplak::prelude::*;
use haplak::view::Money;
use std::any::Any;
use std::sync::Arc;

/// A line as the page shows it.
pub struct Shown {
    /// Its product's id.
    id: u64,
    name: String,
    quantity: u32,
    price: Money,
}

#[derive(haplak::Template)]
#[template("basket.heex")]
pub struct BasketPage {
    /// The basket's id, from the session; `None` until it has one.
    id: Option<String>,
    lines: Vec<Shown>,
    total: Money,
}

/// A letter to the page: the basket has changed.
struct Changed;

#[haplak::async_trait]
impl LiveView<App> for BasketPage {
    // ANCHOR: mount
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-basket-title")));
        let id = ctx.session().get(SESSION_KEY).cloned(); // <1>
        let db = ctx.state().db.clone();
        if let (Some(id), Some(mailbox)) = (&id, ctx.mailbox()) {
            let basket = Id::<Basket>::new(id.clone()); // <2>
            let lines = db.watch_belonging_to::<BasketLine>(&basket); // <3>
            if let Ok(watch) = lines {
                watch.forward(move |_| mailbox.send(Changed).is_ok());
            }
        }
        let (lines, total) = shown(&db, id.clone()).await?;
        Ok(BasketPage { id, lines, total })
    }
    // ANCHOR_END: mount

    async fn handle_info(
        &mut self,
        ctx: &mut LiveContext<App>,
        message: Box<dyn Any + Send>,
    ) {
        if message.is::<Changed>()
            && let Ok((lines, total)) =
                shown(&ctx.state().db, self.id.clone()).await
        {
            (self.lines, self.total) = (lines, total);
        }
    }

    // ANCHOR: event
    async fn handle_event(
        &mut self,
        ctx: &mut LiveContext<App>,
        event: &str,
        params: &Params,
    ) {
        let Some(id) = self.id.clone() else { return };
        if event == "remove" {
            let product = params.value("product").parse().unwrap_or(0);
            let db = ctx.state().db.clone();
            if baskets::remove(&db, id, product).await.is_err() {
                ctx.put_flash("error", msg!("app-not-changed"));
            }
        }
    }
    // ANCHOR_END: event

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// The basket's lines, with their products' names and prices, and its
/// total.
async fn shown(
    db: &Arc<Database>,
    id: Option<String>,
) -> Result<(Vec<Shown>, Money), Refusal> {
    let read = db.read_async(Freshness::Local, move |tx| {
        let Some(id) = id else { return Ok(Vec::new()) };
        let basket = Id::<Basket>::new(id);
        let mut lines = Vec::new();
        for line in tx.belonging_to::<BasketLine>(&basket)? {
            let product = tx.follow(&line.product)?;
            lines.push((product, line.quantity));
        }
        Ok(lines)
    });
    let lines = read.await.map_err(unavailable)?;
    let prices: Vec<(u64, u32)> =
        lines.iter().map(|(p, n)| (p.price_pence, *n)).collect();
    let total = Money::gbp(total(&prices));
    let shown = lines
        .into_iter()
        .map(|(product, quantity)| Shown {
            price: product.price(),
            id: product.id,
            name: product.name,
            quantity,
        })
        .collect();
    Ok((shown, total))
}
