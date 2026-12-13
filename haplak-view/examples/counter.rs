//! A counter, served at http://127.0.0.1:4000/ with the real LiveView
//! JavaScript client: `cargo run -p haplak-view --example counter`.
//!
//! It shows events (the buttons), a live form (`phx-change`), and server
//! push (a tick each second, through the view's mailbox).

use haplak_view::{Live, LiveContext, LiveSession, LiveView, Params, Refusal, Rendered, Template};
use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

struct Counter {
    count: i64,
    name: String,
    ticks: u64,
}

#[derive(Template)]
#[template("examples/counter.heex")]
struct Page<'a> {
    count: i64,
    name: &'a str,
    ticks: u64,
}

struct Tick;

#[haplak_view::async_trait]
impl LiveView<()> for Counter {
    async fn mount(ctx: &mut LiveContext<()>, _: &Params) -> Result<Self, Refusal> {
        ctx.set_title("Counter");
        if let Some(mailbox) = ctx.mailbox() {
            tokio::spawn(async move {
                let mut every = tokio::time::interval(Duration::from_secs(1));
                every.tick().await;
                loop {
                    every.tick().await;
                    if mailbox.send(Tick).is_err() {
                        return; // the tab has gone
                    }
                }
            });
        }
        Ok(Counter { count: 0, name: String::new(), ticks: 0 })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<()>, event: &str, params: &Params) {
        match event {
            "add" => self.count += params.value("by").parse::<i64>().unwrap_or(0),
            "name" => self.name = params.value("name").trim().to_string(),
            _ => {}
        }
        ctx.set_title(format!("Counter: {}", self.count));
    }

    async fn handle_info(&mut self, _: &mut LiveContext<()>, message: Box<dyn Any + Send>) {
        if message.is::<Tick>() {
            self.ticks += 1;
        }
    }

    fn render(&self, ctx: &LiveContext<()>) -> Rendered {
        Page { count: self.count, name: &self.name, ticks: self.ticks }.render(ctx.lang())
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // A fixed secret is fine for an example; a real app keeps its own.
    let live = Live::new(Arc::new(()), b"example secret").live_session(LiveSession::new("main").live::<Counter>("/"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:4000").await?;
    println!("serving http://127.0.0.1:4000/");
    axum::serve(listener, live.router()).await
}
