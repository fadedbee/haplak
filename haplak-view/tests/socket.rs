//! A small app served on a real socket, driven through the protocol by the
//! test client as the JavaScript client would drive it.

use haplak_view::testing::{LiveClient, Outcome, http, page_ticket};
use haplak_view::{Form, Highlight, Leave, Live, Rehome, Message, LiveContext, LiveSession, LiveView, Mailbox, OpenPages, Params, Refusal, Rendered, Session, SessionCookie, SocketLimits, Template, csrf_valid};
use std::any::Any;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The app's shared state: the mailboxes of mounted counters, so the test
/// can push to them.
#[derive(Default)]
struct Demo {
    counters: Mutex<Vec<Mailbox>>,
    reports: haplak_view::MemoryReporter,
    /// Whom `only_users` turns away, though they're logged in.
    barred: Mutex<Vec<String>>,
}

/// A letter that makes the counter panic.
struct Boom;

#[derive(Clone)]
struct Tick(u64);

struct Counter {
    count: u64,
}

#[derive(Template)]
#[template("tests/counter.heex")]
struct CounterPage {
    count: u64,
}

#[haplak_view::async_trait]
impl LiveView<Demo> for Counter {
    async fn mount(ctx: &mut LiveContext<Demo>, _params: &Params) -> Result<Self, Refusal> {
        if let Some(m) = ctx.mailbox() {
            ctx.state().counters.lock().unwrap().push(m);
        }
        ctx.set_title("Count 0");
        ctx.push_event("counted", serde_json::json!({ "count": 0 }));
        Ok(Counter { count: 0 })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<Demo>, event: &str, params: &Params) {
        match event {
            "inc" => {
                self.count += params.value("by").parse::<u64>().unwrap_or(0);
                ctx.set_title(format!("Count {}", self.count));
            }
            "go" => {
                ctx.put_flash("info", Message::new("Hello from the counter"));
                ctx.push_navigate("/form");
            }
            "boom" => panic!("the counter blew up at {}", self.count),
            // Waits, as a handler waiting for a card payment would.
            "slow" => tokio::time::sleep(Duration::from_millis(1500)).await,
            // From a hook, which hears back without the page changing.
            "edited" => ctx.push_event("saved", serde_json::json!({ "length": params.value("html").len() })),
            _ => {}
        }
    }

    async fn handle_info(&mut self, _ctx: &mut LiveContext<Demo>, message: Box<dyn Any + Send>) {
        if message.is::<Boom>() {
            panic!("a letter blew the counter up");
        }
        if let Ok(t) = message.downcast::<Tick>() {
            self.count = t.0;
        }
    }

    fn render(&self, ctx: &LiveContext<Demo>) -> Rendered {
        ctx.render(&CounterPage { count: self.count })
    }
}

struct FormView {
    form: Form,
    saved: Option<String>,
}

#[derive(Template)]
#[template("tests/form.heex")]
struct FormPage<'a> {
    info: Option<String>,
    saved: Option<&'a str>,
    form: &'a Form,
}

impl FormView {
    fn check(&mut self) {
        if self.form.trimmed("name").len() < 3 {
            self.form.set_error("name", Message::new("at least 3 letters"));
        }
    }
}

#[haplak_view::async_trait]
impl LiveView<Demo> for FormView {
    async fn mount(_ctx: &mut LiveContext<Demo>, _params: &Params) -> Result<Self, Refusal> {
        Ok(FormView { form: Form::new(), saved: None })
    }

    async fn handle_params(&mut self, _ctx: &mut LiveContext<Demo>, params: &Params) {
        self.saved = params.get("saved").map(String::from);
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<Demo>, event: &str, params: &Params) {
        self.form.update(params, event == "save");
        self.check();
        if event == "save" && !self.form.has_errors() {
            let name = self.form.trimmed("name").to_string();
            self.form.reset();
            ctx.push_patch(format!("/form?saved={name}"));
        }
        if event == "draft" {
            ctx.replace_patch(format!("/form?saved={}", params.value("name")));
        }
    }

    fn render(&self, ctx: &LiveContext<Demo>) -> Rendered {
        ctx.render(&FormPage { info: ctx.flash().info().map(|m| ctx.t(m)), saved: self.saved.as_deref(), form: &self.form })
    }
}

/// One view with several routes, which shows where it was mounted, and where it is now.
#[derive(Template)]
#[template("tests/shelf.heex")]
struct Shelf {
    mounted: String,
    action: &'static str,
    id: String,
    typed: String,
}

#[haplak_view::async_trait]
impl LiveView<Demo> for Shelf {
    async fn mount(ctx: &mut LiveContext<Demo>, _: &Params) -> Result<Self, Refusal> {
        Ok(Shelf { mounted: format!("{:?}", ctx.action()), action: "", id: String::new(), typed: String::new() })
    }

    async fn handle_params(&mut self, ctx: &mut LiveContext<Demo>, params: &Params) {
        (self.action, self.id) = (ctx.action(), params.value("id").to_string());
        // An item that has gone, one that has moved, and one that's always moving.
        match self.id.as_str() {
            "gone" => ctx.replace_navigate("/shelf/1/count"),
            "moved" => ctx.push_patch("/shelf/8"),
            "restless" => ctx.push_patch(ctx.url().to_string()),
            _ => {}
        }
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<Demo>, event: &str, params: &Params) {
        let to = params.value("to").to_string();
        match event {
            "type" => self.typed = to,
            "patch" => ctx.push_patch(to),
            "replace-patch" => ctx.replace_patch(to),
            "navigate" => ctx.push_navigate(to),
            "replace-navigate" => ctx.replace_navigate(to),
            _ => {}
        }
    }

    fn render(&self, ctx: &LiveContext<Demo>) -> Rendered {
        ctx.render(self)
    }
}

struct Private {
    user: String,
}

#[derive(Template)]
#[template("tests/private.heex")]
struct PrivatePage<'a> {
    user: &'a str,
}

#[haplak_view::async_trait]
impl LiveView<Demo> for Private {
    async fn mount(ctx: &mut LiveContext<Demo>, _params: &Params) -> Result<Self, Refusal> {
        Ok(Private { user: ctx.session().get("user").cloned().unwrap_or_default() })
    }

    fn render(&self, ctx: &LiveContext<Demo>) -> Rendered {
        ctx.render(&PrivatePage { user: &self.user })
    }
}

/// Shows how many WebSockets are open, read again every 10 ms.
#[derive(Template)]
#[template("tests/connections.heex")]
struct Connections {
    count: usize,
}

#[haplak_view::async_trait]
impl LiveView<Demo> for Connections {
    async fn mount(ctx: &mut LiveContext<Demo>, _params: &Params) -> Result<Self, Refusal> {
        ctx.send_interval(Duration::from_millis(10), Tick(0));
        Ok(Connections { count: ctx.open_connections() })
    }

    async fn handle_info(&mut self, ctx: &mut LiveContext<Demo>, message: Box<dyn Any + Send>) {
        if message.is::<Tick>() {
            self.count = ctx.open_connections();
        }
    }

    fn render(&self, ctx: &LiveContext<Demo>) -> Rendered {
        ctx.render(self)
    }
}

