//! Components' tags (optional fields, slots, other attributes), the built-in ones, and what a
//! page with stateful components, streams and loading sends, driven by the test client over a
//! real socket.

use haplak_view::testing::{LiveClient, TestFile, USER_AGENT};
use haplak_view::{
    AsyncDone, AsyncResult, Attrs, External, Form, Lang, Live, LiveComponent, LiveContext, LiveSession, LiveView, Mailbox, MemoryReporter, Message, Params, Refusal, RenderContext, Rendered, Slot, Stream, Template, UploadConfig, UploadRef,
};
use serde_json::json;
use std::any::Any;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SOON: Duration = Duration::from_secs(5);

fn html(t: &impl Template) -> String {
    t.render(&RenderContext::new(&Lang::default())).to_html()
}

#[derive(Template)]
#[template("tests/table.heex")]
struct Table<'a, T> {
    rows: &'a [T],
    caption: Option<&'a str>,
    col: Vec<Slot<'a, T>>,
    foot: Vec<Slot<'a>>,
    rest: Attrs,
}

#[derive(Template)]
#[template("tests/note.heex")]
struct Note {
    #[prop(default = "note")]
    class: &'static str,
    #[prop(default)]
    size: u8,
    #[prop(default)]
    inner: Rendered,
}

#[derive(Template)]
#[template("tests/uses_table.heex")]
struct UsesTable {
    fruit: Vec<(String, u32)>,
    n: usize,
    more: Attrs,
}

