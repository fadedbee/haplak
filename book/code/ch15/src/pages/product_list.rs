//! Everything the shop sells, cheapest first, a page at a time, with how
//! many are left to buy, kept up to date as products and baskets change on
//! any node.

use super::unavailable;
use crate::App;
use crate::admin::is_admin;
use crate::pure::models::{ProductIndex, Stock};
use crate::pure::pages::{Cursor, PAGE};
use crate::pure::paths;
use haplak::db::Database;
use haplak::prelude::*;
use std::any::Any;
use std::sync::Arc;

#[derive(haplak::Template)]
#[template("product_list.heex")]
pub struct ProductList {
    products: Vec<Stock>,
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
            && let Ok(watch) = db.watch::<Stock>(..)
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
        let id = params.value("id").parse().unwrap_or(0);
        self.cursor = price.map(|price| Cursor { price, id });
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
        let Cursor { price, id } = self.cursor.unwrap_or_default();
        let read = db.read_async(Freshness::Local, move |tx| {
            let rest = ProductIndex::on_sale.after(&price, &id); // <1>
            let rows = tx.first_n_by(rest, .., PAGE + 1)?; // <2>
            tx.views::<Stock>(rows)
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
        let last = self.products.last();
        let (after, id) = last.map_or((0, 0), |p| (p.price_pence, p.id));
        format!("{}?after={after}&id={id}", paths::products())
    }
}