/// The private session's app layout, around each of its views.
#[derive(Template)]
#[template("tests/shell.heex")]
struct Shell<'a> {
    user: &'a str,
    inner: Rendered,
}

const SECRET: &[u8] = b"a test secret";

fn sessions() -> SessionCookie {
    SessionCookie::new(SECRET, "s")
}

/// The `Cookie` request header for a session as `user`.
fn logged_in(user: &str) -> String {
    let [(_, set)] = sessions().put(&[("user", user)]);
    set.split(';').next().unwrap().to_string()
}

/// Who a private page is for, kept by [`only_users`] for its layout.
struct Who(String);

/// Lets in whoever is logged in, unless they've been barred since.
async fn only_users(ctx: &mut LiveContext<Demo>) -> Result<(), Refusal> {
    // (Awaits, as one reading a database would.)
    tokio::task::yield_now().await;
    match ctx.session().get("user").cloned() {
        Some(user) if ctx.state().barred.lock().unwrap().contains(&user) => Err(Refusal::Status(403, Message::new("view-error-title"))),
        Some(user) => {
            ctx.put(Who(user));
            Ok(())
        }
        None => Err(Refusal::Redirect("/counter".into())),
    }
}

async fn serve() -> (SocketAddr, Arc<Demo>) {
    let (addr, state, _) = serve_with_pages().await;
    (addr, state)
}

async fn serve_with_pages() -> (SocketAddr, Arc<Demo>, OpenPages) {
    let state = Arc::new(Demo::default());
    let live = Live::new(state.clone(), SECRET)
        .session_cookie(sessions())
        .reporter(state.reports.clone())
        .who(|s: &Session| s.get("user").cloned())
        .live_session(LiveSession::new("public").live::<Counter>("/counter").live::<FormView>("/form").live::<Connections>("/connections"))
        .live_session(
            LiveSession::new("shelves")
                .live::<Shelf>("/shelf")
                // Before "/shelf/new", which has its path all the same.
                .live_action::<Shelf>("/shelf/{id}", "show")
                .live_action::<Shelf>("/shelf/new", "new")
                .live::<Counter>("/shelf/{id}/count"),
        )
        .live_session(
            LiveSession::new("private")
                .on_mount(only_users)
                .layout(|ctx: &LiveContext<Demo>, inner| ctx.render(&Shell { user: ctx.get::<Who>().map_or("", |w| &w.0), inner }))
                .live::<Private>("/private"),
        );
    // The node's name, for error pages (haplak gives it).
    live.pages().set_node("ev");
    let pages = live.pages().clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // The app's own routes: one panics, one answers with a bare status, one says why.
    let more = axum::Router::new()
        .route("/explode", axum::routing::get(|| async {
            if true {
                panic!("kaboom");
            }
            "unreachable"
        }))
        .route("/gone", axum::routing::get(|| async { axum::http::StatusCode::GONE }))
        .route("/busy", axum::routing::get(|| async { (axum::http::StatusCode::SERVICE_UNAVAILABLE, "busy\n") }));
    tokio::spawn(async move { axum::serve(listener, live.router_with(more)).await });
    (addr, state, pages)
}

#[tokio::test]
async fn a_page_says_which_switches_the_app_has_used() {
    let live = || Live::new(Arc::new(Demo::default()), SECRET).live_session(LiveSession::new("public").live::<Counter>("/counter"));
    for (live, colour, movement) in [
        (live(), None, None),
        (live().highlight(Highlight::Always), Some("always"), None),
        (live().highlight(Highlight::Never), Some("never"), None),
        (live().highlight(Highlight::Never).highlight(Highlight::AsWritten).animate(false), None, Some("never")),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, live.router()).await });
        let page = http(addr, "GET", "/counter", None, &[]).await.unwrap().body;
        let (head, _) = page.split_once("</head>").unwrap();
        let said = |what: &str| head.split_once(&format!("<meta name=\"haplak-{what}\" content=\"")).map(|(_, v)| v.split('"').next().unwrap().to_string());
        assert_eq!((said("highlight").as_deref(), said("animate").as_deref()), (colour, movement), "{head}");
    }
}

#[tokio::test]
async fn the_first_render_is_a_whole_page_with_the_tokens_to_join_by() {
    let (addr, _) = serve().await;
    let page = http(addr, "GET", "/counter", None, &[]).await.unwrap();
    assert_eq!(page.status, 200);
    for part in ["<title>Count 0</title>", "<meta name=\"csrf-token\" content=\"", "data-phx-main data-phx-session=\"", "Count: <b>0</b>", "<script defer src=\"/haplak-view/phoenix_live_view.min-"] {
        assert!(page.body.contains(part), "{part:?} missing from {}", page.body);
    }
    // The scripts are fingerprinted, so kept for a year.
    let src = &page.body[page.body.find("/haplak-view/phoenix_live_view.min-").unwrap()..];
    let src = &src[..src.find('"').unwrap()];
    let js = http(addr, "GET", src, None, &[]).await.unwrap();
    assert!(js.status == 200 && js.body.contains("1.2.0-rc.0"));
    assert_eq!((js.header("content-type"), js.header("cache-control")), (Some("text/javascript; charset=utf-8"), Some("public, max-age=31536000, immutable")));
    // Compressed when the browser accepts it.
    for (accept, encoding) in [("gzip, deflate, br", Some("br")), ("gzip", Some("gzip")), ("identity", None)] {
        let (head, body) = raw_get(addr, src, accept).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let got = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-encoding: ").map(String::from));
        assert_eq!(got.as_deref(), encoding, "{accept}");
        let mut plain = Vec::new();
        match encoding {
            Some("br") => brotli::BrotliDecompress(&mut &body[..], &mut plain).unwrap(),
            Some(_) => std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&body[..]), &mut plain).map(|_| ()).unwrap(),
            None => plain = body.clone(),
        }
        assert_eq!(String::from_utf8(plain).unwrap(), js.body, "{accept}");
        if encoding.is_some() {
            assert!(body.len() * 3 < js.body.len(), "{accept}: {} of {} bytes", body.len(), js.body.len());
        }
    }
    // A notice, after the page's container, for when the page loses its server, and the
    // stylesheet that hides it until then.
    assert!(page.body.contains("</div>\n<div class=\"haplak-reconnecting\" role=\"status\" aria-live=\"polite\">Reconnecting…</div>"), "{}", page.body);
    let href = &page.body[page.body.find("<link rel=\"stylesheet\" href=\"/haplak-view/view-").unwrap() + "<link rel=\"stylesheet\" href=\"".len()..];
    let css = http(addr, "GET", &href[..href.find('"').unwrap()], None, &[]).await.unwrap();
    assert_eq!(css.header("content-type"), Some("text/css; charset=utf-8"));
    assert!(css.body.contains("[data-phx-main].phx-client-error + .haplak-reconnecting { display: block;"), "{}", css.body);
    // And puts its text in place of a "Served by" line's.
    assert!(css.body.contains(".haplak-served-by::after {\n  content: var(--haplak-reconnecting);"), "{}", css.body);
    // And one, hidden, for when the page joins a node of another build.
    assert!(page.body.contains("<div class=\"haplak-updated\" role=\"status\" aria-live=\"polite\" hidden>This page has been updated. <button type=\"button\">Reload</button></div>"), "{}", page.body);
    // live_session checks run over HTTP too.
    assert_eq!(http(addr, "GET", "/private", None, &[]).await.unwrap().location(), Some("/counter"));
    let private = http(addr, "GET", "/private", Some(&logged_in("ann")), &[]).await.unwrap();
    assert!(private.body.contains("<main><p class=\"who\">Logged in as ann</p><p>Hello, ann.</p></main>"), "{}", private.body);
    let forged = logged_in("ann").replacen("s=", "s=x", 1);
    assert_eq!(http(addr, "GET", "/private", Some(&forged), &[]).await.unwrap().location(), Some("/counter"));
}

