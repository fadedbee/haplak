//! Serving live views with axum: the first HTTP render of each route, the
//! WebSocket at `/live/websocket`, and the JavaScript client under
//! `/haplak-view/`.
//!
//! Each WebSocket runs as one task, holding one process (a mounted view and
//! its last render) per joined channel.  Messages are handled in order: a
//! join mounts the view, an event runs `handle_event`, and each is answered
//! with what changed.  Mailbox letters run `handle_info`, and their changes
//! are pushed as `diff` messages.

use crate::asset::Assets;
use crate::pure::animate::{Highlight, switches};
use crate::pure::error::{Panic, Report, status_message, wants_page};
use crate::error::{ErrorReporter, JournalReporter};
use crate::panic::catching;
use axum::body::{Bytes, HttpBody};
use axum::extract::{MatchedPath, Request};
use axum::middleware::{self, Next};
use crate::pure::flash::Flash;
use crate::pure::html::escape;
use crate::pure::params::Params;
use crate::pure::protocol::{ChanMsg, SERIALIZER_VSN};
use crate::pure::rendered::{self, Rendered};
use crate::pure::template::RenderContext;
use crate::pure::rate::Rate;
use crate::rate::{Limits, RateLimit};
use crate::pure::route::{Pattern, path_and_query};
use crate::pure::token::{DEFAULT_MAX_AGE_SECS, Signer};
use crate::pure::upload::{decode_binary, EntryMeta, EntryState};
use crate::pure::i18n::{I18n, Lang};
use crate::component::{Happened, Placed};
use crate::loading::{Loaded, TaskLetter};
use crate::stream::Sent;
use crate::upload::{Goes, UploadChanged, UploadRef, UploadWriter, io_problem};
use haplak_config::{Counted, Network, Open, Seldom, TcpLimits};
use haplak_message::Message;
use crate::live_view::{AnyView, Factory, Letter, Refresh, LiveContext, LiveView, Mailbox, Nav, Refusal, Session, ViewFactory};
use crate::session_cookie::SessionCookie;
use crate::pure::figures::{self, By};
use crate::pure::leave::{self, Leave};
use crate::pure::ready::{self, Ready};
use crate::pure::rehome;
use crate::pure::sockets::SocketLimits;
use crate::pages::OpenPages;
use axum::Router;
use axum::extract::{ConnectInfo, DefaultBodyLimit};
use axum::extract::connect_info::Connected;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{mpsc, watch};

/// The LiveView JavaScript client served (and the `liveview_version` sent
/// on join, which the client compares with its own).
pub const LIVEVIEW_VERSION: &str = "1.2.0-rc.0";
/// The Phoenix JavaScript client served beside it.
pub const PHOENIX_VERSION: &str = "1.8.17";

const PHOENIX_JS: &str = include_str!("../static/phoenix.min.js");
const LIVEVIEW_JS: &str = include_str!("../static/phoenix_live_view.min.js");
/// Starts the client: connects to `/live` with the page's CSRF token.
///
/// It sends the browser's time zone (`_tz`) when it connects, and keeps it
/// in a cookie so that the first render of later pages has it too. It
/// marks every script and stylesheet the page loads `phx-track-static`, so
/// each join names them, and a page drawn by another build is told so
/// ([`UPDATED_CLASS`]).
const APP_JS: &str = include_str!("app.js");

/// The notices that a page has lost its server ([`RECONNECTING_CLASS`]) and that it was drawn
/// by another build ([`UPDATED_CLASS`]). The first is hidden until the client marks the page
/// `phx-client-error` (its connection failed, and it's trying again), then shown after two
/// seconds, in the middle of the screen; the second until `app.js` unhides it. A "Served by" line
/// ([`SERVED_BY_CLASS`]) says the same as the first, at once: its own text, which the client owns,
/// is hidden, and the notice's drawn over it (`app.js` puts that in `--haplak-reconnecting`).
/// Neither shows while the page is being left (`data-haplak-leaving`, which `app.js` sets). A file
/// of its own, not a `<style>`, as the default Content-Security-Policy allows styles only from
/// the site. An app's stylesheet may restyle `.haplak-reconnecting`, `.haplak-updated`, the notice
/// that changes can't be saved, `.haplak-limited` ([`LIMITED_CLASS`]), and the one that a click or
/// a form is still waiting for its answer, `.haplak-waiting` ([`WAITING_CLASS`]).
///
/// The rest is for `:animate` and `:highlight`: `app.js` marks what's to move `data-haplak-now`, and
/// what's to be coloured `data-haplak-lit`, with what it did (`added`, `changed` or `removed`). An app
/// sets the custom properties in its own stylesheet, wherever it likes, so their defaults are
/// written where they're used, and not on `:root`.
const VIEW_CSS: &str = include_str!("view.css");

/// The class of the notice put after every live page's container, saying (in the viewer's
/// language) that the page is reconnecting. Without it, a page whose node has stopped looks
/// just as it did, though nothing on it works until the client reaches a node again.
pub const RECONNECTING_CLASS: &str = "haplak-reconnecting";

/// The class an app puts on its "Served by" line, in its layout (inside the live container).
/// While the page has lost its node, the line shows [`RECONNECTING_CLASS`]'s text instead, at
/// once, since the node it names has gone.
pub const SERVED_BY_CLASS: &str = "haplak-served-by";

/// The class of the notice put after [`RECONNECTING_CLASS`]'s, hidden until the page joins a
/// node whose scripts or stylesheets aren't the ones it loaded (it was rebuilt, or upgraded,
/// since the page was drawn). It says so, with a button to reload: the page still works (and
/// keeps what was typed), but with the old scripts and styles until it's reloaded.
pub const UPDATED_CLASS: &str = "haplak-updated";

/// The class of the notice put after [`UPDATED_CLASS`]'s, shown while the page's node can't serve
/// (it has no majority, say) and no other can take the page: the page still works, but changes
/// can't be saved. It goes when the node serves again, or the page has moved to one that does.
pub const LIMITED_CLASS: &str = "haplak-limited";

/// The class of the notice put last, shown in the middle of the screen while something clicked, or
/// a form that was sent, has had no answer for a second: a save waiting for a majority, say, or a
/// slow payment. The client marks such an element until it's answered, and the stylesheet does the
/// rest, so an app writes nothing for it.
pub const WAITING_CLASS: &str = "haplak-waiting";

/// The event a join's reply carries, as `phx:haplak:stale` on `window`, when the page was drawn
/// by another build.
const STALE_EVENT: &str = "haplak:stale";

/// haplak-view's scripts and stylesheet, at fingerprinted names under `/haplak-view/`.
static SCRIPTS: LazyLock<Assets> = LazyLock::new(|| {
    Assets::new(
        "/haplak-view",
        &[("phoenix.min.js", PHOENIX_JS.as_bytes()), ("phoenix_live_view.min.js", LIVEVIEW_JS.as_bytes()), ("app.js", APP_JS.as_bytes()), ("view.css", VIEW_CSS.as_bytes())],
    )
});

/// The tags loading them, in every dead render's head.
static SCRIPT_TAGS: LazyLock<String> = LazyLock::new(|| {
    let link = format!("<link rel=\"stylesheet\" href=\"{}\">", SCRIPTS.href("view.css").expect("one of ours"));
    let scripts = ["phoenix.min.js", "phoenix_live_view.min.js", "app.js"].map(|n| format!("<script defer src=\"{}\"></script>", SCRIPTS.href(n).expect("one of ours")));
    std::iter::once(link).chain(scripts).collect::<Vec<_>>().join("\n")
});

/// The cookie the client sets to carry flash across a full redirect.
const FLASH_COOKIE: &str = "__phoenix_flash__";

/// How many received messages wait to be handled before the socket stops reading (and the
/// client, sending): heartbeats are answered before they queue.
const IN_QUEUE: usize = 64;

/// How many patches one callback may lead to: `handle_params` may patch again, which runs it
/// again, so one that always does would never end. After these, the page stays where it is.
const MAX_PATCHES: usize = 10;

/// How long a closing socket may take to send what's left, before it's dropped.
const FLUSH_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// How long after its session has ended a page's socket closes, at the least (and at the most,
/// twice this, spread as [`leave::delay`] says). The page does nothing meanwhile. A browser that
/// has just been given a new session (a changed password's) needs the time for its new cookie to
/// arrive, or its other tabs would connect again with the old one, and be sent to log in.
const ENDED_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// When a socket is first pinged, for the round trip to its browser (`/metrics`), and how often
/// after that: as often as the page's own heartbeat.
const FIRST_PING: std::time::Duration = std::time::Duration::from_secs(1);
const PING_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// What a layout puts around a page.
pub struct Page<'a> {
    /// From [`LiveContext::set_title`], unescaped.
    pub title: Option<&'a str>,
    /// The viewer's locale and zone: put [`Lang::tag`] and [`Lang::dir`]
    /// on `<html>`.
    pub lang: &'a Lang,
    /// The CSRF `<meta>` and the `<script>` tags: put them in `<head>`.
    pub head: &'a str,
    /// The live view's container, or an error message.
    pub body: &'a str,
}

/// A plain HTML page around the view.
pub fn default_layout(page: &Page) -> String {
    format!(
        "<!doctype html>\n<html lang=\"{}\" dir=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n{}\n</head>\n<body>\n{}\n</body>\n</html>\n",
        escape(page.lang.tag()),
        page.lang.dir(),
        escape(page.title.unwrap_or("")),
        page.head,
        page.body
    )
}

/// What [`LiveSession::on_mount`] takes: an async function given the page's context, such as
/// `async fn require_admin(ctx: &mut LiveContext<App>) -> Result<(), Refusal>`. Nothing else need
/// implement it.
pub trait OnMount<'a, S: 'a>: Fn(&'a mut LiveContext<S>) -> Self::Checked + Send + Sync {
    /// What the function returns, to be awaited.
    type Checked: Future<Output = Result<(), Refusal>> + Send + 'a;
}

impl<'a, S: 'a, F, C> OnMount<'a, S> for F
where
    F: Fn(&'a mut LiveContext<S>) -> C + Send + Sync,
    C: Future<Output = Result<(), Refusal>> + Send + 'a,
{
    type Checked = C;
}

type Hook<S> = Arc<dyn for<'a> Fn(&'a mut LiveContext<S>) -> BoxFuture<'a, Result<(), Refusal>> + Send + Sync>;
type AppLayout<S> = Arc<dyn Fn(&LiveContext<S>, Rendered) -> Rendered + Send + Sync>;