#[test]
fn a_component_s_tag_gives_slots_and_other_attributes_and_may_leave_fields_out() {
    let page = UsesTable { fruit: vec![("a<b".into(), 3), ("fig".into(), 4)], n: 2, more: Attrs::new().with("id", "t2").with("disabled", &true) };
    let cells = |name: &str, n: u32| format!(r#"<tr><td title="Name &amp; all">{name}</td><td title="2 of them"><b>{n}</b>/2</td></tr>"#);
    assert_eq!(
        html(&page),
        format!(
            r#"<table class="wide" phx-click="sort" data-n="2" title="a &amp; b">{}{}</table><table id="t2" disabled><caption>None</caption><tr><td>end</td></tr></table><p class="note" data-size="0"></p><p class="note" data-size="2">inner <i>text</i></p>"#,
            cells("a&lt;b", 3),
            cells("fig", 4)
        )
    );
}

#[derive(Template)]
#[template("tests/built_ins.heex")]
struct BuiltIns {
    number: AsyncResult<u32>,
    form: Form,
}

#[test]
fn the_built_in_components_render_what_the_client_expects() {
    let fixed = r#"<div id="box" phx-hook="Phoenix.FocusWrap" class="dialog"><div id="box-start" tabindex="0" aria-hidden="true"></div>in<div id="box-end" tabindex="0" aria-hidden="true"></div></div><template id="p" data-phx-portal="body"><div id="p-content">out</div></template>"#;
    let form = Form::with(&[("lines[4][qty]", "7")]);
    let item = r#"<form><input type="hidden" name="lines[4][_index]" value="4"><input name="lines[4][qty]" value="7"><button phx-value-index="4">x</button></form>"#;
    assert_eq!(html(&BuiltIns { number: AsyncResult::ready(5), form: form.clone() }), format!("{fixed}<b>5</b>x{item}"));
    let failed = BuiltIns { number: AsyncResult::failed(Message::new("no <such>")), form };
    assert_eq!(html(&failed), format!(r#"{fixed}<p class="error" role="alert">no &lt;such&gt;</p>so: no &lt;such&gt;{item}"#));
}

/// The app's state: the mailboxes of what's on the page, and what has happened.
#[derive(Default)]
struct App {
    mailboxes: Mutex<Vec<(String, Mailbox)>>,
    log: Mutex<Vec<String>>,
}

impl App {
    fn log(&self, what: impl Into<String>) {
        self.log.lock().unwrap().push(what.into());
    }
    fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut self.log.lock().unwrap())
    }
    fn mailbox(&self, name: &str) -> Mailbox {
        self.mailboxes.lock().unwrap().iter().rev().find(|(n, _)| n == name).expect("mounted").1.clone()
    }
}

/// A part of the page that counts, with another within it once it reaches 3.
#[derive(Template)]
#[template("tests/counting.heex")]
struct Counting {
    name: String,
    count: u32,
    photo: Option<UploadRef>,
    saved: String,
    slow: Option<AsyncResult<String>>,
    app: Arc<App>,
}

impl Drop for Counting {
    fn drop(&mut self) {
        self.app.log(format!("{} dropped", self.name));
    }
}

#[haplak_view::async_trait]
impl LiveComponent<App> for Counting {
    type Assigns = String;

    async fn mount(ctx: &mut LiveContext<App>, name: String) -> Self {
        ctx.state().log(format!("{name:?} mounted"));
        if let Some(m) = ctx.mailbox() {
            ctx.state().mailboxes.lock().unwrap().push((name.clone(), m));
        }
        Counting { name, count: 0, photo: None, saved: String::new(), slow: None, app: ctx.state().clone() }
    }

    async fn update(&mut self, ctx: &mut LiveContext<App>, name: String) {
        ctx.state().log(format!("{:?} told {name:?}", self.name));
        self.name = name;
        if let Some(m) = ctx.mailbox() {
            ctx.state().mailboxes.lock().unwrap().push((self.name.clone(), m));
        }
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<App>, event: &str, params: &Params) {
        match event {
            "inc" => self.count += 1,
            "tell" => ctx.send_page(format!("{} is at {}", self.name, self.count)),
            "ask" => ctx.reply(json!({"count": self.count, "asked": params.value("why")})),
            "slowly" => self.slow = Some(ctx.load(async { Ok("loaded in a component".to_string()) })),
            "photo" => {
                let start = |e: &haplak_view::EntryMeta| match e.name.as_str() {
                    "bad.png" => Err(Message::new("not that one")),
                    name => Ok(External::new("Store").with("url", format!("https://store.test/{name}?signed"))),
                };
                self.photo = Some(ctx.allow_external_upload("photo", UploadConfig { accept: vec![".png".into()], ..UploadConfig::default() }, start));
            }
            "save" => {
                for (entry, how) in ctx.consume_uploaded_entries("photo").await {
                    let how = how.downcast::<External>().expect("how it went");
                    self.saved = format!("{} at {}", entry.meta.name, how.detail("url").and_then(|u| u.as_str()).unwrap_or(""));
                }
            }
            _ => {}
        }
    }

    async fn handle_info(&mut self, _: &mut LiveContext<App>, message: Box<dyn Any + Send>) {
        if let Ok(n) = message.downcast::<u32>() {
            self.count = *n;
        }
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.state().log(format!("{} drawn", self.name));
        ctx.render(self)
    }
}

#[derive(Template)]
#[template("tests/parts.heex")]
struct Parts {
    names: Vec<String>,
    heard: String,
    items: Stream<(u32, String)>,
    counters: Stream<String>,
    listing: bool,
    report: AsyncResult<u32>,
    done: String,
    width: String,
}

#[haplak_view::async_trait]
impl LiveView<App> for Parts {
    async fn mount(ctx: &mut LiveContext<App>, _: &Params) -> Result<Self, Refusal> {
        if let Some(m) = ctx.mailbox() {
            ctx.state().mailboxes.lock().unwrap().push(("page".into(), m));
        }
        let mut items = Stream::new("items", |i: &(u32, String)| i.0).keep_last(3);
        items.extend([(1, "one".to_string()), (2, "two".to_string())]);
        Ok(Parts {
            names: vec!["a".into(), "b".into()],
            heard: String::new(),
            items,
            counters: Stream::new("counters", |n: &String| n.clone()),
            listing: true,
            report: ctx.load(async { Ok(41 + 1) }),
            done: String::new(),
            width: format!("{} {}", ctx.connect_params().value("width"), ctx.user_agent().unwrap_or("?")),
        })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<App>, event: &str, params: &Params) {
        let (id, text) = (params.value("id").to_string(), params.value("text").to_string());
        let n: u32 = id.parse().unwrap_or(0);
        match event {
            "names" => self.names = text.split_whitespace().map(String::from).collect(),
            "push" => self.items.push((n, text)),
            "front" => self.items.push_front((n, text)),
            "remove" => self.items.remove(&id),
            "clear" => {
                self.items.clear();
                self.items.push((9, "nine".into()));
            }
            "counter" => self.counters.push(id),
            "uncount" => self.counters.remove(&id),
            "ask" => ctx.reply(json!("from the page")),
            "fail" => self.report = ctx.load(async { Err(Message::new("no report")) }),
            "panic" => self.report = ctx.load(async { panic!("the report blew up") }),
            "never" => {
                let app = ctx.state().clone();
                let held = Held(app);
                self.report = ctx.load(async move {
                    let _held = held;
                    std::future::pending().await
                });
            }
            "start" => ctx.start_async("sum", async move { n + 1 }),
            "stop" => ctx.cancel_async("sum"),
            _ => {}
        }
    }

    async fn handle_info(&mut self, _: &mut LiveContext<App>, message: Box<dyn Any + Send>) {
        match message.downcast::<String>() {
            Ok(said) => self.heard = *said,
            Err(other) => {
                if let Ok(d) = other.downcast::<AsyncDone<u32>>() {
                    self.done = format!("{}: {}", d.name, d.result.map_or("panicked".into(), |n| n.to_string()));
                }
            }
        }
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}

/// Says when it's dropped: when the task that holds it has ended.
struct Held(Arc<App>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.log("stopped loading");
    }
}

async fn serve() -> (SocketAddr, Arc<App>, MemoryReporter) {
    let (app, reports) = (Arc::new(App::default()), MemoryReporter::default());
    let live = Live::new(app.clone(), b"a secret for the component tests, long enough")
        .reporter(reports.clone())
        .live_session(LiveSession::new("main").live::<Parts>("/"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, live.router()).await.unwrap() });
    (addr, app, reports)
}

