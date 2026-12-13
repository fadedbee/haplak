//! A customer's orders: the list, and each order.

use super::unavailable;
use crate::App;
use crate::core::paths;
use crate::models::{Order, OrderIndex};
use haplak::prelude::*;
use haplak::view::{Money, Timestamp};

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
        let read = ctx.state().db.read_async(Freshness::Local, move |tx| {
            tx.all_by(OrderIndex::customer, &me) // <1>
        });
        let mut orders = read.await.map_err(unavailable)?;
        orders.sort_by_key(|order| std::cmp::Reverse(order.placed_ms));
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
        let db = ctx.state().db.clone();
        let read = db.read_async(Freshness::Local, move |tx| {
            tx.get::<Order, _>(&id)
        });
        // ANCHOR: owner
        match read.await.map_err(unavailable)? {
            // Only the customer who placed it may see it: order numbers
            // are easy to guess.
            Some(order)
                if order.customer.as_ref().is_some_and(|c| *c == me) =>
            {
                Ok(OrderPage { order })
            }
            _ => Err(none()), // <1>
        }
        // ANCHOR_END: owner
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// When an order was placed, for the templates.
fn placed(order: &Order) -> Timestamp {
    let ms = order.placed_ms as i64;
    Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// An amount in pence, for the templates.
fn pounds(pence: u64) -> Money {
    Money::gbp(pence as i64)
}
