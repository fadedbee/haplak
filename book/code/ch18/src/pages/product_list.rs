//! Everything the shop sells, cheapest first: the first few, and more each
//! time the visitor asks, kept up to date as products change on any node.

use super::unavailable;
use crate::App;
use crate::admin::is_admin;
use crate::components::ProductCard;
use crate::core::pages::PAGE;
use crate::core::paths;
use crate::models::{Product, ProductIndex};
use haplak::db::{Database, Error, Tx};
use haplak::prelude::*;
use std::any::Any;
use std::sync::Arc;

/// The most products the page will show at once.
const MOST: usize = 200;

#[derive(haplak::Template)]
#[template("product_list.heex")]
pub struct ProductList {
    products: Vec<Product>,
    /// How many the visitor has asked to see, and whether there are more.
    shown: usize,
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
            shown: PAGE,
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
        let asked = params.value("shown").parse().unwrap_or(PAGE); // <1>
        self.shown = asked.clamp(PAGE, MOST);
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
    // ANCHOR: reload
    /// Reads the first products, as many as the visitor has asked to see,
    /// and whether there are more.
    async fn reload(&mut self, db: &Arc<Database>) {
        let want = self.shown + 1;
        let read = db.read_async(Freshness::Local, move |tx| {
            still_sold(tx, .., want)
        });
        if let Ok(mut rows) = read.await.map_err(unavailable) {
            self.more = rows.len() > self.shown;
            rows.truncate(self.shown);
            self.products = rows; // <1>
        }
    }

    /// The address that shows a page more.
    fn more_path(&self) -> String {
        format!("{}?shown={}", paths::products(), self.shown + PAGE) // <2>
    }
    // ANCHOR_END: reload
}

/// The first `want` products still sold (or more) whose price is in
/// `prices`, cheapest first: it reads on past discontinued ones until it
/// has enough, or there are no more.
pub(crate) fn still_sold(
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