/// A group of routes a browser can navigate between over one socket, with
/// a check (`on_mount`) run before any of them mounts, over HTTP and over
/// the socket.  Navigating to a route in another session loads the page
/// afresh, so it passes through that session's checks over HTTP.
pub struct LiveSession<S> {
    name: String,
    on_mount: Option<Hook<S>>,
    layout: Option<AppLayout<S>>,
    routes: Vec<Route<S>>,
    /// Every event in its views, per user (else network).
    rates: Option<Arc<[Rate]>>,
}

struct Route<S> {
    pattern: Pattern,
    action: &'static str,
    factory: Arc<dyn Factory<S>>,
}

impl<S: Send + Sync + 'static> LiveSession<S> {
    pub fn new(name: &str) -> Self {
        LiveSession { name: name.to_string(), on_mount: None, layout: None, routes: Vec::new(), rates: None }
    }

    /// Limits every event in this session's views to `rates` (all must
    /// allow it), per logged-in user (else per network; see
    /// [`crate::pure::rate`]).  Over one, an event is dropped and the view
    /// shows an error flash saying how long to wait.  A view limits a
    /// costly action further with [`LiveContext::rate_limited`].  Typing
    /// into a form sends an event per change, so allow for that:
    /// `&[Rate::per_second(10)]`, say.
    pub fn rate_limit(mut self, rates: &[Rate]) -> Self {
        self.rates = Some(rates.into());
        self
    }

    /// A check, and any set-up its views share, run before each of them mounts: an async function
    /// that refuses the page, or lets it mount, perhaps keeping what it has loaded for the view
    /// and the layout ([`LiveContext::put`]):
    ///
    /// ```ignore
    /// async fn require_admin(ctx: &mut LiveContext<App>) -> Result<(), Refusal> {
    ///     haplak_auth::require_user(ctx).await?;
    ///     match ctx.get::<User>() {
    ///         Some(user) if user.admin => Ok(()),
    ///         _ => Err(Refusal::Status(403, msg!("app-admins-only"))),
    ///     }
    /// }
    /// ```
    ///
    /// A page that's already open isn't asked again until it next mounts:
    /// [`OpenPages::close_where`] makes it.
    pub fn on_mount(mut self, hook: impl for<'a> OnMount<'a, S> + 'static) -> Self {
        let hook: Hook<S> = Arc::new(move |ctx| Box::pin(hook(ctx)));
        self.on_mount = Some(hook);
        self
    }

    /// The app layout (Phoenix's `layouts/app`): wrapped around every
    /// view's render in this session, inside the live container, so it is
    /// diffed and updated like the view.  It gets the view's context (for
    /// the session, the flash and the app's state) and the view's render.
    pub fn layout(mut self, layout: impl Fn(&LiveContext<S>, Rendered) -> Rendered + Send + Sync + 'static) -> Self {
        self.layout = Some(Arc::new(layout));
        self
    }

    /// Serves view `V` at `path` (`/accounts/{number}`).
    pub fn live<V: LiveView<S>>(self, path: &str) -> Self {
        self.live_action::<V>(path, "")
    }

    /// As [`live`](Self::live), for one of several routes of a view: `action` says which, as
    /// [`LiveContext::action`]. A patch from one to another keeps the page, and what's typed in
    /// it, so a dialog can have a URL of its own:
    ///
    /// ```ignore
    /// session
    ///     .live::<Products>(paths::PRODUCTS)
    ///     .live_action::<Products>(paths::PRODUCT_EDIT, "edit")
    /// ```
    pub fn live_action<V: LiveView<S>>(mut self, path: &str, action: &'static str) -> Self {
        self.routes.push(Route { pattern: Pattern::new(path), action, factory: Arc::new(ViewFactory::<V>(std::marker::PhantomData)) });
        self
    }
}

type RootLayout = Box<dyn Fn(&Page) -> String + Send + Sync>;
type SessionFrom<S> = Arc<dyn Fn(&HeaderMap, &S) -> Session + Send + Sync>;
type ErrorPage = Box<dyn Fn(u16, &RenderContext) -> Rendered + Send + Sync>;
type Who = Arc<dyn Fn(&Session) -> Option<String> + Send + Sync>;

/// The live views of an app, and how to serve them.
pub struct Live<S> {
    state: Arc<S>,
    signer: Signer,
    sessions: Vec<LiveSession<S>>,
    root_layout: RootLayout,
    session_from: SessionFrom<S>,
    i18n: Arc<I18n>,
    max_age_secs: i64,
    check_origin: bool,
    /// WebSockets open now, which can be told to leave.
    pages: OpenPages,
    reporter: Arc<dyn ErrorReporter>,
    error_page: Option<ErrorPage>,
    who: Who,
    /// Every rate limit's counts on this node.
    limits: Arc<Limits>,
    socket_limits: SocketLimits,
    highlight: Highlight,
    animate: bool,
    /// The sockets open from each network.
    sockets: Arc<Mutex<Open>>,
    seldom: Arc<Seldom<Over>>,
}

/// The limit a socket went past, for the journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Over {
    Message,
    Views,
    Waiting,
    Network,
}

impl<S: Send + Sync + 'static> Live<S> {
    /// `secret` signs the page tokens; every node serving the same app must
    /// share it.
    pub fn new(state: Arc<S>, secret: &[u8]) -> Self {
        Live {
            state,
            signer: Signer::new(secret),
            sessions: Vec::new(),
            root_layout: Box::new(default_layout),
            session_from: Arc::new(|_, _| Session::new()),
            i18n: Arc::new(I18n::builtin()),
            max_age_secs: DEFAULT_MAX_AGE_SECS,
            check_origin: true,
            pages: OpenPages::default(),
            reporter: Arc::new(JournalReporter::default()),
            error_page: None,
            limits: Arc::default(),
            socket_limits: SocketLimits::default(),
            highlight: Highlight::default(),
            animate: true,
            sockets: Arc::default(),
            seldom: Arc::default(),
            who: Arc::new(|_| None),
        }
    }

    pub fn live_session(mut self, session: LiveSession<S>) -> Self {
        self.sessions.push(session);
        self
    }

    /// The root layout (Phoenix's `layouts/root`): the HTML page around
    /// the live container, rendered once over HTTP and never updated.
    pub fn root_layout(mut self, layout: impl Fn(&Page) -> String + Send + Sync + 'static) -> Self {
        self.root_layout = Box::new(layout);
        self
    }

    /// What views see as [`LiveContext::session`], from the request's
    /// headers (its cookies, say): the HTTP request's for the first render,
    /// the WebSocket upgrade's when connected.
    pub fn session_from(mut self, f: impl Fn(&HeaderMap, &S) -> Session + Send + Sync + 'static) -> Self {
        self.session_from = Arc::new(f);
        self
    }

    /// The catalogues and locales pages are rendered in (haplak-view's own,
    /// in British English, by default).  Each viewer's [`Lang`] is chosen
    /// by [`request_lang`].
    pub fn i18n(mut self, i18n: Arc<I18n>) -> Self {
        self.i18n = i18n;
        self
    }

    /// Takes the session from a signed [`SessionCookie`], and shares its [`OpenPages`], so that
    /// whatever holds the cookie can tell these pages to leave the node.
    pub fn session_cookie(mut self, cookie: SessionCookie) -> Self {
        self.pages = cookie.pages().clone();
        self.session_from(move |headers, _| cookie.read(headers))
    }

    /// The live pages open on this node (the [`SessionCookie`]'s, once given one).
    pub fn pages(&self) -> &OpenPages {
        &self.pages
    }

    /// How long a page's tokens are accepted for (two weeks by default).
    pub fn token_max_age(mut self, secs: i64) -> Self {
        self.max_age_secs = secs;
        self
    }

    /// Whether to refuse WebSockets whose `Origin` is not the `Host` they
    /// connect to (on by default, against cross-site WebSocket hijacking).
    pub fn check_origin(mut self, on: bool) -> Self {
        self.check_origin = on;
        self
    }

    /// How much the pages' sockets may ask of this node, if not [`SocketLimits::default`]:
    /// `SocketLimits { message_bytes: 4 << 20, ..Default::default() }`, for a page whose form
    /// holds a long document.
    pub fn socket_limits(mut self, limits: SocketLimits) -> Self {
        self.socket_limits = limits;
        self
    }

    /// The colours of every page, in one line: [`Highlight::Always`] gives them to all that has
    /// `:animate`, and [`Highlight::Never`] takes them away, whatever the templates say. By default,
    /// what has `:highlight` is coloured. A page that's already open keeps what it has until it's
    /// reloaded.
    pub fn highlight(mut self, highlight: Highlight) -> Self {
        self.highlight = highlight;
        self
    }

    /// Whether what has `:animate` moves, in every page (it does, by default). `false` leaves the
    /// colours of `:highlight`: see [`highlight`](Self::highlight) for those.
    pub fn animate(mut self, on: bool) -> Self {
        self.animate = on;
        self
    }

    /// Where panics are reported ([`JournalReporter`] by default).
    pub fn reporter(mut self, reporter: impl ErrorReporter + 'static) -> Self {
        self.reporter = Arc::new(reporter);
        self
    }

    /// The body of the error page for a status, inside the root layout,
    /// instead of haplak-view's (a title and a sentence from its catalogue):
    /// `|status, cx| ErrorPage { status }.render(cx)`.
    pub fn error_page(mut self, page: impl Fn(u16, &RenderContext) -> Rendered + Send + Sync + 'static) -> Self {
        self.error_page = Some(Box::new(page));
        self
    }

    /// Who a session belongs to, for error reports (nobody, by default).
    /// A limit for plain HTTP routes, `name`d apart from every other: add
    /// it with `Router::route_layer`.  It counts per logged-in user (by the
    /// session and [`who`](Self::who)), else per network, and answers
    /// `429` with `Retry-After` over any of `rates`.
    pub fn rate_limit(&self, name: &str, rates: &[Rate]) -> RateLimit {
        let (state, from, who) = (self.state.clone(), self.session_from.clone(), self.who.clone());
        RateLimit { name: name.into(), rates: rates.into(), limits: self.limits.clone(), user: Arc::new(move |h: &HeaderMap| who(&from(h, &state))) }
    }

    pub fn who(mut self, who: impl Fn(&Session) -> Option<String> + Send + Sync + 'static) -> Self {
        self.who = Arc::new(who);
        self
    }

    /// The routes: every live view's path, `/live/websocket`, and the
    /// scripts under `/haplak-view/`, with error pages.  [`Live::router_with`]
    /// gives the app's own routes error pages too.
    pub fn router(self) -> Router {
        self.router_with(Router::new())
    }

    /// These routes and `more` (the app's own), and for all of them:
    ///
    /// - a panic is reported, and answered `500`;
    /// - unknown paths are `404`;
    /// - a 4xx or 5xx without a body gets an error page, in the root layout
    ///   and the visitor's language.
    pub fn router_with(self, more: Router) -> Router {
        let inner = Arc::new(self);
        let errors = inner.clone();
        let mut r = Router::new();
        for (si, s) in inner.sessions.iter().enumerate() {
            for (ri, route) in s.routes.iter().enumerate() {
                let inner = inner.clone();
                r = r.route(
                    route.pattern.as_str(),
                    get(move |ext: Extensions, uri: Uri, headers: HeaderMap| async move { inner.dead_render(si, ri, uri, headers, client_addr(&ext)).await }),
                );
            }
        }
        let (ws, asked) = (inner.clone(), inner.clone());
        r.route(
            "/live/websocket",
            get(move |ext: Extensions, up: WebSocketUpgrade, uri: Uri, headers: HeaderMap| async move { ws.upgrade(up, uri, headers, client_addr(&ext)) }),
        )
        .route(
            ready::PATH,
            post(move |ext: Extensions, headers: HeaderMap, body: Bytes| async move { asked.ready(&headers, &body, client_addr(&ext)) }).layer(DefaultBodyLimit::max(ready::MAX_QUESTION)),
        )
        .merge(SCRIPTS.router())
        .merge(more)
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(middleware::from_fn(move |req: Request, next: Next| {
            let errors = errors.clone();
            async move { errors.errors(req, next).await }
        }))
    }
}

