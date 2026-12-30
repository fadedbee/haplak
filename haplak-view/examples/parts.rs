//! A page of what LiveView's client can do beyond a counter, served at http://127.0.0.1:4002/:
//! `cargo run -p haplak-view --example parts`.
//!
//! A menu and a dialog that open with no round trip (`js`), a stateful component of which there
//! are several, a table given its columns as slots, a list the server doesn't keep (`Stream`),
//! something that loads after the page shows (`load`), a file sent elsewhere, a form with a list
//! in it, and a hook that's answered. (`tools/browser-lab/parts.mjs` checks all this in real
//! browsers.)

use axum::http::header;
use axum::routing::get;
use haplak_view::{
    AsyncResult, Attrs, External, Form, Live, LiveComponent, LiveContext, LiveSession, LiveView, Page, Params, Refusal, Rendered, Slot, Stream, Template, UploadConfig, UploadRef, default_layout, js,
};
use std::sync::Arc;
use std::time::Duration;

#[derive(Template)]
#[template("examples/parts.heex")]
struct Parts {
    count: u32,
    closed: u32,
    width: String,
    report: AsyncResult<String>,
    fruit: Vec<(&'static str, u32)>,
    counters: Vec<&'static str>,
    lines: Stream<(u32, String)>,
    next: u32,
    photo: UploadRef,
    kept: String,
    order: Form,
    total: u32,
}

/// `<.table rows={..}><:col :let={row} label="..">`: a component given blocks of its own.
#[derive(Template)]
#[template("examples/parts_table.heex")]
struct Table<'a, T> {
    rows: &'a [T],
    col: Vec<Slot<'a, T>>,
    rest: Attrs,
}

/// A button that counts its clicks: each has its own count, which the page needn't know of.
#[derive(Template)]
#[template("examples/parts_counter.heex")]
struct Counter {
    id: String,
    count: u32,
}

#[haplak_view::async_trait]
impl LiveComponent<()> for Counter {
    /// Its id, which its element's is made from, as no two elements may share one.
    type Assigns = String;

    async fn mount(_: &mut LiveContext<()>, id: String) -> Self {
        Counter { id, count: 0 }
    }

    async fn update(&mut self, _: &mut LiveContext<()>, id: String) {
        self.id = id;
    }

    async fn handle_event(&mut self, _: &mut LiveContext<()>, event: &str, _: &Params) {
        if event == "inc" {
            self.count += 1;
        }
    }

    fn render(&self, ctx: &LiveContext<()>) -> Rendered {
        ctx.render(self)
    }
}

/// What takes a while.
fn report(ctx: &LiveContext<()>) -> AsyncResult<String> {
    ctx.load(async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        Ok("The report".to_string())
    })
}

#[haplak_view::async_trait]
impl LiveView<()> for Parts {
    async fn mount(ctx: &mut LiveContext<()>, _: &Params) -> Result<Self, Refusal> {
        let mut lines = Stream::new("lines", |l: &(u32, String)| l.0).keep_last(4);
        lines.extend((1..=3).map(|n| (n, format!("line {n}"))));
        // A real app would sign a URL here, for this one file.
        let photo = ctx.allow_external_upload("photo", UploadConfig::default(), |file| Ok(External::new("Pretend").with("url", format!("https://store.example/{}", file.name))));
        let mut order = Form::new();
        order.add_item("lines");
        Ok(Parts {
            count: 0,
            closed: 0,
            width: ctx.connect_params().value("width").to_string(),
            report: report(ctx),
            fruit: vec![("Fig", 30), ("Plum", 25)],
            counters: vec!["a", "b"],
            lines,
            next: 4,
            photo,
            kept: String::new(),
            order,
            total: 0,
        })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<()>, event: &str, params: &Params) {
        match event {
            "count" => self.count += 1,
            "closed" => self.closed += 1,
            "report" => self.report = report(ctx),
            "swap" => self.counters.reverse(),
            "drop" => self.counters.retain(|c| *c != "a"),
            "add" => {
                self.lines.push((self.next, format!("line {}", self.next)));
                self.next += 1;
            }
            "remove" => self.lines.remove(params.value("id")),
            "clear" => self.lines.clear(),
            "keep" => {
                for (entry, how) in ctx.consume_uploaded_entries("photo").await {
                    let url = how.downcast::<External>().ok().and_then(|e| Some(e.detail("url")?.as_str()?.to_string()));
                    self.kept = format!("{} at {}", entry.meta.name, url.unwrap_or_default());
                }
            }
            "ask" => ctx.reply(serde_json::json!({ "sum": params.value("a").len() + params.value("b").len() })),
            "order" => self.order.update(params, false),
            "more" => drop(self.order.add_item("lines")),
            "less" => self.order.remove_item("lines", params.value("index").parse().unwrap_or(0)),
            _ => {}
        }
        self.total = self.order.each_item("lines", |line| line.value("qty").parse().unwrap_or(0)).iter().sum::<u32>();
    }

    fn render(&self, ctx: &LiveContext<()>) -> Rendered {
        ctx.render(self)
    }
}

/// The app's own JavaScript, which runs after haplak's and before the page connects.
const SCRIPT: &str = r#"
window.HaplakParams = () => ({ width: window.innerWidth });
window.HaplakHooks.Asker = {
  async mounted() { this.el.textContent = "sum " + (await this.pushEvent("ask", { a: "12", b: "345" })).sum; },
};
// Sends nothing, but says that it has.
window.HaplakUploaders.Pretend = (entries, onViewError) => {
  entries.forEach((entry) => {
    window.sentTo = entry.meta.url;
    let done = 0;
    const timer = setInterval(() => { done += 50; entry.progress(done); if (done === 100) { clearInterval(timer); } }, 50);
    onViewError(() => clearInterval(timer));
  });
};
"#;

fn layout(page: &Page) -> String {
    let head = format!("{}\n<script defer src=\"/parts.js\"></script>\n<link rel=\"icon\" href=\"data:,\">\n<style>[role=dialog] {{ border: 1px solid }}</style>", page.head);
    default_layout(&Page { head: &head, ..*page })
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // A fixed secret is fine for an example; a real app keeps its own.
    let live = Live::new(Arc::new(()), b"example secret").root_layout(layout).live_session(LiveSession::new("main").live::<Parts>("/"));
    let router = live.router().route("/parts.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript")], SCRIPT) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:4002").await?;
    println!("serving http://127.0.0.1:4002/");
    axum::serve(listener, router).await
}