#[tokio::test]
async fn events_change_the_page_and_only_the_change_is_sent() {
    let (addr, _) = serve().await;
    let mut c = LiveClient::connect(addr, "/counter", None).await.unwrap();
    assert!(c.html().contains("Count: <b>0</b>"));
    assert_eq!(c.title(), Some("Count 0"));
    assert_eq!(c.click("inc", &[("by", "2")]).await.unwrap(), Outcome::Stayed);
    assert!(c.html().contains("Count: <b>2</b>"), "{}", c.html());
    assert_eq!(c.title(), Some("Count 2"));
    c.heartbeat().await.unwrap();
}

#[tokio::test]
async fn hooks_send_events_and_hear_them_pushed_back() {
    let (addr, _) = serve().await;
    let mut c = LiveClient::connect(addr, "/counter", None).await.unwrap();
    assert_eq!(c.take_events(), [("counted".to_string(), serde_json::json!({ "count": 0 }))], "pushed while mounting, in the join's reply");
    assert_eq!(c.hook("edited", serde_json::json!({ "html": "<b>Hi</b>" })).await.unwrap(), Outcome::Stayed);
    assert_eq!(c.take_events(), [("saved".to_string(), serde_json::json!({ "length": 9 }))]);
    assert!(c.html().contains("Count: <b>0</b>"), "{}", c.html());
    assert!(c.take_events().is_empty());
}

#[tokio::test]
async fn the_server_pushes_changes_from_elsewhere() {
    let (addr, state) = serve().await;
    let mut c = LiveClient::connect(addr, "/counter", None).await.unwrap();
    let mailbox = state.counters.lock().unwrap().last().cloned().unwrap();
    mailbox.send(Tick(42)).unwrap();
    c.wait_until(Duration::from_secs(5), |h| h.contains("Count: <b>42</b>")).await.unwrap();
    // Once the view has gone, its mailbox says so.
    c.navigate("/form").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(mailbox.send(Tick(1)).is_err());
}

#[tokio::test]
async fn navigation_carries_flash_and_forms_validate_as_you_type() {
    let (addr, _) = serve().await;
    let mut c = LiveClient::connect(addr, "/counter", None).await.unwrap();
    assert_eq!(c.click("go", &[]).await.unwrap(), Outcome::Navigated("/form".into()));
    assert!(c.html().contains("<p class=\"info\">Hello from the counter</p>"), "{}", c.html());

    // An untouched field shows no error; a touched one does.
    c.change("validate", &[("name", "")], "name", &["name"]).await.unwrap();
    assert!(!c.html().contains("class=\"error\""), "{}", c.html());
    c.change("validate", &[("name", "Bo")], "name", &[]).await.unwrap();
    assert!(c.html().contains("<span class=\"error\">at least 3 letters</span>"), "{}", c.html());
    assert!(c.html().contains("value=\"Bo\""));

    assert_eq!(c.submit("save", &[("name", "Bob")]).await.unwrap(), Outcome::Patched("/form?saved=Bob".into()));
    assert!(c.html().contains("Saved Bob") && !c.html().contains("class=\"error\""), "{}", c.html());
    assert_eq!(c.patch("/form?saved=Cy").await.unwrap(), Outcome::Patched("/form?saved=Cy".into()));
    assert!(c.html().contains("Saved Cy"));

    // A URL that follows what is typed isn't visited again by "back".
    for name in ["D", "Di"] {
        assert_eq!(c.click("draft", &[("name", name)]).await.unwrap(), Outcome::Patched(format!("/form?saved={name}")));
    }
    assert!(c.html().contains("Saved Di") && c.url() == "/form?saved=Di", "{}", c.html());
    assert_eq!(c.history().collect::<Vec<_>>(), ["/form?saved=Bob", "/form", "/counter"]);
}

#[tokio::test]
async fn a_patch_between_a_view_s_routes_keeps_the_page() {
    let (addr, _) = serve().await;
    let mut c = LiveClient::connect(addr, "/shelf", None).await.unwrap();
    let patched = |to: &str| Outcome::Patched(to.to_string());
    c.click("type", &[("to", "socks")]).await.unwrap();
    // From a link, and from the server.
    assert_eq!(c.patch("/shelf/7?x=1").await.unwrap(), patched("/shelf/7?x=1"));
    assert!(c.html().contains("Mounted at &quot;&quot;, now show 7, typed socks"), "{}", c.html());
    assert_eq!(c.click("patch", &[("to", "/shelf/new")]).await.unwrap(), patched("/shelf/new"));
    assert!(c.html().contains("now new , typed socks"), "fixed text has the path before a parameter: {}", c.html());
    assert_eq!(c.click("replace-patch", &[("to", "/shelf")]).await.unwrap(), patched("/shelf"));
    assert!(c.html().contains("now  , typed socks"), "{}", c.html());
    assert_eq!(c.history().collect::<Vec<_>>(), ["/shelf/7?x=1", "/shelf"]);

    // Its first render, and its joining, are at the same route.
    let page = http(addr, "GET", "/shelf/new", None, &[]).await.unwrap();
    assert!(page.body.contains("Mounted at &quot;new&quot;, now new ,"), "{}", page.body);
    let new = LiveClient::connect(addr, "/shelf/new", None).await.unwrap();
    assert!(new.html().contains("Mounted at &quot;new&quot;, now new ,"), "{}", new.html());

    // Another view's route is navigated to, and so is its own when asked; another live
    // session's is loaded in full.
    assert_eq!(c.click("navigate", &[("to", "/shelf/9")]).await.unwrap(), Outcome::Navigated("/shelf/9".into()));
    assert!(c.html().contains("Mounted at &quot;show&quot;, now show 9, typed </p>"), "{}", c.html());
    assert_eq!(c.click("patch", &[("to", "/form")]).await.unwrap(), Outcome::Redirected("/form".into()));
    let mut c = LiveClient::connect(addr, "/shelf", None).await.unwrap();
    assert_eq!(c.patch("/shelf/9/count").await.unwrap(), Outcome::Navigated("/shelf/9/count".into()));
    assert!(c.html().contains("Count: <b>0</b>"), "{}", c.html());
}