/// A file arriving over the socket, on its `lvu:<entry ref>` channel.
struct InFlight {
    /// The view's topic, and its generation (a rejoin is another view).
    view: String,
    upload: UploadRef,
    entry_ref: String,
    /// `None` once finishing (or gone).
    writer: Option<Box<dyn UploadWriter>>,
    received: u64,
    size: u64,
    max: u64,
    joined: bool,
    mailbox: Option<Mailbox>,
}

impl InFlight {
    /// Discards what arrived (off the socket's task).
    fn abort(&mut self) {
        if let Some(w) = self.writer.take() {
            tokio::task::spawn_blocking(move || w.abort());
        }
    }

    /// All of it is here: the writer finishes in the background, and the
    /// view is told when it has stored it (or failed).
    fn finish(&mut self) {
        let Some(w) = self.writer.take() else { return };
        let (upload, entry_ref, mailbox) = (self.upload.clone(), self.entry_ref.clone(), self.mailbox.clone());
        if let Some(e) = upload.lock().upload.entry_mut(&entry_ref) {
            e.state = EntryState::Storing;
            e.progress = 100;
        }
        tokio::spawn(async move {
            let done = tokio::task::spawn_blocking(move || w.finish()).await.unwrap_or_else(|_| Err(io_problem("the writer failed")));
            {
                let mut g = upload.lock();
                let present = g.upload.entry_mut(&entry_ref).is_some();
                match done {
                    Ok(result) if present => {
                        g.upload.entry_mut(&entry_ref).expect("present").state = EntryState::Stored;
                        g.results.insert(entry_ref.clone(), result);
                    }
                    Ok(_) => {}
                    Err(why) => {
                        if let Some(e) = g.upload.entry_mut(&entry_ref) {
                            e.state = EntryState::Failed(why);
                        }
                    }
                }
            }
            upload.notify();
            if let Some(m) = mailbox {
                let _ = m.send(UploadChanged);
            }
        });
    }

    fn fail(&mut self, why: Message) {
        self.abort();
        if let Some(e) = self.upload.lock().upload.entry_mut(&self.entry_ref) {
            e.state = EntryState::Failed(why);
        }
        self.upload.notify();
    }
}

/// Uploads arriving on one socket, by `lvu:` topic.
type InFlights = HashMap<String, InFlight>;

/// Discards the uploads of a view that has gone.
fn drop_view_uploads(inflight: &mut InFlights, view: &str) {
    inflight.retain(|_, f| {
        if f.view == view {
            f.abort();
            false
        } else {
            true
        }
    });
}

/// Whether `token` is a CSRF token this app made with `secret` (as live
/// pages and [`LiveContext::csrf_token`] give), not too old: for plain
/// HTTP routes that take a form posted from a live page.
pub fn csrf_valid(secret: &[u8], token: &str) -> bool {
    Signer::new(secret).verify("csrf", token, now(), DEFAULT_MAX_AGE_SECS).is_ok()
}

/// A request's `Host` header.
fn host_of(headers: &HeaderMap) -> Option<String> {
    headers.get(header::HOST).and_then(|v| v.to_str().ok()).map(str::to_string)
}

/// The session key holding a chosen locale (`fr`).
pub const LOCALE_KEY: &str = "locale";
/// The session key holding a chosen time zone (`Europe/Paris`).
pub const ZONE_KEY: &str = "tz";
/// The cookie `app.js` keeps the browser's time zone in.
const ZONE_COOKIE: &str = "haplak_tz";

/// The viewer's locale and time zone, for a request: the session's
/// `locale` if it is one of `i18n`'s, else the best for `Accept-Language`,
/// else the default; the session's `tz`, else `browser_zone` (sent when
/// the live socket connects), else the browser's zone as `app.js` keeps
/// it in a cookie, else UTC.  Plain HTTP routes use it too.
pub fn request_lang(i18n: &I18n, session: &Session, headers: &HeaderMap, browser_zone: Option<&str>) -> Lang {
    let accept = headers.get(header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok());
    let locale = i18n.negotiate(session.get(LOCALE_KEY).map(String::as_str), accept);
    let cookie_zone = cookie(headers, ZONE_COOKIE).map(|z| Params::from_urlencoded(&format!("z={z}")).value("z").to_string());
    let zone = [session.get(ZONE_KEY).cloned(), browser_zone.map(str::to_string), cookie_zone]
        .into_iter()
        .flatten()
        .find_map(|z| jiff::tz::TimeZone::get(&z).ok())
        .unwrap_or(jiff::tz::TimeZone::UTC);
    i18n.lang(locale, zone)
}

/// What a WebSocket was opened with: the session from its cookie, the
/// client's address, and the viewer's locale and zone.
struct Conn {
    session: Session,
    client: Option<SocketAddr>,
    lang: Lang,
    /// The page's host: the `Host`, or for a socket that moved here, its page's (the `Origin`'s),
    /// so that links made from it name the page's name, not the node's.
    host: Option<String>,
    /// Whether it arrived at a name other than its page's, with a ticket (`pure::rehome`).
    moved: bool,
    /// Why it came back after its page lost a socket, at which name, and in how many attempts,
    /// as the page says (`pure::figures`).
    came_back: Option<(figures::Why, By, u64)>,
    user_agent: Option<String>,
}

/// The client's address, for connect info: serve the router with
/// `router.into_make_service_with_connect_info::<ClientAddr>()`, on a
/// [`ClientListener`] (a `TcpListener`, or a TLS listener in front of one).
/// Live views then see it as [`LiveContext::client_addr`], and plain
/// handlers by [`client_addr`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientAddr(pub SocketAddr);

/// A listener whose connections' addresses are the clients' (so it can
/// give [`ClientAddr`]).  Implement it for a listener wrapping a
/// `TcpListener`, such as a TLS one.
pub trait ClientListener: axum::serve::Listener<Addr = SocketAddr> {}

impl ClientListener for tokio::net::TcpListener {}

impl<L: ClientListener> Connected<axum::serve::IncomingStream<'_, L>> for ClientAddr {
    fn connect_info(stream: axum::serve::IncomingStream<'_, L>) -> Self {
        ClientAddr(*stream.remote_addr())
    }
}

/// The client's address, from a request's extensions: [`ClientAddr`]'s, or
/// axum's own `ConnectInfo<SocketAddr>`; `None` if the server was started
/// without connect info.
pub fn client_addr(ext: &Extensions) -> Option<SocketAddr> {
    ext.get::<ConnectInfo<ClientAddr>>().map(|c| c.0.0).or_else(|| ext.get::<ConnectInfo<SocketAddr>>().map(|c| c.0))
}


fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub(crate) fn random_id() -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut b = [0u8; 8];
    // Only an element id: uniqueness matters, not secrecy.
    if SystemRandom::new().fill(&mut b).is_err() {
        b = (now() as u64).to_le_bytes();
    }
    format!("phx-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    crate::pure::cookie::find(headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()), name)
}

fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers.get(header::USER_AGENT)?.to_str().ok().map(str::to_string)
}

fn location(path: &str, query: &str) -> String {
    if query.is_empty() { path.to_string() } else { format!("{path}?{query}") }
}

/// Counts an open WebSocket for as long as it lives.
struct Listed(Arc<AtomicUsize>);

impl Listed {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Listed(count.clone())
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A joined channel: the mounted view and what the client has of it.
struct Process<S: Send + Sync + 'static> {
    join_ref: Option<String>,
    generation: u64,
    session: usize,
    route: usize,
    view: Box<dyn AnyView<S>>,
    layout: Option<AppLayout<S>>,
    ctx: LiveContext<S>,
    placed: Placed<S>,
    /// The page as the client has it (less its streams' entries).
    rendered: Rendered,
    sent_title: Option<String>,
    /// Dropped with the process, which tells its mailboxes it has gone.
    _alive: watch::Sender<()>,
}

