//! Everything the shop sells, cheapest first, a page at a time, kept up
//! to date as products change on any node.

use super::unavailable;
use crate::App;
use crate::admin::is_admin;
use crate::core::pages::{Cursor, PAGE};
use crate::core::paths;
use crate::models::{Product, ProductIndex};
use haplak::db::{Database, Error, Tx};
use haplak::prelude::*;
use std::any::Any;
use std::sync::Arc;

#[derive(haplak::Template)]
#[template("product_list.heex")]
pub struct ProductList {
    products: Vec<Product>,
    /// Where this page starts (`None`: at the cheapest), and whether
    /// there's a page after it.
    cursor: Option<Cursor>,
    more: bool,
    /// Whether the viewer is an admin, who may add products.
    admin: bool,
}

/// A letter to the page: some product has changed.
struct Changed;

#[haplak::async_trait]
impl LiveView<App> for ProductList {
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-products-title")));
        let db = ctx.state().db.clone();
        if let Some(mailbox) = ctx.mailbox()
            && let Ok(watch) = db.watch::<Product>(..)
        {
            watch.forward(move |_| mailbox.send(Changed).is_ok());
        }
        let admin = is_admin(ctx.state(), ctx.session());
        Ok(ProductList {
            products: Vec::new(),
            cursor: None,
            more: false,
            admin,
        })
    }

    // ANCHOR: params
    async fn handle_params(
        &mut self,
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) {
        let price = params.get("after").and_then(|p| p.parse().ok());
        let skip = params.value("skip").parse().unwrap_or(0);
        self.cursor = price.map(|price| Cursor { price, skip });
        self.reload(&ctx.state().db).await;
    }
    // ANCHOR_END: params

    async fn handle_info(
        &mut self,
        ctx: &mut LiveContext<App>,
        message: Box<dyn Any + Send>,
    ) {
        if message.is::<Changed>() {
            self.reload(&ctx.state().db).await;
        }
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

impl ProductList {
    // ANCHOR: page
    /// Reads this page of products, and whether there's another after it.
    async fn reload(&mut self, db: &Arc<Database>) {
        let Cursor { price, skip } = self.cursor.unwrap_or_default();
        let read = db.read_async(Freshness::Local, move |tx| {
            let want = skip + PAGE + 1; // <1>
            let mut rows = still_sold(tx, price.., want)?;
            Ok(rows.split_off(skip.min(rows.len()))) // <2>
        });
        if let Ok(mut rows) = read.await.map_err(unavailable) {
            self.more = rows.len() > PAGE; // <3>
            rows.truncate(PAGE);
            self.products = rows;
        }
    }
    // ANCHOR_END: page

    /// The address of the page after this one.
    fn next_page(&self) -> String {
        let prices: Vec<u64> =
            self.products.iter().map(|p| p.price_pence).collect();
        let next = self.cursor.unwrap_or_default().next(&prices);
        let (after, skip) = (next.price, next.skip);
        format!("{}?after={after}&skip={skip}", paths::products())
    }
}

// ANCHOR: still_sold
/// The first `want` products still sold (or more) whose price is in
/// `prices`, cheapest first: it reads on past discontinued ones until it
/// has enough, or there are no more.
fn still_sold(
    tx: &mut Tx,
    prices: impl std::ops::RangeBounds<u64> + Clone,
    want: usize,
) -> Result<Vec<Product>, Error> {
    let mut ask = want;
    loop {
        let index = ProductIndex::price_pence;
        let rows = tx.first_n_by(index, prices.clone(), ask)?;
        let ended = rows.len() < ask;
        let sold: Vec<Product> =
            rows.into_iter().filter(|p| !p.discontinued).collect();
        if ended || sold.len() >= want {
            return Ok(sold);
        }
        ask = ask.saturating_mul(2);
    }
}
// ANCHOR_END: still_sold