#[tokio::test]
async fn a_page_that_is_replaced_is_not_gone_back_to() {
    let (addr, _) = serve().await;
    let mut c = LiveClient::connect(addr, "/shelf", None).await.unwrap();
    c.click("navigate", &[("to", "/shelf/1")]).await.unwrap();
    assert_eq!(c.click("replace-navigate", &[("to", "/shelf/2")]).await.unwrap(), Outcome::Navigated("/shelf/2".into()));
    assert_eq!((c.url(), c.history().collect::<Vec<_>>()), ("/shelf/2", vec!["/shelf"]));
    // So too when a patch turns out to be for another view.
    assert_eq!(c.click("replace-patch", &[("to", "/shelf/2/count")]).await.unwrap(), Outcome::Navigated("/shelf/2/count".into()));
    assert_eq!((c.url(), c.history().collect::<Vec<_>>()), ("/shelf/2/count", vec!["/shelf"]));
}

#[tokio::test]
async fn where_handle_params_goes_on_to_is_followed() {
    let (addr, _) = serve().await;
    let mut c = LiveClient::connect(addr, "/shelf", None).await.unwrap();
    // The page passed through isn't gone back to, whether a link or the server went there.
    assert_eq!(c.patch("/shelf/moved").await.unwrap(), Outcome::Patched("/shelf/8".into()));
    assert!(c.html().contains("now show 8,"), "{}", c.html());
    assert_eq!(c.click("patch", &[("to", "/shelf/moved")]).await.unwrap(), Outcome::Patched("/shelf/8".into()));
    assert_eq!(c.history().collect::<Vec<_>>(), ["/shelf/8", "/shelf"]);
    // One that goes on for ever is stopped.
    assert_eq!(c.click("patch", &[("to", "/shelf/restless")]).await.unwrap(), Outcome::Patched("/shelf/restless".into()));
    assert!(c.html().contains("now show restless,"), "{}", c.html());
    // On to another view: the page left can still be gone back to, as the click added to the
    // history, though handle_params would replace where it was.
    assert_eq!(c.click("patch", &[("to", "/shelf/gone")]).await.unwrap(), Outcome::Navigated("/shelf/1/count".into()));
    assert_eq!(c.history().next(), Some("/shelf/restless"));
}

#[tokio::test]
async fn another_live_session_needs_a_full_page_load() {
    let (addr, _) = serve().await;
    let ann = logged_in("ann");
    let mut c = LiveClient::connect(addr, "/counter", Some(&ann)).await.unwrap();
    // The join is refused ("unauthorized"), so the client loads the page in full instead.
    assert_eq!(c.navigate("/private").await.unwrap(), Outcome::Redirected("/private".into()));
    // Connected, the session comes from the upgrade's cookie, and the app
    // layout is part of the live render.
    let p = LiveClient::connect(addr, "/private", Some(&ann)).await.unwrap();
    assert!(p.html().contains("<main><p class=\"who\">Logged in as ann</p><p>Hello, ann.</p></main>"), "{}", p.html());
}

/// The value of the page's `_csrf_token` field.
fn form_token(html: &str) -> &str {
    html.split("name=\"_csrf_token\" value=\"").nth(1).unwrap().split('"').next().unwrap()
}

#[tokio::test]
async fn a_form_carries_a_token_its_route_accepts() {
    let (addr, _) = serve().await;
    let first = http(addr, "GET", "/counter", None, &[]).await.unwrap().body;
    assert!(csrf_valid(SECRET, form_token(&first)), "on the page as first served");
    let mut c = LiveClient::connect(addr, "/counter", None).await.unwrap();
    let live = c.html();
    assert!(csrf_valid(SECRET, form_token(&live)), "and once live");
    c.click("inc", &[("by", "2")]).await.unwrap();
    assert_eq!(c.html(), live.replace("<b>0</b>", "<b>2</b>"), "an event leaves the token as it was");
}

#[tokio::test]
async fn sockets_from_other_sites_or_without_a_token_are_refused() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let (addr, _) = serve().await;
    let page = http(addr, "GET", "/counter", None, &[]).await.unwrap().body;
    let i = page.find("csrf-token\" content=\"").unwrap() + "csrf-token\" content=\"".len();
    let csrf = &page[i..i + page[i..].find('"').unwrap()];
    let attempt = |origin: &str, token: &str| {
        let mut req = format!("ws://{addr}/live/websocket?_csrf_token={token}&vsn=2.0.0").into_client_request().unwrap();
        req.headers_mut().insert("Origin", origin.parse().unwrap());
        tokio_tungstenite::connect_async(req)
    };
    assert!(attempt(&format!("http://{addr}"), csrf).await.is_ok());
    assert!(attempt("http://evil.example", csrf).await.is_err(), "another origin");
    assert!(attempt(&format!("http://{addr}"), "forged").await.is_err(), "a bad CSRF token");
}

#[tokio::test]
async fn views_can_count_the_open_websockets_on_a_timer() {
    let (addr, _) = serve().await;
    let mut a = LiveClient::connect(addr, "/connections", None).await.unwrap();
    assert!(a.html().contains("<p>1 open</p>"), "{}", a.html());
    let b = LiveClient::connect(addr, "/counter", None).await.unwrap();
    a.wait_until(Duration::from_secs(5), |h| h.contains("<p>2 open</p>")).await.unwrap();
    drop(b);
    a.wait_until(Duration::from_secs(5), |h| h.contains("<p>1 open</p>")).await.unwrap();
}

/// A GET with `Accept-Encoding`, as raw bytes: the head, and the body (the
/// server closes the connection, so no chunking).
async fn raw_get(addr: SocketAddr, path: &str, accept: &str) -> (String, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    tcp.write_all(format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nAccept-Encoding: {accept}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tcp.read_to_end(&mut raw).await.unwrap();
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    (String::from_utf8_lossy(&raw[..end]).into_owned(), raw[end + 4..].to_vec())
}

#[tokio::test]
async fn errors_get_a_page_in_the_layout_and_panics_are_reported() {
    let (addr, state) = serve().await;
    // An unknown path, and a bare status from a handler: haplak-view's page.
    for (path, status, says) in [("/nowhere", 404, "There&#39;s no such page."), ("/gone", 410, "There&#39;s no such page.")] {
        let r = http(addr, "GET", path, None, &[]).await.unwrap();
        assert_eq!(r.status, status, "{path}");
        assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"), "{path}");
        assert_eq!(r.header("cache-control"), Some("no-store"), "{path}");
        assert!(r.body.contains("<!doctype html>") && r.body.contains("<title>Error</title>") && r.body.contains(says), "{path}: {}", r.body);
        // Which node drew it, as the app's layout says on live pages.
        assert!(r.body.contains("<p class=\"haplak-served-by\">Served by ev</p>"), "{path}: {}", r.body);
    }
    // In the visitor's language.
    let fr = http_with(addr, "/nowhere", "Accept-Language: fr").await;
    assert!(fr.contains("Cette page n&#39;existe pas.") && fr.contains("Servi par ev"), "{fr}");
    // A reply that says why is left alone.
    let busy = http(addr, "GET", "/busy", None, &[]).await.unwrap();
    assert_eq!((busy.status, busy.body.as_str()), (503, "busy\n"));
    assert!(state.reports.reports().is_empty());

    // A panicking handler: a 500 page, and a report, with the path and who.
    let r = http(addr, "GET", "/explode?token=secret", Some(&logged_in("ann")), &[]).await.unwrap();
    assert_eq!(r.status, 500);
    assert!(r.body.contains("Something went wrong. It has been reported."), "{}", r.body);
    let reports = state.reports.reports();
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert_eq!(report.panic.message, "kaboom");
    assert!(report.panic.location.as_deref().is_some_and(|l| l.contains("socket.rs")), "{report:?}");
    assert!(!report.panic.backtrace.is_empty());
    assert_eq!((report.path.as_deref(), report.route.as_deref(), report.user.as_deref()), (Some("/explode"), Some("/explode"), Some("ann")), "never the query");
    assert!(report.journal("test").starts_with("test: panicked at "));
}

#[tokio::test]
async fn a_view_that_panics_is_rejoined_and_the_socket_lives_on() {
    let (addr, state) = serve().await;
    let mut c = LiveClient::connect(addr, "/counter", None).await.unwrap();
    c.click("inc", &[("by", "2")]).await.unwrap();
    // The event panics: the client is told, the view dropped, the socket kept.
    assert_eq!(c.click("boom", &[]).await, Err(format!("event: {}", haplak_view::testing::CRASHED)));
    let reports = state.reports.reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].panic.message, "the counter blew up at 2");
    assert_eq!((reports[0].path.as_deref(), reports[0].route.as_deref()), (Some("/counter"), Some("/counter")));
    c.heartbeat().await.unwrap();
    // Joining again mounts it afresh, on the same socket.
    assert_eq!(c.rejoin().await, Ok(Outcome::Stayed));
    assert!(c.html().contains("Count: <b>0</b>"), "{}", c.html());
    c.click("inc", &[("by", "3")]).await.unwrap();
    assert!(c.html().contains("Count: <b>3</b>"));
    // A letter that panics is reported too, and the view goes the same way.
    let mailbox = state.counters.lock().unwrap().last().cloned().unwrap();
    let _ = mailbox.send(Boom);
    assert!(c.click("inc", &[("by", "1")]).await.is_err(), "the view has gone");
    assert_eq!(state.reports.reports().len(), 2);
    assert_eq!(state.reports.reports()[1].panic.message, "a letter blew the counter up");
    assert_eq!(c.rejoin().await, Ok(Outcome::Stayed));
}

