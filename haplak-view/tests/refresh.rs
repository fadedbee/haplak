//! `refresh`: whatever asks for one, and however often, at most one waits; none is lost; and a
//! component has its own.

use haplak_view::testing::LiveClient;
use haplak_view::{Gone, Live, LiveComponent, LiveContext, LiveSession, LiveView, Mailbox, Params, Refusal, Rendered, Template};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

const SOON: Duration = Duration::from_secs(5);

/// What the pages show, and how they're told that it has changed.
struct App {
    n: Mutex<u32>,
    page: Mutex<Option<Mailbox>>,
    part: Mutex<Option<Mailbox>>,
    /// A refresh of the page says when it has begun, and waits to be let through.
    begun: Semaphore,
    through: Semaphore,
}

impl App {
    fn set(&self, n: u32) {
        *self.n.lock().unwrap() = n;
    }

    fn refresh(&self, mailbox: &Mutex<Option<Mailbox>>) -> Result<(), Gone> {
        mailbox.lock().unwrap().as_ref().unwrap().refresh()
    }
}

#[derive(Template)]
#[template("tests/refreshed.heex")]
struct Page {
    n: u32,
    refreshes: u32,
}

#[haplak_view::async_trait]
impl LiveView<App> for Page {
    async fn mount(ctx: &mut LiveContext<App>, _: &Params) -> Result<Self, Refusal> {
        *ctx.state().page.lock().unwrap() = ctx.mailbox();
        Ok(Page { n: *ctx.state().n.lock().unwrap(), refreshes: 0 })
    }

    async fn refresh(&mut self, ctx: &mut LiveContext<App>) {
        let app = ctx.state();
        self.n = *app.n.lock().unwrap();
        self.refreshes += 1;
        app.begun.add_permits(1);
        app.through.acquire().await.unwrap().forget();
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}

#[derive(Template)]
#[template("tests/refreshed_part.heex")]
struct Part {
    n: u32,
    refreshes: u32,
}

#[haplak_view::async_trait]
impl LiveComponent<App> for Part {
    type Assigns = ();

    async fn mount(ctx: &mut LiveContext<App>, _: ()) -> Self {
        *ctx.state().part.lock().unwrap() = ctx.mailbox();
        Part { n: *ctx.state().n.lock().unwrap(), refreshes: 0 }
    }

    async fn update(&mut self, _: &mut LiveContext<App>, _: ()) {}

    async fn refresh(&mut self, ctx: &mut LiveContext<App>) {
        self.n = *ctx.state().n.lock().unwrap();
        self.refreshes += 1;
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        ctx.render(self)
    }
}

async fn serve() -> (SocketAddr, Arc<App>) {
    let app = Arc::new(App { n: Mutex::new(0), page: Mutex::default(), part: Mutex::default(), begun: Semaphore::new(0), through: Semaphore::new(0) });
    let live = Live::new(app.clone(), b"a secret for the refresh tests, long enough").live_session(LiveSession::new("main").live::<Page>("/"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, live.router()).await.unwrap() });
    (addr, app)
}

#[tokio::test]
async fn what_changes_during_a_refresh_causes_exactly_one_more() {
    let (addr, app) = serve().await;
    let mut c = LiveClient::connect(addr, "/", None).await.unwrap();
    app.set(1);
    app.refresh(&app.page).unwrap();
    app.begun.acquire().await.unwrap().forget();
    // It has read 1, and is still at work, while much more changes.
    for n in 2..=50 {
        app.set(n);
        app.refresh(&app.page).unwrap();
    }
    app.through.add_permits(10);
    c.wait_until(SOON, |html| html.contains("page 50 after 2")).await.unwrap();
    // Nothing more waits: the next is the third.
    app.set(51);
    app.refresh(&app.page).unwrap();
    c.wait_until(SOON, |html| html.contains("page 51 after 3")).await.unwrap();
    // A component's is its own, and doesn't refresh the page.
    app.set(52);
    app.refresh(&app.part).unwrap();
    c.wait_until(SOON, |html| html.contains("part 52 after 1")).await.unwrap();
    assert!(c.html().contains("page 51 after 3"), "{}", c.html());
}

#[tokio::test]
async fn a_page_that_has_gone_is_not_refreshed() {
    let (addr, app) = serve().await;
    let c = LiveClient::connect(addr, "/", None).await.unwrap();
    // One waits (behind another, held up) when the tab closes.
    app.refresh(&app.page).unwrap();
    app.begun.acquire().await.unwrap().forget();
    app.refresh(&app.page).unwrap();
    drop(c);
    app.through.add_permits(10);
    let mut page = app.page.lock().unwrap().clone().unwrap();
    tokio::time::timeout(SOON, page.gone()).await.unwrap();
    assert_eq!((page.refresh(), page.refresh()), (Err(Gone), Err(Gone)));
}