/// The text of the element with this id, without its tags.
fn text(c: &LiveClient, id: &str) -> String {
    let html = c.html();
    let from = html.find(&format!("id=\"{id}\"")).unwrap_or_else(|| panic!("no #{id} in {html}"));
    let rest = &html[from..];
    let rest = &rest[rest.find('>').unwrap() + 1..rest.find("<!-- end -->").unwrap_or(rest.len())];
    let (mut out, mut within) = (String::new(), false);
    for ch in rest.chars() {
        match ch {
            '<' => within = true,
            '>' => within = false,
            c if !within => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[tokio::test]
async fn a_component_keeps_its_state_and_renders_only_when_something_of_its_changes() {
    let (addr, app, _) = serve().await;
    let first = haplak_view::testing::http(addr, "GET", "/", None, &[]).await.unwrap().body;
    assert!(first.contains(r#"<section id="part-a""#) && first.contains(r#"<section id="part-b""#), "the first render has them: {first}");
    let mut c = LiveClient::connect(addr, "/", None).await.unwrap();
    app.take_log();
    c.click_in("part-b", "inc", &[]).await.unwrap();
    c.click_in("part-b", "inc", &[]).await.unwrap();
    assert_eq!((text(&c, "part-a"), text(&c, "part-b")), ("a: 0".into(), "b: 2".into()));
    assert_eq!(app.take_log(), ["b drawn", "b drawn"], "nothing else was");
    // Another within it, with a state of its own.
    c.click_in("part-b", "inc", &[]).await.unwrap();
    assert_eq!(text(&c, "part-b"), "b: 3 in-b: 0");
    c.click_in("part-in-b", "inc", &[]).await.unwrap();
    assert_eq!(text(&c, "part-b"), "b: 3 in-b: 1");
    app.take_log();
    // Moved, and another.
    c.click("names", &[("text", "b a c")]).await.unwrap();
    assert_eq!(text(&c, "part-b"), "b: 3 in-b: 1", "it keeps its state");
    assert_eq!(app.take_log(), ["\"c\" mounted", "c drawn"]);
    // Gone, and its own with it.
    c.click("names", &[("text", "a c")]).await.unwrap();
    let mut log = app.take_log();
    log.sort();
    assert_eq!(log, ["b dropped", "in-b dropped"]);
    c.click("names", &[("text", "a b c")]).await.unwrap();
    assert_eq!(text(&c, "part-b"), "b: 0", "a new one, as the first has gone");
    // Told something else, under the same id.
    c.click_in("part-b", "inc", &[]).await.unwrap();
    app.take_log();
    c.click("names", &[("text", "a b:2 c")]).await.unwrap();
    assert_eq!(text(&c, "part-b:2"), "b:2: 1", "it keeps its state");
    assert_eq!(app.take_log(), ["\"b\" told \"b:2\"", "b:2 drawn"]);
}

#[tokio::test]
async fn components_hear_messages_and_speak_to_the_page_and_to_hooks() {
    let (addr, app, _) = serve().await;
    let mut c = LiveClient::connect(addr, "/", None).await.unwrap();
    app.mailbox("b").send(7u32).unwrap();
    c.wait_until(SOON, |h| h.contains("b: 7")).await.unwrap();
    c.click_in("part-b", "tell", &[]).await.unwrap();
    assert_eq!(text(&c, "heard"), "b is at 7", "heard before the answer to the click");
    c.hook_in("part-b", "ask", json!({"why": "to see"})).await.unwrap();
    assert_eq!(c.take_reply(), Some(json!({"count": 7, "asked": "to see"})));
    c.hook("ask", json!({})).await.unwrap();
    assert_eq!((c.take_reply(), c.take_reply()), (Some(json!("from the page")), None));
    c.click_in("part-a", "slowly", &[]).await.unwrap();
    c.wait_until(SOON, |h| h.contains("loaded in a component")).await.unwrap();
    // A component that has gone hears nothing, and no harm is done.
    let old = app.mailbox("b");
    c.click("names", &[("text", "a")]).await.unwrap();
    old.send(9u32).unwrap();
    c.click("names", &[("text", "a b")]).await.unwrap();
    assert_eq!(text(&c, "part-b"), "b: 0");
}

#[tokio::test]
async fn a_file_may_go_elsewhere() {
    let (addr, _, _) = serve().await;
    let mut c = LiveClient::connect(addr, "/", None).await.unwrap();
    c.click_in("part-a", "photo", &[]).await.unwrap();
    let file = |name| TestFile { name, media_type: "image/png", content: b"1234" };
    let how = c.upload_elsewhere("chosen", "photo", &[file("x.png")]).await.unwrap().unwrap();
    assert_eq!(how, [json!({"uploader": "Store", "url": "https://store.test/x.png?signed"})]);
    assert!(c.html().contains("x.png 100%"), "{}", c.html());
    c.click_in("part-a", "save", &[]).await.unwrap();
    assert!(c.html().contains("saved x.png at https://store.test/x.png?signed"), "{}", c.html());
    let refused = c.upload_elsewhere("chosen", "photo", &[file("bad.png")]).await.unwrap().unwrap_err();
    assert_eq!(refused[0].1, "not that one");
}

#[tokio::test]
async fn a_stream_sends_each_entry_once_and_the_browser_keeps_them() {
    let (addr, app, _) = serve().await;
    let first = haplak_view::testing::http(addr, "GET", "/", None, &[]).await.unwrap().body;
    assert!(first.contains(r#"<li id="items-1">one</li><li id="items-2">two</li>"#), "{first}");
    let mut c = LiveClient::connect(addr, "/", None).await.unwrap();
    c.click("push", &[("id", "3"), ("text", "three")]).await.unwrap();
    assert_eq!(text(&c, "items"), "onetwothree");
    c.click("push", &[("id", "2"), ("text", "TWO")]).await.unwrap();
    assert_eq!(text(&c, "items"), "oneTWOthree", "changed where it is");
    c.click("push", &[("id", "4"), ("text", "four")]).await.unwrap();
    assert_eq!(text(&c, "items"), "TWOthreefour", "only the last three are kept");
    c.click("remove", &[("id", "3")]).await.unwrap();
    c.click("front", &[("id", "0"), ("text", "nought")]).await.unwrap();
    assert_eq!(text(&c, "items"), "noughtTWOfour");
    c.click("clear", &[]).await.unwrap();
    assert_eq!(text(&c, "items"), "nine");
    // A component in a stream's entry is kept, though no later render shows it, until it's
    // removed.
    c.click("counter", &[("id", "s")]).await.unwrap();
    c.click("counter", &[("id", "t")]).await.unwrap();
    c.click_in("part-s", "inc", &[]).await.unwrap();
    assert!(c.html().contains("s: 1") && c.html().contains("t: 0"), "{}", c.html());
    app.take_log();
    c.click("uncount", &[("id", "s")]).await.unwrap();
    c.heartbeat().await.unwrap();
    assert_eq!((text(&c, "counters"), app.take_log()), ("t: 0".into(), vec!["s dropped".into()]));
}

#[tokio::test]
async fn what_takes_a_while_loads_beside_the_page() {
    let (addr, app, reports) = serve().await;
    let first = haplak_view::testing::http(addr, "GET", "/", None, &[]).await.unwrap().body;
    assert!(first.contains(r#"<p id="report">loading</p>"#), "{first}");
    let mut c = LiveClient::connect(addr, "/", None).await.unwrap();
    c.wait_until(SOON, |h| h.contains("report 42")).await.unwrap();
    c.click("fail", &[]).await.unwrap();
    c.wait_until(SOON, |h| h.contains("no report")).await.unwrap();
    c.click("panic", &[]).await.unwrap();
    c.wait_until(SOON, |h| h.contains("could not be loaded")).await.unwrap();
    let report = &reports.reports()[0];
    assert!(report.panic.message.contains("the report blew up") && report.path.as_deref() == Some("/"), "{report:?}");
    app.take_log();
    // Another in its place stops it, as does the page's going.
    for _ in 0..2 {
        c.click("never", &[]).await.unwrap();
    }
    let stopped = |n| {
        let app = app.clone();
        async move {
            for _ in 0..200 {
                if app.log.lock().unwrap().iter().filter(|l| *l == "stopped loading").count() == n {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("not stopped {n} times: {:?}", app.take_log());
        }
    };
    stopped(1).await;
    c.click("start", &[("id", "4")]).await.unwrap();
    c.wait_until(SOON, |h| h.contains("sum: 5")).await.unwrap();
    // Of two with one name, the page hears of the last; of one it stops, nothing.
    c.click("start", &[("id", "10")]).await.unwrap();
    c.click("start", &[("id", "20")]).await.unwrap();
    c.wait_until(SOON, |h| h.contains("sum: 21")).await.unwrap();
    drop(c);
    stopped(2).await;
}

#[tokio::test]
async fn the_page_knows_the_browser_and_what_its_script_gives() {
    let (addr, _, _) = serve().await;
    let c = LiveClient::connect_with(addr, "/", None, &[("width", "1280"), ("_mine", "no")]).await.unwrap();
    assert_eq!(text(&c, "width"), format!("1280 {USER_AGENT}"));
}
