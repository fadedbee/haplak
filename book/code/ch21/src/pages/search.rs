//! Searching the catalogue, as the visitor types.

use super::unavailable;
use crate::App;
use crate::pure::components::ProductCard;
use crate::pure::models::Stock;
use crate::pure::paths;
use haplak::prelude::*;
use haplak::view::encode;

#[derive(haplak::Template)]
#[template("search.heex")]
pub struct Search {
    query: String,
    found: Vec<Stock>,
}

#[haplak::async_trait]
impl LiveView<App> for Search {
    async fn mount(
        ctx: &mut LiveContext<App>,
        _: &Params,
    ) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&msg!("app-search-title")));
        let (query, found) = (String::new(), Vec::new());
        Ok(Search { query, found })
    }

    // ANCHOR: params
    async fn handle_params(
        &mut self,
        ctx: &mut LiveContext<App>,
        params: &Params,
    ) {
        self.query = params.value("q").to_string(); // <1>
        let query = self.query.clone();
        let db = ctx.state().db.clone();
        let read = db.read_async(Freshness::Local, move |tx| {
            let products = crate::search::find(tx, &query)?;
            tx.views::<Stock>(products)
        });
        match read.await.map_err(unavailable) {
            Ok(found) => self.found = found,
            Err(_) => ctx.put_flash("error", msg!("app-unavailable")),
        }
    }

    async fn handle_event(
        &mut self,
        ctx: &mut LiveContext<App>,
        event: &str,
        params: &Params,
    ) {
        if event == "search" {
            let query = encode(params.value("q"));
            ctx.push_patch(format!("{}?q={query}", paths::search())); // <2>
        }
    }
    // ANCHOR_END: params

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}