/// A GET with one extra header, as text.
async fn http_with(addr: SocketAddr, path: &str, header: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    tcp.write_all(format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n{header}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tcp.read_to_end(&mut raw).await.unwrap();
    String::from_utf8_lossy(&raw).into_owned()
}

#[tokio::test]
async fn a_page_drawn_by_another_build_is_told_so_when_it_joins() {
    let (addr, _) = serve().await;
    // This build's page: its scripts and stylesheet are this node's, so nothing is said.
    let mut c = LiveClient::connect(addr, "/counter", None).await.unwrap();
    assert!(c.tracked().iter().any(|u| u.contains("/haplak-view/app-")) && c.tracked().iter().any(|u| u.contains("/haplak-view/view-")), "{:?}", c.tracked());
    assert!(!c.take_events().iter().any(|(e, _)| e == "haplak:stale"));
    // Another build's (a fingerprint this node doesn't serve): it still joins, and is told.
    let mut old = c.tracked().to_vec();
    old.push(format!("http://{addr}/haplak-view/app-000000000000.js"));
    c.track_static(old);
    assert_eq!(c.rejoin().await.unwrap(), Outcome::Stayed);
    assert!(c.html().contains("Count: <b>0</b>"), "{}", c.html());
    assert!(c.take_events().iter().any(|(e, p)| e == "haplak:stale" && *p == serde_json::json!({})));
    // Files that aren't the node's to judge (another host's) say nothing.
    c.track_static(vec!["https://cdn.example.net/haplak-view/app-000000000000.js".into()]);
    c.rejoin().await.unwrap();
    assert!(!c.take_events().iter().any(|(e, _)| e == "haplak:stale"));
}

/// A node that can't serve tells its pages to leave, but they keep their sockets, as do new ones,
/// until they find another node, or it serves again; one that is stopping tells them, then closes
/// their sockets, spread over two seconds, and refuses new ones.
#[tokio::test]
async fn pages_told_to_leave_are_sent_why_and_new_ones_refused() {
    let state = Arc::new(Demo::default());
    let cookie = sessions();
    let pages = cookie.pages().clone();
    let live = Live::new(state, SECRET).session_cookie(cookie).live_session(LiveSession::new("public").live::<Counter>("/counter"));
    assert_eq!((live.pages().open(), live.pages().leaving()), (0, None), "the cookie's pages are the app's");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, live.router()).await });

    let mut a = LiveClient::connect(addr, "/counter", None).await.unwrap();
    let mut b = LiveClient::connect(addr, "/counter", None).await.unwrap();
    assert_eq!(pages.open(), 2);
    let began = std::time::Instant::now();
    pages.leave(Leave::CannotServe);
    assert_eq!(a.told_to_leave(Duration::from_secs(5)).await.unwrap(), "cannot-serve");
    assert_eq!(b.told_to_leave(Duration::from_secs(5)).await.unwrap(), "cannot-serve");
    assert!(began.elapsed() < Duration::from_millis(500), "at once, not over the spread: {:?}", began.elapsed());
    // Both still work, and a new page is taken, and told the same.
    a.click("inc", &[("by", "1")]).await.unwrap();
    assert!(a.html().contains("Count: <b>1</b>"), "{}", a.html());
    let mut c = LiveClient::connect(addr, "/counter", None).await.unwrap();
    assert_eq!(c.told_to_leave(Duration::from_secs(5)).await.unwrap(), "cannot-serve");
    assert_eq!(pages.open(), 3);
    // It serves again: they're told that they may stay.
    pages.stay();
    for page in [&mut a, &mut b, &mut c] {
        page.told_to_stay(Duration::from_secs(1)).await.unwrap();
    }
    // Stopping, whether or not it could serve: each is told, and closed.
    pages.leave(Leave::CannotServe);
    assert_eq!(b.told_to_leave(Duration::from_secs(5)).await.unwrap(), "cannot-serve");
    pages.leave(Leave::Stopping);
    assert_eq!(b.told_to_leave(Duration::from_secs(5)).await.unwrap(), "stopping");
    assert!(pages.closed(Duration::from_secs(3)).await, "all closed");
    let refused = LiveClient::connect(addr, "/counter", None).await.err().unwrap();
    assert!(refused.contains("503"), "{refused}");
}

/// Shows the host the page is at, as links made from it would name it.
#[derive(Template)]
#[template("tests/where.heex")]
struct Where {
    host: String,
}

#[haplak_view::async_trait]
impl LiveView<Demo> for Where {
    async fn mount(ctx: &mut LiveContext<Demo>, _params: &Params) -> Result<Self, Refusal> {
        Ok(Where { host: ctx.host().unwrap_or("").to_string() })
    }

    fn render(&self, ctx: &LiveContext<Demo>) -> Rendered {
        ctx.render(self)
    }
}