impl<S: Send + Sync + 'static> Process<S> {
    /// What changed, with the title if that changed too.
    fn diff(&mut self, new: Rendered) -> Option<Value> {
        let mut d = rendered::diff(&self.rendered, &new);
        if let Some(d) = &mut d {
            rendered::share_statics(d);
        }
        self.rendered = new;
        self.rendered.forget_streams().iter().for_each(Sent::tell);
        if let Some(c) = self.placed.diff() {
            d.get_or_insert_with(|| json!({}))["c"] = c;
        }
        if self.ctx.title != self.sent_title {
            self.sent_title = self.ctx.title.clone();
            d.get_or_insert_with(|| json!({}))["t"] = json!(self.sent_title.clone().unwrap_or_default());
        }
        if let Some(events) = events_json(&mut self.ctx) {
            d.get_or_insert_with(|| json!({}))["e"] = events;
        }
        if let Some(reply) = self.ctx.reply.take() {
            d.get_or_insert_with(|| json!({}))["r"] = reply;
        }
        d
    }
}

/// The events pushed for the page's hooks, as LiveView's client takes them: `[[event, payload]]`.
fn events_json<S>(ctx: &mut LiveContext<S>) -> Option<Value> {
    let events = ctx.take_events();
    (!events.is_empty()).then(|| Value::Array(events.into_iter().map(|(e, p)| json!([e, p])).collect()))
}

/// The view's render, in its session's app layout.
fn render<S: Send + Sync + 'static>(view: &dyn AnyView<S>, layout: Option<&AppLayout<S>>, ctx: &LiveContext<S>) -> Rendered {
    let inner = view.render(ctx);
    match layout {
        Some(l) => l(ctx, inner),
        None => inner,
    }
}

/// Renders the page with its components, once the view has heard what they've sent it. Either may
/// ask to go elsewhere, which stops it: `None`.
async fn draw<S: Send + Sync + 'static>(view: &mut dyn AnyView<S>, layout: Option<&AppLayout<S>>, ctx: &mut LiveContext<S>, placed: &mut Placed<S>) -> Option<Rendered> {
    for _ in 0..MAX_PATCHES {
        for message in ctx.take_page_messages() {
            view.handle_info(ctx, message).await;
        }
        if ctx.nav.is_some() {
            return None;
        }
        let drawn = draw_once(view, layout, ctx, placed).await;
        if ctx.nav.is_none() && ctx.for_page.get_mut().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return Some(drawn);
        }
    }
    if ctx.nav.is_some() {
        return None;
    }
    // A component sends something each time the page changes, and the page changes: the rest waits.
    Some(draw_once(view, layout, ctx, placed).await)
}

async fn draw_once<S: Send + Sync + 'static>(view: &mut dyn AnyView<S>, layout: Option<&AppLayout<S>>, ctx: &mut LiveContext<S>, placed: &mut Placed<S>) -> Rendered {
    let mut r = render(view, layout, ctx);
    placed.place(&mut r, ctx).await;
    r
}

/// How a file that may be sent is to be.
enum Made {
    Writer(Box<dyn crate::upload::UploadWriter>),
    Elsewhere(crate::pure::external::External),
}

/// Where a callback asked to go, as the client expects it in a reply or push.
enum Going {
    /// `{"to", "kind"}`, as the rest.
    Patch(Value),
    Navigate(Value),
    Redirect(Value),
}

