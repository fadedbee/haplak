//! A customer's orders: the list, and each order.

use super::unavailable;
use crate::App;
use crate::pure::models::{Delivery, Order, OrderLine};
use crate::pure::paths;
use haplak::db::query;
use haplak::prelude::*;
use haplak::view::Money;

/// The most orders the page lists.
const MOST: usize = 100;

#[derive(haplak::Template)]
#[template("orders.heex")]
pub struct Orders {
    orders: Vec<Order>,
}

#[haplak::async_trait]
impl LiveView<App> for Orders {
    // ANCHOR: orders
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-orders-title")));
        let me = ctx.state().auth.signed_in(ctx.session());
        let me = me.unwrap_or(Id::<User>::new(0)); // no one: ids start at 1
        // ANCHOR: query
        let read = ctx.state().db.read_async(Freshness::Local, move |tx| {
            tx.select(&query!(
                FROM Order
                WHERE customer = {me} // <1>
                ORDER BY id DESC LIMIT {MOST} // <2>
            ))
        });
        // ANCHOR_END: query
        let orders = read.await.map_err(unavailable)?;
        Ok(Orders { orders })
    }
    // ANCHOR_END: orders

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

#[derive(haplak::Template)]
#[template("order.heex")]
pub struct OrderPage {
    order: Order,
    lines: Vec<OrderLine>,
    /// Where it goes, unless the customer has been forgotten.
    delivery: Option<Delivery>,
}

#[haplak::async_trait]
impl LiveView<App> for OrderPage {
    async fn mount(
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-order-title")));
        let none = || Refusal::not_found(msg!("app-no-such-order"));
        let id: u64 = params.value("id").parse().map_err(|_| none())?;
        let me = ctx.state().auth.signed_in(ctx.session());
        let me = me.unwrap_or(Id::<User>::new(0)); // no one: ids start at 1
        // ANCHOR: owner
        let read = ctx.state().db.read_async(Freshness::Local, move |tx| {
            let Some(order) = tx.get::<Order, _>(&id)? else {
                return Ok(None);
            };
            // Only the customer who placed it may see it: order numbers
            // are easy to guess.
            if order.customer.as_ref().is_none_or(|c| *c != me) {
                return Ok(None); // <1>
            }
            let lines = tx.belonging_to::<OrderLine>(&order)?; // <2>
            let delivery = tx.get::<Delivery, _>(&Id::of(&order))?;
            Ok(Some(OrderPage {
                order,
                lines,
                delivery,
            }))
        });
        read.await.map_err(unavailable)?.ok_or_else(none)
        // ANCHOR_END: owner
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// An amount in pence, for the templates.
fn pounds(pence: u64) -> Money {
    Money::gbp(pence)
}
