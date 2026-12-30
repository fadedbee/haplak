//! The admins' page of recent orders, the newest first: each new one,
//! placed on any node, appears at the top. It can stay open all day, as the
//! browser keeps the list, and the server doesn't.

use super::unavailable;
use crate::App;
use crate::pure::models::Order;
use haplak::db::{Error, Event};
use haplak::prelude::*;
use haplak::view::Money;
use std::any::Any;

/// How many orders the page shows when it opens.
const FIRST: usize = 50;

// ANCHOR: page
#[derive(haplak::Template)]
#[template("recent_orders.heex")]
pub struct RecentOrders {
    orders: Stream<Order>, // <1>
}

#[haplak::async_trait]
impl LiveView<App> for RecentOrders {
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-recent-orders-title")));
        let mut orders = Stream::new("orders", |o: &Order| o.id); // <2>
        orders.extend(follow(ctx).await.map_err(unavailable)?);
        Ok(RecentOrders { orders })
    }

    async fn handle_info(
        &mut self,
        ctx: &mut LiveContext<App>,
        message: Box<dyn Any + Send>,
    ) {
        match message.downcast::<Event<Order>>().map(|event| *event) {
            Ok(Event::Inserted { new, .. }) => {
                self.orders.push_front(new); // <3>
            }
            Ok(Event::Lagged) => {
                if let Ok(orders) = follow(ctx).await {
                    self.orders.clear(); // <4>
                    self.orders.extend(orders);
                }
            }
            _ => {} // an order's customer was forgotten: not shown here
        }
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}
// ANCHOR_END: page

// ANCHOR: follow
/// The newest orders, as this node has them; and has the page told of each
/// change to them from now on.
async fn follow(ctx: &LiveContext<App>) -> Result<Vec<Order>, Error> {
    let db = &ctx.state().db;
    if let Some(mailbox) = ctx.mailbox() {
        let watch = db.watch::<Order>(..)?; // <1>
        watch.forward(move |event| {
            event.is_ok_and(|event| mailbox.send(event).is_ok())
        });
    }
    db.read_async(Freshness::Local, |tx| tx.last_n::<Order>(.., FIRST))
        .await
}
// ANCHOR_END: follow