impl<S: Send + Sync + 'static> Live<S> {
    /// The route that has `path`: the one axum gives its HTTP request to.
    fn find(&self, path: &str) -> Option<(usize, usize, Params)> {
        let routes = self.sessions.iter().enumerate().flat_map(|(si, s)| s.routes.iter().enumerate().map(move |(ri, r)| (si, ri, r)));
        let matching = routes.filter_map(|(si, ri, r)| Some((r.pattern.precedence(), (si, ri, r.pattern.matches(path)?))));
        matching.min_by(|(a, _), (b, _)| a.cmp(b)).map(|(_, found)| found)
    }

    fn flash_token(&self, flash: &Flash) -> Option<String> {
        (!flash.is_empty()).then(|| self.signer.sign("flash", &flash.to_json(), now()))
    }

    fn verify_flash(&self, token: Option<&str>) -> Flash {
        token.and_then(|t| self.signer.verify("flash", t, now(), 60).ok()).map(|v| Flash::from_json(&v)).unwrap_or_default()
    }

    fn page(&self, status: StatusCode, title: Option<&str>, lang: &Lang, head: &str, body: &str) -> Response {
        (status, [(header::CACHE_CONTROL, "no-store")], Html((self.root_layout)(&Page { title, lang, head, body }))).into_response()
    }

    /// The error layer: catches a panic, and puts a page on a bodiless error.
    async fn errors(&self, req: Request, next: Next) -> Response {
        let headers = req.headers().clone();
        let path = req.uri().path().to_string();
        let route = req.extensions().get::<MatchedPath>().map(|m| m.as_str().to_string());
        let reply = match catching(next.run(req)).await {
            Ok(reply) => reply,
            Err(panic) => {
                let user = (self.who)(&(self.session_from)(&headers, &self.state));
                self.reporter.report(&Report { panic, path: Some(path), route, user });
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        };
        let status = reply.status();
        if !wants_page(status.as_u16(), reply.headers().contains_key(header::CONTENT_TYPE), reply.body().size_hint().exact()) {
            return reply;
        }
        let lang = request_lang(&self.i18n, &(self.session_from)(&headers, &self.state), &headers, None);
        let (mut parts, _) = reply.into_parts();
        let page = self.render_error(status, &lang);
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.extend(page.headers().clone());
        Response::from_parts(parts, page.into_body())
    }

    /// Which node drew an error page, as an app's layout says on its live pages (once haplak
    /// has named the node): `<p class="haplak-served-by">Served by node0</p>`, or nothing.
    fn served_by(&self, lang: &Lang) -> String {
        self.pages.node().map_or(String::new(), |node| format!("<p class=\"{SERVED_BY_CLASS}\">{}</p>", escape(&lang.t(&Message::new("view-served-by").arg("node", node)))))
    }

    /// The page for an error status, in `lang`.
    fn render_error(&self, status: StatusCode, lang: &Lang) -> Response {
        let title = lang.t(&Message::new("view-error-title"));
        let body = match &self.error_page {
            Some(page) => page(status.as_u16(), &RenderContext::new(lang).with_csrf_token(&self.signer.sign("csrf", &json!({}), now()))).to_html(),
            None => format!("<main class=\"error-page\"><h1>{}</h1><p class=\"error\">{}</p>{}</main>", escape(&title), escape(&lang.t(&Message::new(status_message(status.as_u16())))), self.served_by(lang)),
        };
        self.page(status, Some(&title), lang, "", &body)
    }

    /// A view panicked: it's reported and dropped, and the client told, so
    /// it joins again (its other views carry on).
    fn crashed(&self, procs: &mut HashMap<String, Process<S>>, inflight: &mut InFlights, conn: &Conn, topic: &str, join_ref: Option<String>, panic: Panic) -> Vec<String> {
        let p = procs.remove(topic);
        drop_view_uploads(inflight, topic);
        let path = p.as_ref().map(|p| path_and_query(&p.ctx.url).0.to_string());
        let route = p.as_ref().map(|p| self.sessions[p.session].routes[p.route].pattern.as_str().to_string());
        self.reporter.report(&Report { panic, path, route, user: (self.who)(&conn.session) });
        let join_ref = join_ref.or_else(|| p.and_then(|p| p.join_ref));
        vec![ChanMsg::push(join_ref.as_deref(), topic, "phx_error", json!({}))]
    }

    fn refused(&self, r: Refusal, flash: &Flash, lang: &Lang) -> Response {
        match r {
            Refusal::Redirect(to) => self.see_other(&to, flash),
            Refusal::Status(code, msg) => {
                let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                let title = lang.t(&Message::new("view-error-title"));
                self.page(status, Some(&title), lang, "", &format!("<p class=\"error\">{}</p>{}", escape(&lang.t(&msg)), self.served_by(lang)))
            }
        }
    }

    /// A 303 to `to`, carrying `flash` in the client's flash cookie.
    fn see_other(&self, to: &str, flash: &Flash) -> Response {
        let mut resp = (StatusCode::SEE_OTHER, [(header::LOCATION, to.to_string())]).into_response();
        if let Some(t) = self.flash_token(flash)
            && let Ok(v) = HeaderValue::from_str(&format!("{FLASH_COOKIE}={t}; Path=/; Max-Age=60; SameSite=Lax"))
        {
            resp.headers_mut().append(header::SET_COOKIE, v);
        }
        resp
    }

    /// The first render, over HTTP: the whole page, with the tokens the
    /// client joins with.
    async fn dead_render(&self, si: usize, ri: usize, uri: Uri, headers: HeaderMap, client: Option<SocketAddr>) -> Response {
        let session = (self.session_from)(&headers, &self.state);
        let flash_cookie = cookie(&headers, FLASH_COOKIE);
        let flash = self.verify_flash(flash_cookie);
        let (ls, route) = (&self.sessions[si], &self.sessions[si].routes[ri]);
        let query = uri.query().unwrap_or("");
        let mut params = route.pattern.matches(uri.path()).unwrap_or_default();
        params.extend_urlencoded(query);
        let lang = request_lang(&self.i18n, &session, &headers, None);
        let mut ctx = LiveContext::new(self.state.clone(), session, location(uri.path(), query), flash, lang, None);
        ctx.action = route.action;
        ctx.csrf = self.signer.sign("csrf", &json!({}), now());
        ctx.connections = self.pages.counter().clone();
        ctx.client = client;
        ctx.host = host_of(&headers);
        ctx.user_agent = user_agent(&headers);
        ctx.reporter = Some(self.reporter.clone());
        if let Some(h) = &ls.on_mount
            && let Err(r) = h(&mut ctx).await
        {
            return self.refused(r, &ctx.flash, &ctx.lang);
        }
        let mut view = match route.factory.mount(&mut ctx, &params).await {
            Ok(v) => v,
            Err(r) => return self.refused(r, &ctx.flash, &ctx.lang),
        };
        view.handle_params(&mut ctx, &params).await;
        let mut placed = Placed::default();
        let drawn = draw(view.as_mut(), ls.layout.as_ref(), &mut ctx, &mut placed).await;
        if let Some(nav) = ctx.nav.take() {
            return self.see_other(&nav.into_url(), &ctx.flash);
        }
        let html = drawn.map(|r| placed.html(&r)).unwrap_or_default();
        let t = now();
        let id = random_id();
        // The token records the session it was drawn with, so that a socket moving to another
        // node with a ticket for some other session is refused (`join`).
        let token = self.signer.sign("session", &json!({"ls": ls.name, "id": id, "s": rehome::fingerprint(&ctx.session)}), t);
        let csrf = self.signer.sign("csrf", &json!({}), t);
        // Where the page may move, and its first ticket, for the script.
        let moving = match self.pages.rehome() {
            Some(r) => format!("<meta name=\"haplak-rehome\" content=\"{}\">\n", escape(&r.page_json(&rehome::ticket(&self.signer, &ctx.session, t)).to_string())),
            None => String::new(),
        };
        let head = format!("<meta name=\"csrf-token\" content=\"{csrf}\">\n{moving}{}{}", switches(self.highlight, self.animate), *SCRIPT_TAGS);
        let t = |key| escape(&ctx.lang.t(&Message::new(key)));
        let (reconnecting, updated, reload) = (t("view-reconnecting"), t("view-updated"), t("view-reload"));
        let (limited, waiting) = (t("view-limited"), t("view-waiting"));
        let body = format!(
            "<div id=\"{id}\" data-phx-main data-phx-session=\"{token}\" data-phx-static=\"\">{html}</div>\n<div class=\"{RECONNECTING_CLASS}\" role=\"status\" aria-live=\"polite\">{reconnecting}</div>\n<div class=\"{UPDATED_CLASS}\" role=\"status\" aria-live=\"polite\" hidden>{updated} <button type=\"button\">{reload}</button></div>\n<div class=\"{LIMITED_CLASS}\" role=\"status\" aria-live=\"polite\" hidden>{limited}</div>\n<div class=\"{WAITING_CLASS}\" role=\"status\" aria-live=\"polite\">{waiting}</div>"
        );
        let mut resp = self.page(StatusCode::OK, ctx.title.as_deref(), &ctx.lang, &head, &body);
        if flash_cookie.is_some() {
            resp.headers_mut().append(header::SET_COOKIE, HeaderValue::from_static("__phoenix_flash__=; Path=/; Max-Age=0"));
        }
        resp
    }

    fn same_origin(headers: &HeaderMap) -> bool {
        let get = |h| headers.get(h).and_then(|v: &HeaderValue| v.to_str().ok());
        match (get(header::ORIGIN), get(header::HOST)) {
            (Some(origin), Some(host)) => origin.split_once("://").is_some_and(|(_, o)| o.trim_end_matches('/') == host),
            _ => false,
        }
    }

    /// Whether a socket, or a question about one, from a page at its `Origin` may arrive here:
    /// `Some(false)` at the page's own name, `Some(true)` from a page moving to another of the
    /// app's names, and `None` from another site.
    fn arriving(&self, headers: &HeaderMap) -> Option<bool> {
        if Self::same_origin(headers) {
            return Some(false);
        }
        let text = |h| headers.get(h).and_then(|v: &HeaderValue| v.to_str().ok());
        let moved = match (self.pages.rehome(), text(header::ORIGIN).and_then(rehome::origin_host), text(header::HOST)) {
            (Some(r), Some(origin), Some(host)) => r.admits(origin, host),
            _ => false,
        };
        (moved || !self.check_origin).then_some(moved)
    }

    /// Whether this node would take a page's socket now, for the question and for the socket
    /// itself; and the session its ticket carries, if it has moved.
    fn judge(&self, moved: bool, csrf: &str, ticket: Option<&str>) -> (Ready, Option<Session>) {
        let token = self.signer.verify("csrf", csrf, now(), self.max_age_secs).is_ok();
        let session = ticket.filter(|_| moved).and_then(|t| rehome::session_of(&self.signer, t, now()));
        (ready::judge(self.pages.leaving(), token, moved.then_some(session.is_some())), session)
    }

    /// What the journal is told when a socket goes past a limit, now and then.
    fn over(&self, limit: Over) {
        self.seldom.tell(limit, || {
            let (node, l) = (self.pages.node().unwrap_or("haplak-view"), &self.socket_limits);
            match limit {
                Over::Message => eprintln!("{node}: closed a page's socket, as it sent a message of over {} bytes (SocketLimits::message_bytes)", l.message_bytes),
                Over::Views => eprintln!("{node}: refused a live view, as its socket has {} (SocketLimits::views)", l.views),
                Over::Waiting => eprintln!("{node}: closed a page's socket, as it left {} messages unread (SocketLimits::waiting)", l.waiting),
                Over::Network => eprintln!("{node}: refused a page's socket, as its network has {} open (SocketLimits::per_network)", l.per_network),
            }
        });
    }

    /// The network whose sockets are counted, and how many it may have: none for a client that
    /// isn't known, or on this machine (a proxy that doesn't say whom it speaks for, say).
    fn counted(&self, client: Option<SocketAddr>) -> Option<(Network, TcpLimits)> {
        let ip = client?.ip().to_canonical();
        (!ip.is_loopback()).then(|| (Network::of(ip), TcpLimits { total: usize::MAX, per_network: self.socket_limits.per_network }))
    }

    /// Answers a page asking whether to come (see [`crate::pure::ready`]). Only the app's own
    /// pages may read it.
    fn ready(&self, headers: &HeaderMap, body: &[u8], client: Option<SocketAddr>) -> Response {
        let Some(moved) = self.arriving(headers) else {
            return (StatusCode::FORBIDDEN, "asked from another site").into_response();
        };
        let Ok(question) = serde_json::from_slice::<ready::Question>(body) else {
            return (StatusCode::BAD_REQUEST, "not a question").into_response();
        };
        let (mut ready, _) = self.judge(moved, &question.csrf, question.ticket.as_deref());
        // It would be refused: so it asks again in a while, here and elsewhere.
        if matches!(ready, Ready::Come | Ready::Limited)
            && let Some((net, limits)) = self.counted(client)
            && self.sockets.lock().expect("sockets lock").may(net, &limits).is_err()
        {
            self.over(Over::Network);
            ready = Ready::Away;
        }
        let mut reply = ([(header::CACHE_CONTROL, "no-store"), (header::VARY, "origin")], axum::Json(json!({"ready": ready}))).into_response();
        if moved && let Some(origin) = headers.get(header::ORIGIN) {
            reply.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
        }
        reply
    }

    fn upgrade(self: Arc<Self>, up: WebSocketUpgrade, uri: Uri, headers: HeaderMap, client: Option<SocketAddr>) -> Response {
        let q = Params::from_urlencoded(uri.query().unwrap_or(""));
        if q.get("vsn") != Some(SERIALIZER_VSN) {
            return (StatusCode::BAD_REQUEST, "unsupported serializer version").into_response();
        }
        let text = |h| headers.get(h).and_then(|v: &HeaderValue| v.to_str().ok());
        let origin = text(header::ORIGIN).and_then(rehome::origin_host);
        let Some(moved) = self.arriving(&headers) else {
            return (StatusCode::FORBIDDEN, "cross-origin WebSocket refused").into_response();
        };
        let protocols = text(header::SEC_WEBSOCKET_PROTOCOL).unwrap_or("");
        let (ready, ticket) = self.judge(moved, q.value("_csrf_token"), rehome::bearer(protocols).as_deref());
        match ready {
            // Limited: taken, and told below that this node can't save changes just now.
            Ready::Come | Ready::Limited => {}
            // Stopping: the browser tries again, perhaps at another node.
            Ready::Away => return (StatusCode::SERVICE_UNAVAILABLE, "this node isn't taking pages now").into_response(),
            Ready::Old => return (StatusCode::FORBIDDEN, "invalid CSRF token, or, at another name, ticket").into_response(),
        }
        let counted = match self.counted(client).map(|(net, limits)| Counted::enter(&self.sockets, net, &limits)).transpose() {
            Ok(counted) => counted,
            Err(_) => {
                self.over(Over::Network);
                return (StatusCode::TOO_MANY_REQUESTS, "too many pages are open from this network").into_response();
            }
        };
        // At another name the cookie (set for the page's own) doesn't come: the ticket says who
        // it is.
        let session = ticket.unwrap_or_else(|| (self.session_from)(&headers, &self.state));
        let lang = request_lang(&self.i18n, &session, &headers, q.get("_tz"));
        let came_back = figures::came_back(q.get(figures::MOVED_PARAM), q.get(figures::TRIES_PARAM))
            .map(|(why, tries)| (why, By::of(self.pages.rehome(), moved, text(header::HOST).unwrap_or("")), tries));
        let host = if moved { origin.map(str::to_string) } else { host_of(&headers) };
        let conn = Conn { session, client, lang, host, moved, came_back, user_agent: user_agent(&headers) };
        // A browser that offered protocols drops a socket whose answer chooses none.
        let up = if rehome::offers_protocol(protocols) { up.protocols([rehome::PROTOCOL]) } else { up };
        let largest = self.socket_limits.message_bytes;
        up.max_message_size(largest).max_frame_size(largest).on_upgrade(move |socket| async move {
            let _counted = counted;
            self.run(socket, conn).await;
        })
    }

    async fn run(self: Arc<Self>, socket: WebSocket, conn: Conn) {
        let _open = Listed::new(self.pages.counter());
        let counts = self.pages.counts().clone();
        if let Some((why, by, tries)) = conn.came_back {
            counts
                .lock()
                .expect("figures lock")
                .came_back(why, by, tries);
        }
        // Told to leave, the page is sent why, at its moment in the spread, and the socket closed,
        // unless the node only can't serve: then the page is told at once, to say so, and leaves
        // once it finds a node that can, for which it starts looking at that moment.
        let mut page = self.pages.opened(&conn.session);
        let number = page.number;
        let mut told = *page.leave.borrow_and_update();
        let mut said = None;
        let moment = leave::delay(number, leave::SPREAD);
        let tell_after = |told| if told == Some(Leave::CannotServe) { std::time::Duration::ZERO } else { moment };
        let at = tokio::time::sleep(tell_after(told));
        tokio::pin!(at);
        // Once its session has ended (`OpenPages::close_where`), the page does nothing more, and
        // its socket closes at `closing`.
        let mut over = false;
        let closing = tokio::time::sleep(ENDED_GRACE);
        tokio::pin!(closing);
        // A page that may move is sent a new ticket now and then, so that one open all day
        // keeps a good one.
        let renewing = self.pages.rehome().is_some();
        let every = std::time::Duration::from_secs(rehome::RENEW_SECS);
        let mut renew = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        let (mut sink, mut stream) = socket.split();
        // Everything sent goes through one writer, so that a heartbeat can be answered while a
        // handler is busy (waiting for a card payment, say): otherwise a page probing its node
        // would leave a healthy one.
        let (out, mut outgoing) = mpsc::channel::<WsMessage>(self.socket_limits.waiting.max(1));
        let mut writer = tokio::spawn(async move {
            while let Some(m) = outgoing.recv().await {
                let close = matches!(m, WsMessage::Close(_));
                if sink.send(m).await.is_err() || close {
                    break;
                }
            }
        });
        // Heartbeats are answered as they arrive; everything else is handled in turn, below.
        // The browser is pinged now and then, and its pongs (which it sends by itself) timed
        // here too, so that a busy handler doesn't lengthen them.
        let (incoming, mut received) = mpsc::channel::<WsMessage>(IN_QUEUE);
        let (answer, live) = (out.clone(), self.clone());
        let reader = tokio::spawn(async move {
            let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + FIRST_PING, PING_EVERY);
            ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut pinged: Option<(u64, tokio::time::Instant)> = None;
            let mut pings = 0u64;
            loop {
                let m = tokio::select! {
                    m = stream.next() => match m {
                        Some(Ok(m)) => m,
                        // The library's words, as its type isn't ours to name.
                        Some(Err(e)) if e.to_string().contains("too long") => {
                            live.over(Over::Message);
                            break;
                        }
                        _ => break,
                    },
                    _ = ping.tick() => {
                        // One unanswered for a whole interval isn't counted.
                        pings += 1;
                        pinged = Some((pings, tokio::time::Instant::now()));
                        if live.queue(&answer, WsMessage::Ping(pings.to_be_bytes().to_vec().into())) { continue } else { break }
                    }
                };
                if let WsMessage::Pong(p) = &m {
                    if let Some((n, at)) = pinged
                        && p.as_ref() == n.to_be_bytes()
                    {
                        counts
                            .lock()
                            .expect("figures lock")
                            .round_trip(at.elapsed());
                        pinged = None;
                    }
                    continue;
                }
                if let WsMessage::Text(t) = &m
                    && let Some(beat) = ChanMsg::parse(t.as_str()).filter(ChanMsg::is_heartbeat)
                {
                    if live.queue(&answer, WsMessage::Text(beat.reply(true, json!({})).into())) { continue } else { break }
                }
                let close = matches!(m, WsMessage::Close(_));
                if incoming.send(m).await.is_err() || close {
                    break;
                }
            }
        });
        let (tx, mut rx) = mpsc::unbounded_channel::<Letter>();
        let mut procs: HashMap<String, Process<S>> = HashMap::new();
        let mut inflight = InFlights::new();
        let mut generation = 0u64;
        loop {
            let replies = tokio::select! {
                m = received.recv() => match m {
                    Some(WsMessage::Close(_)) | None => break,
                    // (Perhaps ended while this waited its turn.)
                    Some(_) if over || *page.ended.borrow() => Vec::new(),
                    Some(WsMessage::Text(t)) => match ChanMsg::parse(t.as_str()) {
                        Some(msg) => {
                            let (topic, join_ref) = (msg.topic.clone(), msg.join_ref.clone());
                            match catching(self.handle(&mut procs, &mut inflight, &conn, &tx, &mut generation, msg)).await {
                                Ok(out) => out,
                                Err(panic) => self.crashed(&mut procs, &mut inflight, &conn, &topic, join_ref, panic),
                            }
                        }
                        None => Vec::new(),
                    },
                    Some(WsMessage::Binary(b)) => self.chunk(&mut inflight, &b).await,
                    Some(_) => Vec::new(),
                },
                Ok(()) = page.ended.changed(), if !over => {
                    over = true;
                    procs.clear();
                    inflight.values_mut().for_each(InFlight::abort);
                    inflight.clear();
                    closing.as_mut().reset(tokio::time::Instant::now() + ENDED_GRACE + leave::delay(number, ENDED_GRACE));
                    vec![leave::ended_message()]
                }
                () = &mut closing, if over => {
                    self.queue(&out, WsMessage::Close(None));
                    break;
                }
                Ok(()) = page.leave.changed() => {
                    told = *page.leave.borrow_and_update();
                    at.as_mut().reset(tokio::time::Instant::now() + tell_after(told));
                    if told.is_none() && said.take().is_some() { vec![leave::stay_message()] } else { Vec::new() }
                }
                () = &mut at, if told.is_some() && told != said => {
                    let why = told.expect("checked by the branch");
                    let wait = (why == Leave::CannotServe).then_some(moment);
                    self.queue(&out, WsMessage::Text(leave::message_with(why, &self.pages.go(), wait).into()));
                    if why == Leave::Stopping {
                        self.queue(&out, WsMessage::Close(None));
                        break;
                    }
                    said = told;
                    Vec::new()
                }
                _ = renew.tick(), if renewing => {
                    let ticket = rehome::ticket(&self.signer, &conn.session, now());
                    let msg = ChanMsg { join_ref: None, msg_ref: None, topic: leave::TOPIC.into(), event: rehome::TICKET_EVENT.into(), payload: json!({"ticket": ticket}) };
                    vec![msg.encode()]
                }
                Some(letter) = rx.recv() => {
                    let topic = letter.topic.clone();
                    match catching(self.deliver(&mut procs, letter)).await {
                        Ok(out) => out,
                        Err(panic) => self.crashed(&mut procs, &mut inflight, &conn, &topic, None, panic),
                    }
                }
            };
            if !replies.into_iter().all(|r| self.queue(&out, WsMessage::Text(r.into()))) {
                break;
            }
        }
        // The socket has gone: so have its uploads still arriving.
        for f in inflight.values_mut() {
            f.abort();
        }
        // What's left to send is sent (a page told to leave is told why), unless the client has
        // stopped reading.
        reader.abort();
        let _ = reader.await;
        drop(out);
        if tokio::time::timeout(FLUSH_GRACE, &mut writer).await.is_err() {
            writer.abort();
        }
    }

    /// Puts a message in line for the socket's writer. `false` if the socket is to be closed: the
    /// client has left too many unread, or it has gone.
    fn queue(&self, out: &mpsc::Sender<WsMessage>, m: WsMessage) -> bool {
        match out.try_send(m) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.over(Over::Waiting);
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    /// A binary frame: a chunk of a file, on its `lvu:` channel.
    async fn chunk(&self, inflight: &mut InFlights, bytes: &[u8]) -> Vec<String> {
        let Some(push) = decode_binary(bytes) else { return Vec::new() };
        let msg = ChanMsg { join_ref: Some(push.join_ref.clone()), msg_ref: Some(push.msg_ref.clone()), topic: push.topic.clone(), event: push.event.clone(), payload: Value::Null };
        let Some(f) = inflight.get_mut(&push.topic).filter(|f| f.joined && push.event == "chunk") else {
            return vec![msg.reply(false, json!({"reason": "not an upload in progress"}))];
        };
        let len = push.payload.len() as u64;
        if f.received + len > f.max || f.received + len > f.size {
            f.fail(Message::new("view-upload-too-large").arg("size", crate::pure::upload::size(f.max.min(f.size))));
            return vec![msg.reply(false, json!({"reason": "too_large"}))];
        }
        let Some(mut w) = f.writer.take() else {
            return vec![msg.reply(false, json!({"reason": "the upload has ended"}))];
        };
        let data = push.payload;
        let (w, done) = tokio::task::spawn_blocking(move || {
            let r = w.write_chunk(&data);
            (w, r)
        })
        .await
        .unwrap_or_else(|_| panic!("an upload writer panicked"));
        f.writer = Some(w);
        if let Err(why) = done {
            let reason = why.key.to_string();
            f.fail(why);
            return vec![msg.reply(false, json!({"reason": reason}))];
        }
        f.received += len;
        if f.received == f.size {
            f.finish();
        }
        vec![msg.reply(true, json!({}))]
    }

    /// Joining an upload's `lvu:` channel, with the token its preflight gave.
    fn join_upload(&self, inflight: &mut InFlights, msg: &ChanMsg) -> Vec<String> {
        let token = self.signer.verify("upload", msg.payload["token"].as_str().unwrap_or(""), now(), DEFAULT_MAX_AGE_SECS);
        let ok = match (token, inflight.get_mut(&msg.topic)) {
            (Ok(t), Some(f)) if t["t"] == f.view.as_str() && t["e"] == f.entry_ref.as_str() => {
                f.joined = true;
                true
            }
            _ => false,
        };
        if !ok {
            return vec![msg.reply(false, json!({"reason": "invalid upload token"}))];
        }
        let finished = inflight.get_mut(&msg.topic).filter(|f| f.size == 0);
        if let Some(f) = finished {
            f.finish();
        }
        vec![msg.reply(true, json!({}))]
    }

    /// A preflight: which of the files may be sent, each with a token for
    /// its `lvu:` channel.  If any may not, none are (as Phoenix does).
    async fn preflight(&self, p: &mut Process<S>, inflight: &mut InFlights, topic: &str, payload: &Value) -> Value {
        let upload_ref = payload["ref"].as_str().unwrap_or("");
        let Some((at, u)) = p.ctx.upload_by_ref(upload_ref) else {
            return json!({"ref": upload_ref, "error": [[upload_ref, "no such upload"]], "entries": {}});
        };
        let metas: Vec<EntryMeta> = payload["entries"].as_array().into_iter().flatten().filter_map(EntryMeta::from_json).collect();
        let (ok, mut errors) = u.lock().upload.preflight(&metas);
        let goes = u.lock().goes.clone();
        let mut made = Vec::new();
        for m in ok {
            let (goes, meta) = (goes.clone(), m.clone());
            let make = move || match goes {
                Goes::Here(maker) => maker.make(&meta).map(Made::Writer),
                Goes::Elsewhere(start) => start(&meta).map(Made::Elsewhere),
            };
            match tokio::task::spawn_blocking(make).await.unwrap_or_else(|_| Err(io_problem("the writer failed"))) {
                Ok(w) => made.push((m, w)),
                Err(why) => {
                    if let Some(e) = u.lock().upload.entry_mut(&m.entry_ref) {
                        e.errors.push(why.clone());
                        e.state = EntryState::Chosen;
                        e.preflighted = false;
                    }
                    errors.push((m.entry_ref.clone(), why));
                }
            }
        }
        let max = u.config().max_file_size;
        let mut resp = if !errors.is_empty() {
            for (m, w) in made {
                if let Some(e) = u.lock().upload.entry_mut(&m.entry_ref) {
                    e.state = EntryState::Chosen;
                    e.preflighted = false;
                }
                if let Made::Writer(w) = w {
                    tokio::task::spawn_blocking(move || w.abort());
                }
            }
            json!({"ref": upload_ref, "error": errors.iter().map(|(r, why)| json!([r, why.key])).collect::<Vec<_>>(), "entries": {}})
        } else {
            let mut tokens = Map::new();
            for (m, w) in made {
                let w = match w {
                    Made::Writer(w) => w,
                    Made::Elsewhere(e) => {
                        tokens.insert(m.entry_ref.clone(), e.to_json());
                        u.lock().results.insert(m.entry_ref.clone(), Box::new(e));
                        continue;
                    }
                };
                let token = self.signer.sign("upload", &json!({"t": topic, "e": m.entry_ref}), now());
                tokens.insert(m.entry_ref.clone(), json!(token));
                let key = format!("lvu:{}", m.entry_ref);
                if let Some(mut old) = inflight.remove(&key) {
                    old.abort();
                }
                inflight.insert(
                    key,
                    InFlight { view: topic.into(), upload: u.clone(), entry_ref: m.entry_ref.clone(), writer: Some(w), received: 0, size: m.size, max, joined: false, mailbox: p.ctx.mailbox().map(|m| Mailbox { at, ..m }) },
                );
            }
            json!({"ref": upload_ref, "config": u.lock().upload.config_json(), "entries": tokens})
        };
        at.iter().for_each(|n| p.placed.changed(*n));
        let (diff, going) = self.settle(p).await;
        if let (Value::Object(r), Value::Object(b)) = (&mut resp, reply_body(diff, going)) {
            r.extend(b);
        }
        resp
    }

    async fn handle(
        &self,
        procs: &mut HashMap<String, Process<S>>,
        inflight: &mut InFlights,
        conn: &Conn,
        tx: &mpsc::UnboundedSender<Letter>,
        generation: &mut u64,
        msg: ChanMsg,
    ) -> Vec<String> {
        match msg.event.as_str() {
            "phx_join" if msg.topic.starts_with("lvu:") => self.join_upload(inflight, &msg),
            "phx_join" if procs.len() >= self.socket_limits.views && !procs.contains_key(&msg.topic) => {
                self.over(Over::Views);
                vec![msg.reply(false, json!({"reason": "too many live views on this socket"}))]
            }
            "phx_join" => {
                drop_view_uploads(inflight, &msg.topic);
                self.join(procs, conn, tx, generation, &msg).await
            }
            "phx_leave" if msg.topic.starts_with("lvu:") => vec![msg.reply(true, json!({}))],
            "phx_leave" => {
                procs.remove(&msg.topic);
                drop_view_uploads(inflight, &msg.topic);
                vec![msg.reply(true, json!({}))]
            }
            "allow_upload" => {
                let Some(p) = procs.get_mut(&msg.topic) else {
                    return vec![msg.reply(false, json!({"reason": "unmatched topic"}))];
                };
                let resp = self.preflight(p, inflight, &msg.topic, &msg.payload).await;
                vec![msg.reply(true, resp)]
            }
            "progress" => {
                let Some(p) = procs.get_mut(&msg.topic) else {
                    return vec![msg.reply(false, json!({"reason": "unmatched topic"}))];
                };
                let pl = &msg.payload;
                let entry_ref = pl["entry_ref"].as_str().unwrap_or("");
                if let Some((at, u)) = p.ctx.upload_by_ref(pl["ref"].as_str().unwrap_or("")) {
                    at.iter().for_each(|n| p.placed.changed(*n));
                    let reached = {
                        let mut g = u.lock();
                        let reached = g.upload.progress(entry_ref, &pl["progress"]);
                        // One that goes elsewhere has nothing more to store here.
                        if matches!(g.goes, Goes::Elsewhere(_)) && let Some(e) = g.upload.entry_mut(entry_ref).filter(|e| e.state == EntryState::Storing) {
                            e.state = EntryState::Stored;
                        }
                        reached
                    };
                    let key = format!("lvu:{entry_ref}");
                    if pl["progress"].get("error").is_some() {
                        if let Some(mut f) = inflight.remove(&key) {
                            f.abort();
                        }
                    } else if reached && let Some(f) = inflight.get_mut(&key) {
                        f.finish();
                    }
                }
                let (diff, going) = self.settle(p).await;
                vec![msg.reply(true, reply_body(diff, going))]
            }
            "event" => {
                let Some(p) = procs.get_mut(&msg.topic) else {
                    return vec![msg.reply(false, json!({"reason": "unmatched topic"}))];
                };
                let pl = &msg.payload;
                let event = pl["event"].as_str().unwrap_or("");
                // The files chosen in each upload, as a change event says.
                if let Some(uploads) = pl["uploads"].as_object() {
                    for (upload_ref, entries) in uploads {
                        if let Some((at, u)) = p.ctx.upload_by_ref(upload_ref) {
                            at.iter().for_each(|n| p.placed.changed(*n));
                            let metas: Vec<EntryMeta> = entries.as_array().into_iter().flatten().filter_map(EntryMeta::from_json).collect();
                            u.lock().upload.sync(&metas);
                        }
                    }
                }
                let mut params = Params::new();
                if pl["type"] == "form" {
                    params.extend_urlencoded(pl["value"].as_str().unwrap_or(""));
                    params.extend_json(&pl["meta"]);
                } else {
                    params.extend_json(&pl["value"]);
                }
                if event == "lv:clear-flash" {
                    match params.get("key") {
                        Some(k) => p.ctx.flash.clear(k),
                        None => p.ctx.flash.clear_all(),
                    }
                } else if let Some(rates) = self.sessions[p.session].rates.clone()
                    && p.ctx.rate_limited(&format!("session:{}", self.sessions[p.session].name), &rates)
                {
                    // Over the session's limit: dropped, with the flash saying so.
                } else if let Some(number) = pl["cid"].as_u64() {
                    // For a component: nothing, if it has just gone.
                    p.placed.tell(&mut p.ctx, number, Happened::Event(event, &params)).await;
                } else {
                    p.view.handle_event(&mut p.ctx, event, &params).await;
                }
                // Entries cancelled (or consumed) stop arriving.
                let topic = msg.topic.clone();
                inflight.retain(|_, f| {
                    let gone = f.view == topic && f.upload.lock().upload.entries.iter().all(|e| e.meta.entry_ref != f.entry_ref);
                    if gone {
                        f.abort();
                    }
                    !gone
                });
                let (diff, going) = self.settle(p).await;
                vec![msg.reply(true, reply_body(diff, going))]
            }
            "live_patch" => {
                let Some(p) = procs.get_mut(&msg.topic) else {
                    return vec![msg.reply(false, json!({"reason": "unmatched topic"}))];
                };
                let url = msg.payload["url"].as_str().unwrap_or("");
                match self.patch(p, url).await {
                    true => {
                        let (diff, going) = self.settle(p).await;
                        vec![msg.reply(true, reply_body(diff, going))]
                    }
                    false => vec![msg.reply(true, json!({"link_redirect": true}))],
                }
            }
            // Components have gone from the page: first the client asks, as the page may be about
            // to show them again, then it says which have.
            "cids_will_destroy" | "cids_destroyed" => {
                let Some(p) = procs.get_mut(&msg.topic) else {
                    return vec![msg.reply(false, json!({"reason": "unmatched topic"}))];
                };
                let numbers: Vec<u64> = msg.payload["cids"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
                if msg.event == "cids_will_destroy" {
                    p.placed.will_go(&numbers);
                    return vec![msg.reply(true, json!({}))];
                }
                let gone = p.placed.gone(&numbers, &p.rendered, &mut p.ctx);
                vec![msg.reply(true, json!({"cids": gone}))]
            }
            _ => vec![msg.reply(true, json!({}))],
        }
    }

    /// Moves `p` to `url`, running `handle_params`, if its view has that route too, in the same
    /// `live_session` (whose checks it has passed).
    async fn patch(&self, p: &mut Process<S>, url: &str) -> bool {
        let (path, query) = path_and_query(url);
        let Some((si, ri, mut params)) = self.find(path) else { return false };
        let (from, to) = (&self.sessions[p.session].routes[p.route], &self.sessions[si].routes[ri]);
        if si != p.session || to.factory.view() != from.factory.view() {
            return false;
        }
        params.extend_urlencoded(query);
        p.route = ri;
        p.ctx.action = to.action;
        p.ctx.url = location(path, query);
        p.view.handle_params(&mut p.ctx, &params).await;
        true
    }

    /// After a callback: follows a patch (running `handle_params`, which may
    /// ask to go on elsewhere), works out where else to go, and renders again.
    async fn settle(&self, p: &mut Process<S>) -> (Option<Value>, Option<Going>) {
        let mut going = None;
        // The client goes only to the last place, from where it was, so what it does with its
        // history is as the first asked.
        let mut kind = None;
        let mut drawn = None;
        for _ in 0..MAX_PATCHES {
            drawn = draw(p.view.as_mut(), p.layout.as_ref(), &mut p.ctx, &mut p.placed).await;
            let Some(nav) = p.ctx.nav.take() else { break };
            let kind = *kind.get_or_insert(nav.kind());
            match nav {
                Nav::Patch(to) | Nav::ReplacePatch(to) if self.patch(p, &to).await => {
                    going = Some(Going::Patch(json!({"to": to, "kind": kind})));
                }
                // (A patch to another view's route navigates there instead.)
                Nav::Patch(to) | Nav::ReplacePatch(to) | Nav::Navigate(to) | Nav::ReplaceNavigate(to) => {
                    going = Some(Going::Navigate(nav_json(&to, kind, self.flash_token(&p.ctx.flash))));
                    break;
                }
                Nav::Redirect(to) => {
                    going = Some(Going::Redirect(nav_json(&to, kind, self.flash_token(&p.ctx.flash))));
                    break;
                }
            }
        }
        let drawn = match drawn {
            Some(r) => r,
            // Going elsewhere: as it is now.
            None => draw_once(p.view.as_mut(), p.layout.as_ref(), &mut p.ctx, &mut p.placed).await,
        };
        p.ctx.nav = None;
        (p.diff(drawn), going)
    }

    async fn join(&self, procs: &mut HashMap<String, Process<S>>, conn: &Conn, tx: &mpsc::UnboundedSender<Letter>, generation: &mut u64, msg: &ChanMsg) -> Vec<String> {
        let refuse = |resp: Value| vec![msg.reply(false, resp)];
        let pl = &msg.payload;
        let data = match self.signer.verify("session", pl["session"].as_str().unwrap_or(""), now(), self.max_age_secs) {
            Ok(d) => d,
            Err(_) => return refuse(json!({"reason": "stale"})),
        };
        let url = pl["redirect"].as_str().or_else(|| pl["url"].as_str()).unwrap_or("");
        let (path, query) = path_and_query(url);
        let Some((si, ri, mut params)) = self.find(path) else {
            return refuse(json!({"reason": "unauthorized"}));
        };
        let ls = &self.sessions[si];
        if data["ls"] != ls.name.as_str() {
            // Another live_session: a full page load passes through its checks.
            return refuse(json!({"reason": "unauthorized"}));
        }
        if conn.moved && data["s"].as_str() != Some(rehome::fingerprint(&conn.session).as_str()) {
            // Moved here with another session's ticket (logged in or out since the page was
            // drawn): the page reloads, through its own name, rather than show the wrong one.
            return refuse(json!({"reason": "unauthorized"}));
        }
        params.extend_urlencoded(query);
        procs.remove(&msg.topic);
        *generation += 1;
        let (alive, alive_rx) = watch::channel(());
        let mailbox = Mailbox { topic: msg.topic.clone(), generation: *generation, at: None, tx: tx.clone(), alive: alive_rx, refreshing: Default::default() };
        let flash = self.verify_flash(pl["flash"].as_str());
        let mut ctx = LiveContext::new(self.state.clone(), conn.session.clone(), location(path, query), flash, conn.lang.clone(), Some(mailbox));
        ctx.action = ls.routes[ri].action;
        ctx.csrf = self.signer.sign("csrf", &json!({}), now());
        ctx.connections = self.pages.counter().clone();
        ctx.client = conn.client;
        ctx.host = conn.host.clone();
        ctx.user_agent = conn.user_agent.clone();
        // The client's own are marked with a `_`.
        ctx.connect_params.extend_json(&pl["params"]);
        ctx.connect_params.0.retain(|k, _| !k.starts_with('_'));
        ctx.reporter = Some(self.reporter.clone());
        ctx.limits = Some(self.limits.clone());
        ctx.who = crate::pure::rate::Who::of((self.who)(&conn.session), conn.client.map(|a| a.ip()));
        let join_refused = |r: Refusal| match r {
            Refusal::Redirect(to) => refuse(json!({"redirect": {"to": to}})),
            // A page that was open, and is refused now it's back (no longer an admin's, say): the
            // client loads it again at once, and so shows the refusal. At a page's first join it
            // waits a few seconds first, or a check that refuses only sockets would have it
            // reload without end.
            Refusal::Status(..) if pl["params"]["_mounts"].as_u64().is_some_and(|n| n > 0) => refuse(json!({"reason": "unauthorized"})),
            Refusal::Status(_, m) => refuse(json!({"reason": conn.lang.t(&m)})),
        };
        if let Some(h) = &ls.on_mount
            && let Err(r) = h(&mut ctx).await
        {
            return join_refused(r);
        }
        let mut view = match ls.routes[ri].factory.mount(&mut ctx, &params).await {
            Ok(v) => v,
            Err(r) => return join_refused(r),
        };
        view.handle_params(&mut ctx, &params).await;
        let mut placed = Placed::default();
        let drawn = draw(view.as_mut(), ls.layout.as_ref(), &mut ctx, &mut placed).await;
        if let Some(nav) = ctx.nav.take() {
            let how = if matches!(nav, Nav::Redirect(_)) { "redirect" } else { "live_redirect" };
            let kind = nav.kind();
            return refuse(json!({how: nav_json(&nav.into_url(), kind, self.flash_token(&ctx.flash))}));
        }
        let mut rendered = drawn.expect("drawn, as it isn't going elsewhere");
        let mut json = rendered.to_json();
        rendered::share_statics(&mut json);
        rendered.forget_streams().iter().for_each(Sent::tell);
        if let Some(c) = placed.diff() {
            json["c"] = c;
        }
        if let Some(t) = &ctx.title {
            json["t"] = json!(t);
        }
        if let Some(events) = events_json(&mut ctx) {
            json["e"] = events;
        }
        // A page drawn by another build still joins (keeping what was typed), but is told.
        let tracked = pl["params"]["_track_static"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>()).unwrap_or_default();
        if crate::asset::page_is_stale(tracked, conn.host.as_deref()) {
            let events = json.as_object_mut().expect("a render is an object").entry("e").or_insert_with(|| json!([]));
            if let Some(list) = events.as_array_mut() {
                list.push(json!([STALE_EVENT, {}]));
            }
        }
        let sent_title = ctx.title.clone();
        procs.insert(
            msg.topic.clone(),
            Process {
                join_ref: msg.join_ref.clone(),
                generation: *generation,
                session: si,
                route: ri,
                view,
                layout: ls.layout.clone(),
                ctx,
                placed,
                rendered,
                sent_title,
                _alive: alive,
            },
        );
        vec![msg.reply(true, json!({"rendered": json, "liveview_version": LIVEVIEW_VERSION}))]
    }

    /// A mailbox letter: `handle_info` (or `refresh`), then whatever changed, pushed.
    async fn deliver(&self, procs: &mut HashMap<String, Process<S>>, letter: Letter) -> Vec<String> {
        let Some(p) = procs.get_mut(&letter.topic).filter(|p| p.generation == letter.generation) else {
            return Vec::new();
        };
        let (at, message) = (letter.at, letter.message);
        let message = match message.downcast::<TaskLetter>() {
            Ok(done) if !p.ctx.tasks.finished(at, &done) => return Vec::new(),
            Ok(done) => done.message,
            Err(other) => other,
        };
        match at {
            Some(n) if !p.placed.has(n) => return Vec::new(),
            Some(n) if message.is::<Loaded>() => p.placed.changed(n),
            _ if message.is::<Refresh>() => {
                // What changes from now on asks for another.
                if let Some(m) = &p.ctx.mailbox {
                    m.refreshing.lock().unwrap_or_else(|e| e.into_inner()).remove(&at);
                }
                let follow = p.ctx.follows.get(&at).cloned();
                if let Some(f) = &follow {
                    f.refreshing();
                }
                match at {
                    Some(n) => p.placed.tell(&mut p.ctx, n, Happened::Refresh).await,
                    None => p.view.refresh(&mut p.ctx).await,
                }
                if let Some(f) = &follow {
                    f.refreshed();
                }
            }
            Some(n) => p.placed.tell(&mut p.ctx, n, Happened::Info(message)).await,
            None if message.is::<Loaded>() => {}
            None => p.view.handle_info(&mut p.ctx, message).await,
        }
        let (diff, going) = self.settle(p).await;
        let (jr, topic) = (p.join_ref.as_deref(), letter.topic.as_str());
        let mut out = Vec::new();
        if let Some(d) = diff {
            out.push(ChanMsg::push(jr, topic, "diff", d));
        }
        match going {
            Some(Going::Patch(v)) => out.push(ChanMsg::push(jr, topic, "live_patch", v)),
            Some(Going::Navigate(v)) => out.push(ChanMsg::push(jr, topic, "live_redirect", v)),
            Some(Going::Redirect(v)) => out.push(ChanMsg::push(jr, topic, "redirect", v)),
            None => {}
        }
        out
    }
}

fn nav_json(to: &str, kind: &str, flash: Option<String>) -> Value {
    let mut m = Map::new();
    m.insert("to".into(), json!(to));
    m.insert("kind".into(), json!(kind));
    if let Some(f) = flash {
        m.insert("flash".into(), json!(f));
    }
    Value::Object(m)
}

fn reply_body(diff: Option<Value>, going: Option<Going>) -> Value {
    let mut m = Map::new();
    if let Some(d) = diff {
        m.insert("diff".into(), d);
    }
    match going {
        Some(Going::Patch(v)) => {
            m.insert("live_patch".into(), v);
        }
        Some(Going::Navigate(v)) => {
            m.insert("live_redirect".into(), v);
        }
        Some(Going::Redirect(v)) => {
            m.insert("redirect".into(), v);
        }
        None => {}
    }
    Value::Object(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_gets_the_session_s_locale_and_zone_else_the_browser_s() {
        let i18n = I18n::builtin();
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("de-DE, fr;q=0.8"));
        h.insert(header::COOKIE, HeaderValue::from_static("haplak_tz=Europe%2FParis; other=1"));
        let mut session = Session::new();
        let lang = request_lang(&i18n, &session, &h, None);
        assert_eq!((lang.tag(), lang.zone_name()), ("fr", "Europe/Paris"), "Accept-Language, and app.js's cookie");
        assert_eq!(request_lang(&i18n, &session, &h, Some("Asia/Tokyo")).zone_name(), "Asia/Tokyo", "the live socket's _tz");
        session.insert(LOCALE_KEY.into(), "ar".into());
        session.insert(ZONE_KEY.into(), "America/New_York".into());
        let lang = request_lang(&i18n, &session, &h, Some("Asia/Tokyo"));
        assert_eq!((lang.tag(), lang.zone_name(), lang.dir()), ("ar", "America/New_York", "rtl"), "the session's choice comes first");
        session.insert(ZONE_KEY.into(), "Nowhere/Atlantis".into());
        assert_eq!(request_lang(&i18n, &session, &HeaderMap::new(), None).zone_name(), "UTC", "an unknown zone falls back");
    }

    #[test]
    fn origins_must_match_the_host() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8090"));
        assert!(!Live::<()>::same_origin(&h), "no Origin");
        h.insert(header::ORIGIN, HeaderValue::from_static("http://127.0.0.1:8090"));
        assert!(Live::<()>::same_origin(&h));
        h.insert(header::ORIGIN, HeaderValue::from_static("http://evil.example"));
        assert!(!Live::<()>::same_origin(&h));
    }

    #[test]
    fn element_ids_differ() {
        assert_ne!(random_id(), random_id());
        assert!(random_id().starts_with("phx-"));
    }
}