/// A page moving to another node opens its socket at another of the app's names, where its
/// cookie isn't sent: its ticket carries the session there, and the node answers with the
/// `phoenix` protocol. Without a ticket, or from or to a name not the app's, it's refused; with
/// another session's ticket, the page reloads.
#[tokio::test]
async fn a_socket_at_another_name_brings_its_session_in_a_ticket() {
    let state = Arc::new(Demo::default());
    let live = Live::new(state, SECRET).session_cookie(sessions()).live_session(LiveSession::new("public").live::<Where>("/where")).live_session(
        LiveSession::new("private")
            .on_mount(async |ctx: &mut LiveContext<Demo>| if ctx.session().contains_key("user") { Ok(()) } else { Err(Refusal::Redirect("/where".into())) })
            .live::<Private>("/private"),
    );
    live.pages().set_rehome(Rehome {
        live: Some("live.shop.example".into()),
        names: vec!["shop.example".into()],
        nodes: vec!["node1.shop.example".into()],
        ..Rehome::default()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, live.router()).await });
    let ann = logged_in("ann");
    let page = http(addr, "GET", "/private", Some(&ann), &[]).await.unwrap();
    let ticket = page_ticket(&page.body).expect("the page carries a ticket");
    assert!(page.body.contains("&quot;live&quot;:&quot;live.shop.example&quot;"), "and where to move: {}", page.body);

    // A fresh name, and a node's: the session from the ticket, the page's host, `phoenix`.
    let c = LiveClient::connect_moved(addr, "/private", Some(&ann), "shop.example", "t17982750.live.shop.example", Some(&ticket)).await.unwrap();
    assert!(c.html().contains("Hello, ann."), "{}", c.html());
    assert_eq!(c.protocol(), Some("phoenix"));
    let w = LiveClient::connect_moved(addr, "/where", Some(&ann), "shop.example", "node1.shop.example", Some(&ticket)).await.unwrap();
    assert!(w.html().contains("At shop.example."), "the page's host, not the node's: {}", w.html());
    // The page's own name: the cookie, as before.
    let own = LiveClient::connect(addr, "/private", Some(&ann)).await.unwrap();
    assert_eq!(own.protocol(), None);

    // No ticket, a forged one, or one signed for something else: refused.
    let forged = format!("{ticket}x");
    for t in [None, Some(forged.as_str()), Some(ann.trim_start_matches("s="))] {
        let refused = LiveClient::connect_moved(addr, "/private", Some(&ann), "shop.example", "t1.live.shop.example", t).await.err().unwrap();
        assert!(refused.contains("403"), "{t:?}: {refused}");
    }
    // From a page not the app's (staging's), or to a name that isn't a node's: refused.
    for (from, to) in [("staging.shop.example", "t1.live.shop.example"), ("shop.example", "staging.shop.example")] {
        let refused = LiveClient::connect_moved(addr, "/private", Some(&ann), from, to, Some(&ticket)).await.err().unwrap();
        assert!(refused.contains("403"), "{from} to {to}: {refused}");
    }

    // A page drawn for nobody, moving with ann's ticket (logged in since, in another tab): the
    // page reloads, rather than show the wrong person's page.
    let refused = LiveClient::connect_moved(addr, "/where", None, "shop.example", "t2.live.shop.example", Some(&ticket)).await.err().unwrap();
    assert!(refused.contains("unauthorized"), "{refused}");
}

/// A cluster on one machine, which knows its nodes as `127.0.0.1:<port>`: a page opened at
/// `localhost` moves too, with its session, but only from a node's port, and only to a node.
#[tokio::test]
async fn a_page_at_localhost_moves_with_its_session_on_one_machine() {
    let live = Live::new(Arc::new(Demo::default()), SECRET).session_cookie(sessions()).live_session(
        LiveSession::new("private")
            .on_mount(async |ctx: &mut LiveContext<Demo>| if ctx.session().contains_key("user") { Ok(()) } else { Err(Refusal::Redirect("/where".into())) })
            .live::<Private>("/private"),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let here = addr.to_string();
    let other = if addr.port() == 8081 { 8082 } else { 8081 }; // the node whose page moves: it needn't be up
    live.pages().set_rehome(Rehome { hosts: vec![here.clone(), format!("127.0.0.1:{other}")], ..Rehome::default() });
    tokio::spawn(async move { axum::serve(listener, live.router()).await });
    let ann = logged_in("ann");
    let page = http(addr, "GET", "/private", Some(&ann), &[]).await.unwrap().body;
    let csrf = page.split("csrf-token\" content=\"").nth(1).unwrap().split('"').next().unwrap();
    let ticket = page_ticket(&page).unwrap();
    let question = serde_json::json!({"csrf": csrf, "ticket": ticket}).to_string();

    let from = format!("localhost:{other}");
    assert_eq!(ask(addr, &format!("http://{from}"), &here, &question).await, (200, r#"{"ready":"come"}"#.to_string(), true));
    // No cookie: only the ticket says who it is.
    let c = LiveClient::connect_moved(addr, "/private", Some(&ann), &from, &here, Some(&ticket)).await.unwrap();
    assert!(c.html().contains("Hello, ann."), "{}", c.html());
    let refused = LiveClient::connect_moved(addr, "/private", Some(&ann), &from, &here, None).await.err().unwrap();
    assert!(refused.contains("403"), "without its ticket: {refused}");
    // Another program's page on this machine isn't the app's.
    assert_eq!(ask(addr, "http://localhost:1", &here, &question).await.0, 403);
    let refused = LiveClient::connect_moved(addr, "/private", Some(&ann), "localhost:1", &here, Some(&ticket)).await.err().unwrap();
    assert!(refused.contains("403"), "{refused}");
}

/// Asks as a page's script does, from a page at `origin`, whether to come to `host`: the status,
/// the answer, and whether the page may read it.
async fn ask(addr: SocketAddr, origin: &str, host: &str, question: &str) -> (u16, String, bool) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let head = format!("POST /live/ready HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", question.len());
    tcp.write_all((head + question).as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tcp.read_to_end(&mut raw).await.unwrap();
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let head = head.to_ascii_lowercase();
    let readable = origin == format!("http://{host}") || head.contains(&format!("access-control-allow-origin: {origin}\r\n"));
    (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_string(), readable)
}

/// A page asks over HTTP whether a node would take its socket: the answer is what the socket
/// then finds, only the app's own pages may read it, and it says when a page is too old.
#[tokio::test]
async fn a_page_can_ask_whether_to_come_and_the_socket_agrees() {
    let live = Live::new(Arc::new(Demo::default()), SECRET).session_cookie(sessions()).live_session(LiveSession::new("public").live::<Where>("/where"));
    live.pages().set_rehome(Rehome { live: Some("live.shop.example".into()), names: vec!["shop.example".into()], ..Rehome::default() });
    let pages = live.pages().clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, live.router()).await });
    let page = http(addr, "GET", "/where", None, &[]).await.unwrap().body;
    let csrf = page.split("csrf-token\" content=\"").nth(1).unwrap().split('"').next().unwrap();
    let ticket = page_ticket(&page).unwrap();
    let (own, here) = (format!("http://{addr}"), addr.to_string());
    let come = |t: Option<&str>| serde_json::json!({"csrf": csrf, "ticket": t}).to_string();
    let answer = |a: &str| (200, format!(r#"{{"ready":"{a}"}}"#), true);

    // At the page's own address: its token decides, and no ticket is needed.
    assert_eq!(ask(addr, &own, &here, &come(None)).await, answer("come"));
    let old = haplak_view::pure::token::Signer::new(b"the secret before").sign("csrf", &serde_json::json!({}), 1_798_477_743);
    for token in [old.as_str(), "forged", ""] {
        assert_eq!(ask(addr, &own, &here, &serde_json::json!({"csrf": token}).to_string()).await, answer("old"), "{token}");
    }
    // At a fresh name: the ticket too, and the page there may read the answer. The socket agrees.
    let (from, fresh) = ("http://shop.example", "t5.live.shop.example");
    for (t, says) in [(Some(ticket.as_str()), "come"), (Some("forged"), "old"), (None, "old")] {
        assert_eq!(ask(addr, from, fresh, &come(t)).await, answer(says), "{t:?}");
        let socket = LiveClient::connect_moved(addr, "/where", None, "shop.example", fresh, t).await;
        assert_eq!(socket.is_ok(), says == "come", "{t:?}");
    }
    // Another site, or a name that isn't the app's: refused, and not to be read.
    for (from, to) in [("http://evil.example", here.as_str()), ("http://evil.example", fresh), (from, "staging.shop.example")] {
        let (status, _, readable) = ask(addr, from, to, &come(Some(&ticket))).await;
        assert_eq!((status, readable), (403, false), "{from} to {to}");
    }
    // Not a question, or too long a one.
    assert_eq!(ask(addr, &own, &here, "hello").await.0, 400);
    assert_eq!(ask(addr, &own, &here, &" ".repeat(9000)).await.0, 413);
    // A node that can't serve, which would take the page; and one that's stopping.
    pages.leave(Leave::CannotServe);
    assert_eq!(ask(addr, &own, &here, &come(None)).await, answer("limited"));
    assert!(LiveClient::connect(addr, "/where", None).await.is_ok());
    pages.leave(Leave::Stopping);
    assert_eq!(ask(addr, &own, &here, &come(None)).await, answer("away"));
    pages.stay();
    assert_eq!(ask(addr, &own, &here, &come(None)).await, answer("come"));
}

/// The node's figures, for `/metrics`: each socket that comes back after its page lost one, by
/// why (as the page says) and by the name it came back at; and the round trips its pings time.
#[tokio::test]
async fn sockets_that_come_back_are_counted_and_their_round_trips_timed() {
    use haplak_view::pure::figures::{By, Why};
    let live = Live::new(Arc::new(Demo::default()), SECRET).session_cookie(sessions()).live_session(LiveSession::new("public").live::<Where>("/where"));
    live.pages().set_rehome(Rehome { live: Some("live.shop.example".into()), names: vec!["shop.example".into()], ..Rehome::default() });
    let pages = live.pages().clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, live.router()).await });
    let ann = logged_in("ann");
    let page = http(addr, "GET", "/where", Some(&ann), &[]).await.unwrap();
    let ticket = page_ticket(&page.body).unwrap();

    let mut first = LiveClient::connect(addr, "/where", Some(&ann)).await.unwrap();
    let _own = LiveClient::connect_back(addr, "/where", Some(&ann), None, "stopping", 1).await.unwrap();
    let _fresh = LiveClient::connect_back(addr, "/where", Some(&ann), Some(("shop.example", "t5.live.shop.example", Some(&ticket))), "lost", 3).await.unwrap();
    let _odd = LiveClient::connect_back(addr, "/where", Some(&ann), None, "bored", 1).await.unwrap();
    let f = pages.figures();
    let count = |why, by| f.moves.iter().find(|m| m.why == why && m.by == by).map(|m| (m.sockets, m.tries)).unwrap();
    assert_eq!(count(Why::Stopping, By::Own), (1, 1));
    assert_eq!(count(Why::Lost, By::Fresh), (1, 3));
    assert_eq!(f.moves.iter().map(|m| m.sockets).sum::<u64>(), 2, "not the first socket, nor a reason the node doesn't know");

    // The first ping comes a second after the socket opens; the client answers it as it reads.
    let began = std::time::Instant::now();
    while pages.figures().rtt_count == 0 {
        assert!(began.elapsed() < Duration::from_secs(5), "no round trip timed");
        first.heartbeat().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let f = pages.figures();
    assert!(f.rtt_sum_seconds < 1.0, "{f:?}");
    assert_eq!(f.rtt_buckets.last().unwrap().1, f.rtt_count);
}

