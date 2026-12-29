//! A list whose dialog has a URL of its own, served at http://127.0.0.1:4001/:
//! `cargo run -p haplak-view --example products`.
//!
//! One view serves `/` and `/products/{id}/edit`, so "Rename" opens its dialog with a patch: the
//! list, and what's typed in its filter, stay as they are, and Back closes it. Saving, and
//! deleting a product from its own page, leave no page behind for Back to return to.
//! (`tools/browser-lab/history.mjs` checks all this in real browsers.)

use haplak_view::{Live, LiveContext, LiveSession, LiveView, Message, Params, Refusal, Rendered, Template};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// The products' names, by id.
type Shop = Mutex<BTreeMap<u64, String>>;

/// `/`, and `/products/{id}/edit`, whose action is `"edit"`.
#[derive(Template)]
#[template("examples/products.heex")]
struct Products {
    filter: String,
    products: Vec<(u64, String)>,
    /// The product whose dialog is open.
    editing: Option<(u64, String)>,
}

impl Products {
    fn read(&mut self, ctx: &LiveContext<Shop>) {
        let shop = ctx.state().lock().expect("the shop");
        self.products = shop.iter().filter(|(_, name)| name.contains(&self.filter)).map(|(id, name)| (*id, name.clone())).collect();
    }
}

#[haplak_view::async_trait]
impl LiveView<Shop> for Products {
    async fn mount(_: &mut LiveContext<Shop>, _: &Params) -> Result<Self, Refusal> {
        Ok(Products { filter: String::new(), products: Vec::new(), editing: None })
    }

    // Runs after `mount`, and as the dialog opens and closes.
    async fn handle_params(&mut self, ctx: &mut LiveContext<Shop>, params: &Params) {
        self.read(ctx);
        self.editing = None;
        if ctx.action() == "edit" {
            let id: u64 = params.value("id").parse().unwrap_or(0);
            self.editing = ctx.state().lock().expect("the shop").get(&id).map(|name| (id, name.clone()));
            if self.editing.is_none() {
                ctx.replace_patch("/"); // no such product
            }
        }
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<Shop>, event: &str, params: &Params) {
        match event {
            "filter" => {
                self.filter = params.value("filter").to_string();
                self.read(ctx);
            }
            "rename" => {
                if let Some((id, _)) = self.editing {
                    ctx.state().lock().expect("the shop").insert(id, params.value("name").to_string());
                    ctx.replace_patch("/");
                }
            }
            _ => {}
        }
    }

    fn render(&self, ctx: &LiveContext<Shop>) -> Rendered {
        ctx.render(self)
    }
}

/// `/products/{id}`: another view, so its links navigate.
#[derive(Template)]
#[template("examples/product.heex")]
struct Product {
    id: u64,
    name: String,
    next: Option<u64>,
}

#[haplak_view::async_trait]
impl LiveView<Shop> for Product {
    async fn mount(ctx: &mut LiveContext<Shop>, params: &Params) -> Result<Self, Refusal> {
        let id: u64 = params.value("id").parse().unwrap_or(0);
        let shop = ctx.state().lock().expect("the shop");
        let name = shop.get(&id).cloned().ok_or_else(|| Refusal::not_found(Message::new("No such product")))?;
        Ok(Product { id, name, next: shop.range(id + 1..).next().map(|(id, _)| *id) })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<Shop>, event: &str, _: &Params) {
        if event == "delete" {
            ctx.state().lock().expect("the shop").remove(&self.id);
            ctx.replace_navigate("/");
        }
    }

    fn render(&self, ctx: &LiveContext<Shop>) -> Rendered {
        ctx.render(self)
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let shop: BTreeMap<u64, String> = (1..).zip(["teapot", "teacup", "saucer", "spoon"].map(String::from)).collect();
    let pages = LiveSession::new("main").live::<Products>("/").live_action::<Products>("/products/{id}/edit", "edit").live::<Product>("/products/{id}");
    // A fixed secret is fine for an example; a real app keeps its own.
    let live = Live::new(Arc::new(Mutex::new(shop)), b"example secret").live_session(pages);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:4001").await?;
    println!("serving http://127.0.0.1:4001/");
    axum::serve(listener, live.router()).await
}
