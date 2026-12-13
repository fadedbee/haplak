//! Rate limits on a real socket: a session's limit on every event, a
//! view's limit on one costly action, and a limit on a plain HTTP route.

use haplak_view::testing::{LiveClient, http};
use haplak_view::{ClientAddr, Flash, Live, LiveContext, LiveSession, LiveView, Params, Rate, Refusal, Rendered, Template};
use std::net::SocketAddr;
use std::sync::Arc;

struct Clicker {
    taps: u64,
    costly: u64,
}

#[derive(Template)]
#[template("tests/rate.heex")]
struct ClickerPage<'a> {
    taps: u64,
    costly: u64,
    flash: &'a Flash,
}

#[haplak_view::async_trait]
impl LiveView<()> for Clicker {
    async fn mount(_: &mut LiveContext<()>, _: &Params) -> Result<Self, Refusal> {
        Ok(Clicker { taps: 0, costly: 0 })
    }

    async fn handle_event(&mut self, ctx: &mut LiveContext<()>, event: &str, _: &Params) {
        match event {
            "tap" => self.taps += 1,
            "costly" => {
                if ctx.rate_limited("costly", &[Rate::per_minute(1)]) {
                    return;
                }
                self.costly += 1;
            }
            _ => {}
        }
    }

    fn render(&self, ctx: &LiveContext<()>) -> Rendered {
        ClickerPage { taps: self.taps, costly: self.costly, flash: ctx.flash() }.render(ctx.lang())
    }
}

async fn serve() -> SocketAddr {
    let live = Live::new(Arc::new(()), b"a test secret").live_session(LiveSession::new("main").rate_limit(&[Rate::per_minute(4)]).live::<Clicker>("/tap"));
    let ping = axum::Router::new().route("/ping", axum::routing::get(|| async { "pong" })).route_layer(live.rate_limit("ping", &[Rate::per_minute(2)]));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = live.router_with(ping).into_make_service_with_connect_info::<ClientAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await });
    addr
}

#[tokio::test]
async fn a_sessions_limit_drops_events_and_says_how_long_to_wait() {
    let addr = serve().await;
    let mut c = LiveClient::connect(addr, "/tap", None).await.unwrap();
    // The session allows four events at once, then one each 15 s.
    for _ in 0..4 {
        c.click("tap", &[]).await.unwrap();
    }
    assert!(c.html().contains("Taps: <b>4</b>"), "{}", c.html());
    c.click("tap", &[]).await.unwrap();
    let h = c.html();
    assert!(h.contains("Taps: <b>4</b>") && h.contains("Too many requests: try again in 15 seconds."), "{h}");
    // The limit is per network (no one is logged in): another page from the same address shares it.
    let mut other = LiveClient::connect(addr, "/tap", None).await.unwrap();
    other.click("tap", &[]).await.unwrap();
    assert!(other.html().contains("Taps: <b>0</b>"), "{}", other.html());
}

#[tokio::test]
async fn a_view_limits_a_costly_action_further() {
    let addr = serve().await;
    let mut c = LiveClient::connect(addr, "/tap", None).await.unwrap();
    c.click("costly", &[]).await.unwrap();
    c.click("costly", &[]).await.unwrap();
    let h = c.html();
    assert!(h.contains("costly: <b>1</b>") && h.contains("Too many requests: try again in 60 seconds."), "{h}");
}

#[tokio::test]
async fn a_plain_route_answers_429_with_retry_after() {
    let addr = serve().await;
    for _ in 0..2 {
        let r = http(addr, "GET", "/ping", None, &[]).await.unwrap();
        assert_eq!((r.status, r.body.as_str()), (200, "pong"));
    }
    let r = http(addr, "GET", "/ping", None, &[]).await.unwrap();
    assert_eq!((r.status, r.header("retry-after")), (429, Some("30")));
    assert!(r.body.contains("Too many requests"), "the error page says why: {}", r.body);
    // Other routes aren't counted.
    assert_eq!(http(addr, "GET", "/tap", None, &[]).await.unwrap().status, 200);
}