/// A heartbeat (the page's probe) is answered as it arrives, though a handler is busy, so a page
/// probing its node doesn't leave a healthy one; the handler's answer still comes in turn.
#[tokio::test]
async fn a_heartbeat_is_answered_while_a_handler_is_busy() {
    let (addr, _) = serve().await;
    let mut c = LiveClient::connect(addr, "/counter", None).await.unwrap();
    c.click_later("slow", &[]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let began = std::time::Instant::now();
    c.heartbeat().await.unwrap();
    let took = began.elapsed();
    assert!(took < Duration::from_millis(500), "{took:?}");
    let began = std::time::Instant::now();
    c.click("inc", &[]).await.unwrap();
    assert!(began.elapsed() > Duration::from_millis(800), "behind the slow click, in turn");
    assert!(c.html().contains("1"), "{}", c.html());
}

/// Closing the pages of a session that has ended: only those, which do nothing more from then on,
/// and `on_mount` decides what becomes of them as they connect again.
#[tokio::test]
async fn pages_whose_session_has_ended_are_closed_and_do_nothing_more() {
    let (addr, state, pages) = serve_with_pages().await;
    let (ann, bob) = (logged_in("ann"), logged_in("bob"));
    let mut anns = LiveClient::connect(addr, "/private", Some(&ann)).await.unwrap();
    // On a page anyone may see, too.
    let mut counter = LiveClient::connect(addr, "/counter", Some(&ann)).await.unwrap();
    let mut bobs = LiveClient::connect(addr, "/counter", Some(&bob)).await.unwrap();
    let mut nobodys = LiveClient::connect(addr, "/counter", None).await.unwrap();
    let letters = state.counters.lock().unwrap().iter().find(|m| m.send(Tick(0)).is_ok()).cloned().unwrap();
    counter.click("inc", &[("by", "1")]).await.unwrap();

    state.barred.lock().unwrap().push("ann".into());
    // A page that was open is refused so that the browser loads it again at once, for the reason.
    let mut again = LiveClient::connect(addr, "/private", Some(&logged_in("cyd"))).await.unwrap();
    state.barred.lock().unwrap().push("cyd".into());
    assert!(again.rejoin().await.unwrap_err().contains("\"reason\":\"unauthorized\""));
    assert_eq!(http(addr, "GET", "/private", Some(&logged_in("cyd")), &[]).await.unwrap().status, 403);
    let is_ann = |s: &Session| s.get("user").is_some_and(|u| u == "ann");
    assert_eq!(pages.close_where(is_ann), 2);
    // An event sent before the page hears of it has no answer.
    counter.click_later("inc", &[("by", "1")]).await.unwrap();
    let began = std::time::Instant::now();
    assert_eq!(counter.told_to_leave(Duration::from_secs(5)).await.unwrap(), "ended");
    assert!(began.elapsed() > Duration::from_millis(500), "a moment later, for a new cookie to arrive: {:?}", began.elapsed());
    assert_eq!(anns.told_to_leave(Duration::from_secs(5)).await.unwrap(), "ended");
    assert_eq!(letters.send(Tick(1)), Err(haplak_view::Gone), "its view has gone");

    // The others carry on.
    for c in [&mut bobs, &mut nobodys] {
        c.click("inc", &[("by", "3")]).await.unwrap();
        assert!(c.html().contains("Count: <b>3</b>"), "{}", c.html());
    }
    assert_eq!(pages.close_where(is_ann), 0, "no longer listed");
    assert!(LiveClient::connect(addr, "/private", Some(&ann)).await.is_err(), "refused as it mounts again");
    LiveClient::connect(addr, "/counter", Some(&ann)).await.unwrap();
}

/// A page's socket, driven by hand, from `client` (as a PROXY header, say, would give it).
type Raw = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Serves the counter with `limits`; each client's address is the one its `x-client` header says.
async fn serve_limited(limits: SocketLimits) -> SocketAddr {
    use axum::extract::{ConnectInfo, Request};
    let live = Live::new(Arc::new(Demo::default()), SECRET).socket_limits(limits).live_session(LiveSession::new("public").live::<Counter>("/counter"));
    let client = axum::middleware::from_fn(|mut req: Request, next: axum::middleware::Next| {
        if let Some(ip) = req.headers().get("x-client").and_then(|v| v.to_str().ok()?.parse::<std::net::IpAddr>().ok()) {
            req.extensions_mut().insert(ConnectInfo(SocketAddr::new(ip, 1234)));
        }
        next.run(req)
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, live.router().layer(client)).await });
    addr
}

/// What's between `before` and the next `"` in `page`.
fn between(page: &str, before: &str) -> String {
    let i = page.find(before).unwrap() + before.len();
    page[i..i + page[i..].find('"').unwrap()].to_string()
}

async fn raw(addr: SocketAddr, page: &str, client: &str) -> Result<Raw, u16> {
    use tokio_tungstenite::tungstenite::{Error, client::IntoClientRequest};
    let mut req = format!("ws://{addr}/live/websocket?_csrf_token={}&vsn=2.0.0", between(page, "csrf-token\" content=\"")).into_client_request().unwrap();
    req.headers_mut().insert("Origin", format!("http://{addr}").parse().unwrap());
    req.headers_mut().insert("x-client", client.parse().unwrap());
    match tokio_tungstenite::connect_async(req).await {
        Ok((ws, _)) => Ok(ws),
        Err(Error::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("{e}"),
    }
}

/// Sends a message on `topic`, and gives the answer's status: `None` if the socket has closed.
async fn tell(ws: &mut Raw, topic: &str, event: &str, payload: serde_json::Value) -> Option<String> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as Ws;
    let _ = ws.send(Ws::Text(serde_json::json!(["1", "9", topic, event, payload]).to_string().into())).await;
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next()).await.expect("an answer") {
            Some(Ok(Ws::Text(t))) => {
                let reply: serde_json::Value = serde_json::from_str(&t).unwrap();
                if reply[1] == "9" {
                    return Some(reply[4]["status"].as_str().unwrap().to_string());
                }
            }
            Some(Ok(Ws::Close(_))) | Some(Err(_)) | None => return None,
            Some(Ok(_)) => {}
        }
    }
}

#[tokio::test]
async fn a_socket_takes_messages_and_views_up_to_its_limits() {
    let addr = serve_limited(SocketLimits { message_bytes: 10_000, views: 2, ..SocketLimits::default() }).await;
    // Three pages, each with a view to join.
    let mut views = Vec::new();
    for _ in 0..3 {
        let page = http(addr, "GET", "/counter", None, &[]).await.unwrap().body;
        let join = serde_json::json!({ "session": between(&page, "data-phx-session=\""), "url": format!("http://{addr}/counter"), "params": {} });
        views.push((format!("lv:{}", between(&page, "<div id=\"")), join, page));
    }
    let mut ws = raw(addr, &views[0].2, "192.0.2.1").await.unwrap();
    let mut said = Vec::new();
    for (topic, join, _) in [&views[0], &views[1], &views[2], &views[0]] {
        said.push(tell(&mut ws, topic, "phx_join", join.clone()).await.unwrap());
    }
    assert_eq!(said, ["ok", "ok", "error", "ok"], "a third is refused, and one joined may join again");
    tell(&mut ws, &views[0].0, "phx_leave", serde_json::json!({})).await;
    assert_eq!(tell(&mut ws, &views[2].0, "phx_join", views[2].1.clone()).await.as_deref(), Some("ok"), "in the room it left");

    let form = |n: usize| serde_json::json!({ "type": "form", "event": "nothing", "value": format!("a={}", "x".repeat(n)) });
    assert_eq!(tell(&mut ws, &views[1].0, "event", form(9_000)).await.as_deref(), Some("ok"));
    assert_eq!(tell(&mut ws, &views[1].0, "event", form(11_000)).await, None, "closed");
}

#[tokio::test]
async fn a_network_has_only_so_many_sockets() {
    let addr = serve_limited(SocketLimits { per_network: 2, ..SocketLimits::default() }).await;
    let page = http(addr, "GET", "/counter", None, &[]).await.unwrap().body;
    let ready = async |client: &str| {
        let body = serde_json::json!({ "csrf": between(&page, "csrf-token\" content=\"") }).to_string();
        let head = format!("POST /live/ready HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nx-client: {client}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tcp.write_all(head.as_bytes()).await.unwrap();
        let mut said = String::new();
        tcp.read_to_string(&mut said).await.unwrap();
        said.contains("\"come\"")
    };
    let first = raw(addr, &page, "2001:db8::1").await.unwrap();
    assert!(ready("2001:db8::9").await);
    let _second = raw(addr, &page, "2001:db8::2").await.unwrap();
    assert_eq!(raw(addr, &page, "2001:db8::3").await.err(), Some(429));
    assert!(!ready("2001:db8::3").await, "nor is it told to come");
    assert!(raw(addr, &page, "192.0.2.1").await.is_ok(), "another network");
    let mut here = Vec::new();
    for _ in 0..3 {
        here.push(raw(addr, &page, "127.0.0.1").await.unwrap());
    }
    drop(first);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while raw(addr, &page, "2001:db8::3").await.is_err() {
        assert!(tokio::time::Instant::now() < deadline, "one has closed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// One that asks and asks, and never reads the answers.
#[tokio::test]
async fn a_client_that_stops_reading_is_cut_off() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message as Ws;
    let addr = serve_limited(SocketLimits { waiting: 8, ..SocketLimits::default() }).await;
    let page = http(addr, "GET", "/counter", None, &[]).await.unwrap().body;
    let mut ws = raw(addr, &page, "192.0.2.1").await.unwrap();
    // Each answer names its topic, so they fill what the system holds for the socket.
    let topic = "t".repeat(200_000);
    let ask = serde_json::json!(["1", "2", topic, "event", {}]).to_string();
    let heartbeat = serde_json::json!([null, "2", "phoenix", "heartbeat", {}]).to_string();
    let cut = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if ws.send(Ws::Text(ask.clone().into())).await.is_err() || ws.send(Ws::Text(heartbeat.clone().into())).await.is_err() {
                return;
            }
        }
    });
    assert!(cut.await.is_ok(), "it was never cut off");
}
