//! The [`LiveView`] trait, and the [`LiveContext`] its callbacks act through.
//!
//! A live view is first rendered over plain HTTP (not connected), then
//! mounted again when the browser joins over the WebSocket (connected).  One
//! instance lives per browser tab, for as long as its WebSocket does.  After
//! every callback the view is rendered again, and only what changed is sent.

use crate::pure::flash::Flash;
use crate::pure::i18n::Lang;
use haplak_message::Message;
use crate::pure::params::Params;
use crate::pure::rendered::Rendered;
use crate::pure::template::{RenderContext, Template};
use std::any::{Any, TypeId};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{mpsc, watch};

/// What the app's `session_from` took from the request (such as who is
/// logged in).  On the WebSocket it is taken again from the upgrade
/// request's cookies, so it is never trusted from the page.
pub type Session = BTreeMap<String, String>;

/// Why a view will not mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Go elsewhere, with a full page load (to log in, say).
    Redirect(String),
    /// Show an error page with this HTTP status and message.
    Status(u16, Message),
}

impl Refusal {
    pub fn not_found(message: Message) -> Self {
        Refusal::Status(404, message)
    }

    pub fn unavailable(message: Message) -> Self {
        Refusal::Status(503, message)
    }
}

/// Where a callback asked to go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nav {
    /// Another live view in the same `live_session`, over the same socket.
    Navigate(String),
    /// As `Navigate`, taking the place of the current URL in the browser's history.
    ReplaceNavigate(String),
    /// The same view, at another URL (it sees it in `handle_params`).
    Patch(String),
    /// As `Patch`, taking the place of the current URL in the browser's history.
    ReplacePatch(String),
    /// A full page load.
    Redirect(String),
}

impl Nav {
    /// What the client does with its history: `push` or `replace`.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Nav::ReplaceNavigate(_) | Nav::ReplacePatch(_) => "replace",
            Nav::Navigate(_) | Nav::Patch(_) | Nav::Redirect(_) => "push",
        }
    }

    pub(crate) fn into_url(self) -> String {
        match self {
            Nav::Navigate(to) | Nav::ReplaceNavigate(to) | Nav::Patch(to) | Nav::ReplacePatch(to) | Nav::Redirect(to) => to,
        }
    }
}

/// A cloneable handle for sending a view messages from elsewhere (another
/// task, a store's change notifications); each arrives in `handle_info`.
#[derive(Clone)]
pub struct Mailbox {
    pub(crate) topic: String,
    pub(crate) generation: u64,
    /// The component it's for, by number, if not the view.
    pub(crate) at: Option<u64>,
    pub(crate) tx: mpsc::UnboundedSender<Letter>,
    pub(crate) alive: watch::Receiver<()>,
    /// Which of the view (`None`) and its components have a refresh waiting.
    pub(crate) refreshing: Refreshing,
}

/// Which of a page's view (`None`) and its components (by number) have a refresh waiting.
pub(crate) type Refreshing = Arc<Mutex<HashSet<Option<u64>>>>;

pub(crate) struct Letter {
    pub topic: String,
    pub generation: u64,
    pub at: Option<u64>,
    pub message: Box<dyn Any + Send>,
}

/// The letter that asks for a [`LiveView::refresh`].
pub(crate) struct Refresh;

/// What has a page (or a component of one) refreshed, by its [`Mailbox::refresh`], and wants to
/// know when that happens: haplak's `ctx.watch`, whose queries are watched afresh each time.
/// It's dropped when the page goes, or the component.
#[doc(hidden)]
pub trait Follow: Any + Send + Sync {
    /// `refresh` is about to run.
    fn refreshing(&self) {}
    /// It has.
    fn refreshed(&self) {}
}

/// The view has gone (its tab closed or navigated away).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gone;

impl Mailbox {
    pub fn send(&self, message: impl Any + Send) -> Result<(), Gone> {
        if self.alive.has_changed().is_err() {
            return Err(Gone);
        }
        self.tx.send(Letter { topic: self.topic.clone(), generation: self.generation, at: self.at, message: Box::new(message) }).map_err(|_| Gone)
    }

    /// Has the view's [`refresh`](LiveView::refresh) run, soon. Asked again before it has begun,
    /// it runs once for both, so this may be called as often as something changes; asked while
    /// it runs, it runs once more.
    pub fn refresh(&self) -> Result<(), Gone> {
        if !self.refreshing.lock().unwrap_or_else(|e| e.into_inner()).insert(self.at) {
            return if self.alive.has_changed().is_err() { Err(Gone) } else { Ok(()) };
        }
        self.send(Refresh)
    }

    /// Resolves once the view has gone.
    pub async fn gone(&mut self) {
        while self.alive.changed().await.is_ok() {}
    }
}

/// What a callback can see and do: the app's state, the session, the URL,
/// flash, title, navigation and the mailbox.
pub struct LiveContext<S> {
    pub(crate) state: Arc<S>,
    pub(crate) session: Session,
    pub(crate) connected: bool,
    pub(crate) url: String,
    /// The route's action (see [`LiveSession::live_action`](crate::LiveSession::live_action)).
    pub(crate) action: &'static str,
    pub(crate) flash: Flash,
    pub(crate) lang: Lang,
    pub(crate) title: Option<String>,
    pub(crate) nav: Option<Nav>,
    pub(crate) mailbox: Option<Mailbox>,
    /// The server's count of open WebSockets.
    pub(crate) connections: Arc<AtomicUsize>,
    /// The client's address, when the server was started with connect info.
    pub(crate) client: Option<std::net::SocketAddr>,
    pub(crate) host: Option<String>,
    /// The uploads allowed, each by the view or by a component (its number).
    pub(crate) uploads: Vec<(Option<u64>, crate::upload::UploadRef)>,
    /// The component whose callback this is in, by number.
    pub(crate) at: Option<u64>,
    /// What components have to tell the page.
    pub(crate) for_page: Mutex<Vec<Box<dyn Any + Send>>>,
    /// What [`start_async`](LiveContext::start_async) has running.
    pub(crate) tasks: crate::loading::Tasks,
    /// Where a panic in what's loading is reported.
    pub(crate) reporter: Option<Arc<dyn crate::error::ErrorReporter>>,
    pub(crate) user_agent: Option<String>,
    /// What the page's script gave on connecting.
    pub(crate) connect_params: Params,
    /// The answer to the hook whose event this is.
    pub(crate) reply: Option<serde_json::Value>,
    /// A CSRF token, for plain HTTP forms on the page (an upload's form
    /// without JavaScript, say): see [`crate::csrf_valid`].
    pub(crate) csrf: String,
    /// Rate limits' counts (none for a test context, which isn't limited).
    pub(crate) limits: Option<Arc<crate::rate::Limits>>,
    /// Who rate limits count against.
    pub(crate) who: crate::pure::rate::Who,
    /// Events for the page's hooks, sent with the next render.
    pub(crate) events: Vec<(String, serde_json::Value)>,
    /// What `on_mount` (or the view) keeps here, one value of each type.
    pub(crate) store: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
    /// What has the page (`None`), or each component, refreshed.
    pub(crate) follows: HashMap<Option<u64>, Arc<dyn Follow>>,
}

impl<S> LiveContext<S> {
    pub(crate) fn new(state: Arc<S>, session: Session, url: String, flash: Flash, lang: Lang, mailbox: Option<Mailbox>) -> Self {
        LiveContext { state, session, connected: mailbox.is_some(), url, action: "", flash, lang, title: None, nav: None, mailbox, connections: Arc::default(), client: None, host: None, uploads: Vec::new(), at: None, for_page: Mutex::default(), tasks: Default::default(), reporter: None, user_agent: None, connect_params: Params::new(), reply: None, csrf: String::new(), limits: None, who: crate::pure::rate::Who::Unknown, events: Vec::new(), store: HashMap::new(), follows: HashMap::new() }
    }

    /// For tests of views: a connected context with no socket behind it.
    pub fn for_test(state: Arc<S>, session: Session, url: &str) -> Self {
        LiveContext::new(state, session, url.to_string(), Flash::new(), Lang::default(), None)
    }

    pub fn state(&self) -> &Arc<S> {
        &self.state
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Keeps `value` for as long as this page is mounted, in place of any other of its type:
    /// what the live session's `on_mount` has loaded, say, for the view and the layout to
    /// [`get`](Self::get) rather than load again.
    pub fn put<T: Any + Send + Sync>(&mut self, value: T) {
        self.store.insert(TypeId::of::<T>(), Box::new(value));
    }

    /// The value of type `T` that was [`put`](Self::put) here, if one was: it's as it was then,
    /// so a page that must follow its changes watches the database.
    pub fn get<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.store.get(&TypeId::of::<T>())?.downcast_ref()
    }

    /// The `Host` the page was requested at (`bank.example.com`), for
    /// absolute links (in an email, say).
    pub fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    /// The client's address (of the WebSocket, once connected), if the
    /// server was started with connect info (see
    /// [`ClientAddr`](crate::server::ClientAddr)).
    pub fn client_addr(&self) -> Option<std::net::SocketAddr> {
        self.client
    }

    /// The browser's `User-Agent`, as it says.
    pub fn user_agent(&self) -> Option<&str> {
        self.user_agent.as_deref()
    }

    /// What the app's JavaScript gives in `window.HaplakParams` (an object, or a function that
    /// makes one), each time the page connects: how wide its window is, say. Empty before then.
    /// Like anything from a browser, it's only what that says.
    pub fn connect_params(&self) -> &Params {
        &self.connect_params
    }

    /// Counts this request against the limit `name` (`"checkout"`), per
    /// logged-in user, else per network.  Over any of `rates`, it puts an
    /// error flash saying how long to wait, and returns true: drop the
    /// action.
    ///
    /// ```ignore
    /// if ctx.rate_limited("email", &[Rate::per_hour(2), Rate::per_day(10)]) {
    ///     return;
    /// }
    /// ```
    pub fn rate_limited(&mut self, name: &str, rates: &[crate::pure::rate::Rate]) -> bool {
        let Some(limits) = &self.limits else { return false };
        match limits.check(name, &self.who, rates) {
            Ok(()) => false,
            Err(wait) => {
                self.flash.put("error", crate::rate::refusal(wait));
                true
            }
        }
    }

    /// Whether this is the WebSocket mount (`true`) or the first HTTP render.
    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Sends the view `message` (to `handle_info`) every `period` until it
    /// goes, as Phoenix's `:timer.send_interval` does.  Does nothing before
    /// the view is connected.
    pub fn send_interval<M: Clone + Any + Send + Sync>(&self, period: std::time::Duration, message: M) {
        let Some(mut mailbox) = self.mailbox() else { return };
        tokio::spawn(async move {
            let mut every = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = every.tick() => {
                        if mailbox.send(message.clone()).is_err() {
                            return;
                        }
                    }
                    _ = mailbox.gone() => return,
                }
            }
        });
    }

    /// How many WebSockets are open to this server: roughly, browser tabs
    /// showing one of its live pages (this one included, once connected).
    pub fn open_connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    /// The current URL's path and query.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Which of its view's routes the page is at, by the name
    /// [`live_action`](crate::LiveSession::live_action) gave it (`"edit"`), or `""` for one from
    /// [`live`](crate::LiveSession::live). A patch may change it, so read it in `handle_params`
    /// and `render`, rather than keep what it was in `mount`.
    pub fn action(&self) -> &'static str {
        self.action
    }

    pub fn flash(&self) -> &Flash {
        &self.flash
    }

    pub fn put_flash(&mut self, kind: &str, message: Message) {
        self.flash.put(kind, message);
    }

    /// Renders a template for this page, in the viewer's language, with the page's CSRF token
    /// for its `<.form>`s: a live view's `render` is `ctx.render(self)`.
    pub fn render(&self, template: &impl Template) -> Rendered {
        template.render(&RenderContext::new(&self.lang).with_csrf_token(&self.csrf).within(self.at))
    }

    /// The viewer's locale and time zone.
    pub fn lang(&self) -> &Lang {
        &self.lang
    }

    /// The message in the viewer's language.
    pub fn t(&self, m: &Message) -> String {
        self.lang.t(m)
    }

    pub fn clear_flash(&mut self) {
        self.flash.clear_all();
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The page's `<title>` (LiveView's `page_title`).
    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = Some(title.into());
    }

    /// Sends `event`, with `payload`, to the page's hooks (their `handleEvent`, in JavaScript),
    /// with the next render. A hook is JavaScript the app registers on `window.HaplakHooks`
    /// for elements with `phx-hook` (see the README).
    pub fn push_event(&mut self, event: impl Into<String>, payload: serde_json::Value) {
        self.events.push((event.into(), payload));
    }

    /// Answers the hook whose `pushEvent` this event is: `reply` is what its promise (or its
    /// callback) gets. Only in `handle_event`, as nothing else is waited for.
    pub fn reply(&mut self, reply: serde_json::Value) {
        self.reply = Some(reply);
    }

    /// The last [`reply`](Self::reply), if not yet sent (for tests of views).
    pub fn take_reply(&mut self) -> Option<serde_json::Value> {
        self.reply.take()
    }

    /// Tells the page something, from one of its components: it arrives in the view's
    /// `handle_info`, before anything is sent to the browser.
    pub fn send_page(&self, message: impl Any + Send) {
        self.for_page.lock().unwrap_or_else(|e| e.into_inner()).push(Box::new(message));
    }

    /// What was sent by [`send_page`](Self::send_page), and not yet given to the view (for tests
    /// of components).
    pub fn take_page_messages(&self) -> Vec<Box<dyn Any + Send>> {
        std::mem::take(&mut *self.for_page.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// A component has gone, and with it what it had running.
    pub(crate) fn component_gone(&mut self, number: u64) {
        self.tasks.component_gone(number);
        self.follows.remove(&Some(number));
        self.uploads.retain(|(at, u)| {
            let gone = *at == Some(number);
            if gone {
                u.lock().upload.entries.clear();
            }
            !gone
        });
    }

    /// The events pushed and not yet sent (for tests of views).
    pub fn take_events(&mut self) -> Vec<(String, serde_json::Value)> {
        std::mem::take(&mut self.events)
    }

    /// Goes to another live page: its view is mounted, even if it's this one.
    pub fn push_navigate(&mut self, to: impl Into<String>) {
        self.nav = Some(Nav::Navigate(to.into()));
    }

    /// As [`push_navigate`](LiveContext::push_navigate), but the new page takes the place of this
    /// one in the browser's history: for leaving a page that "back" shouldn't return to (a
    /// message just deleted, a checkout once the order is placed).
    pub fn replace_navigate(&mut self, to: impl Into<String>) {
        self.nav = Some(Nav::ReplaceNavigate(to.into()));
    }

    /// Goes to another URL of this view, keeping its state: `handle_params` sees the new one.
    /// It may be of any route this view has in the same `live_session`; to any other view, this
    /// is a [`push_navigate`](LiveContext::push_navigate).
    pub fn push_patch(&mut self, to: impl Into<String>) {
        self.nav = Some(Nav::Patch(to.into()));
    }

    /// As [`push_patch`](LiveContext::push_patch), but the new URL takes the place of the
    /// current one in the browser's history, so "back" doesn't visit each in turn: for a URL
    /// that follows what is being done (a draft saved as it is typed, a filter as it is
    /// moved).
    pub fn replace_patch(&mut self, to: impl Into<String>) {
        self.nav = Some(Nav::ReplacePatch(to.into()));
    }

    pub fn redirect(&mut self, to: impl Into<String>) {
        self.nav = Some(Nav::Redirect(to.into()));
    }

    /// Where the last callback asked to go, if anywhere.
    pub fn nav(&self) -> Option<&Nav> {
        self.nav.as_ref()
    }

    /// This page's CSRF token, which `<.form>` puts in the forms that post to plain HTTP
    /// routes, as their hidden `_csrf_token` field; the route checks it with
    /// [`crate::csrf_valid`].
    pub fn csrf_token(&self) -> &str {
        &self.csrf
    }

    /// For sending this view (or, in a component's callback, that component) messages; `None`
    /// until connected.
    pub fn mailbox(&self) -> Option<Mailbox> {
        self.mailbox.clone().map(|m| Mailbox { at: self.at, ..m })
    }

    /// What has this page (or, in a component's callback, that component) refreshed: made by
    /// `make`, the first time. `None` until connected.
    #[doc(hidden)]
    pub fn follow<F: Follow>(&mut self, make: impl FnOnce(Mailbox) -> F) -> Option<Arc<F>> {
        let mailbox = self.mailbox()?;
        let follow = self.follows.entry(self.at).or_insert_with(|| Arc::new(make(mailbox))).clone();
        (follow as Arc<dyn Any + Send + Sync>).downcast().ok()
    }

    /// Allows an upload called `name` (in `mount`), with these limits, its
    /// files' chunks going to writers `maker` makes.  Keep the returned
    /// [`UploadRef`](crate::upload::UploadRef) in the view, to render it
    /// (`<.live_file_input upload={&@photo}/>`) and its entries.
    pub fn allow_upload(&mut self, name: &str, config: crate::pure::upload::UploadConfig, maker: impl crate::upload::MakeWriter) -> crate::upload::UploadRef {
        self.add_upload(name, config, crate::upload::Goes::Here(Arc::new(maker)))
    }

    /// As [`allow_upload`](Self::allow_upload), but the browser sends each file elsewhere (to an
    /// object store, say) without it passing through here. `start` says how, or refuses it: the
    /// name of an uploader, which is the app's JavaScript on `window.HaplakUploaders`, and what
    /// that needs, such as a signed URL. Consuming a finished entry gives the [`External`] that
    /// `start` made for it. It's the browser that says it's finished: check that it's there.
    ///
    /// [`External`]: crate::External
    pub fn allow_external_upload(&mut self, name: &str, config: crate::pure::upload::UploadConfig, start: impl Fn(&crate::pure::upload::EntryMeta) -> Result<crate::pure::external::External, Message> + Send + Sync + 'static) -> crate::upload::UploadRef {
        self.add_upload(name, config, crate::upload::Goes::Elsewhere(Arc::new(start)))
    }

    fn add_upload(&mut self, name: &str, config: crate::pure::upload::UploadConfig, goes: crate::upload::Goes) -> crate::upload::UploadRef {
        self.uploads.retain(|(at, u)| *at != self.at || u.name() != name);
        let id = crate::server::random_id();
        let u = crate::upload::UploadRef::new(crate::pure::upload::Upload::new(name, id, config), goes);
        self.uploads.push((self.at, u.clone()));
        u
    }

    /// The upload called `name`, if allowed (a component has its own).
    pub fn upload(&self, name: &str) -> Option<crate::upload::UploadRef> {
        self.uploads.iter().find(|(at, u)| *at == self.at && u.name() == name).map(|(_, u)| u.clone())
    }

    /// An upload, and the component whose it is, by number.
    pub(crate) fn upload_by_ref(&self, upload_ref: &str) -> Option<(Option<u64>, crate::upload::UploadRef)> {
        self.uploads.iter().find(|(_, u)| u.upload_ref() == upload_ref).cloned()
    }

    /// Removes an entry (its chunks, if still arriving, are discarded).
    pub fn cancel_upload(&mut self, name: &str, entry_ref: &str) {
        if let Some(u) = self.upload(name) {
            let mut g = u.lock();
            g.upload.cancel(entry_ref);
            g.results.remove(entry_ref);
        }
    }

    /// The finished entries of upload `name`, with what each writer gave,
    /// taken out of the upload.  Entries still arriving or being stored are
    /// waited for (up to two minutes): a form submitted at 100% arrives
    /// before its files are stored.  Failed entries stay, to show why.
    pub async fn consume_uploaded_entries(&mut self, name: &str) -> Vec<(crate::pure::upload::Entry, Box<dyn Any + Send>)> {
        let Some(u) = self.upload(name) else { return Vec::new() };
        let mut changed = u.subscribe();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
        while u.in_progress() {
            tokio::select! {
                r = changed.changed() => if r.is_err() { break },
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
        let mut g = u.lock();
        let stored: Vec<crate::pure::upload::Entry> = g.upload.entries.iter().filter(|e| e.state == crate::pure::upload::EntryState::Stored).cloned().collect();
        let mut out = Vec::new();
        for e in stored {
            g.upload.cancel(&e.meta.entry_ref);
            if let Some(r) = g.results.remove(&e.meta.entry_ref) {
                out.push((e, r));
            }
        }
        out
    }
}

/// A page whose state lives on the server.  `S` is the app's shared state.
#[async_trait::async_trait]
pub trait LiveView<S: Send + Sync + 'static>: Sized + Send + 'static {
    /// Makes the view, from the URL's path and query parameters.  Runs for
    /// the HTTP render and again for the connected mount.
    async fn mount(ctx: &mut LiveContext<S>, params: &Params) -> Result<Self, Refusal>;

    /// After `mount`, and whenever the URL is patched, perhaps to another of this view's routes
    /// ([`LiveContext::action`]). A patch runs neither `mount` nor the session's `on_mount`, so
    /// whatever depends on the URL (whether they may see what it names, say) belongs here.
    async fn handle_params(&mut self, _ctx: &mut LiveContext<S>, _params: &Params) {}

    /// A `phx-click`, `phx-change`, `phx-submit` (and so on) event.
    async fn handle_event(&mut self, _ctx: &mut LiveContext<S>, _event: &str, _params: &Params) {}

    /// A message sent to the view's [`Mailbox`].
    async fn handle_info(&mut self, _ctx: &mut LiveContext<S>, _message: Box<dyn Any + Send>) {}

    /// Something this page watches has changed: read what it shows again. It's what haplak's
    /// `ctx.watch` calls, and [`Mailbox::refresh`]. However much has changed, one more is all
    /// that ever waits.
    async fn refresh(&mut self, _ctx: &mut LiveContext<S>) {
        no_refresh::<Self>("LiveView");
    }

    fn render(&self, ctx: &LiveContext<S>) -> Rendered;
}

/// Says, once for each type, that a page asks to be refreshed, but doesn't say how.
pub(crate) fn no_refresh<V: 'static>(what: &str) {
    static SAID: Mutex<BTreeSet<TypeId>> = Mutex::new(BTreeSet::new());
    if SAID.lock().unwrap_or_else(|e| e.into_inner()).insert(TypeId::of::<V>()) {
        let name = std::any::type_name::<V>();
        eprintln!("{name} watches something, but has no `refresh`, so it won't show what has changed: give its `impl {what}` an `async fn refresh(&mut self, ctx: ..)` that reads again");
    }
}

/// A live view with its type erased, so one socket can hold any.
#[async_trait::async_trait]
pub(crate) trait AnyView<S: Send + Sync + 'static>: Send {
    async fn handle_params(&mut self, ctx: &mut LiveContext<S>, params: &Params);
    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params);
    async fn handle_info(&mut self, ctx: &mut LiveContext<S>, message: Box<dyn Any + Send>);
    async fn refresh(&mut self, ctx: &mut LiveContext<S>);
    fn render(&self, ctx: &LiveContext<S>) -> Rendered;
}

#[async_trait::async_trait]
impl<S: Send + Sync + 'static, V: LiveView<S>> AnyView<S> for V {
    async fn handle_params(&mut self, ctx: &mut LiveContext<S>, params: &Params) {
        LiveView::handle_params(self, ctx, params).await
    }
    async fn handle_event(&mut self, ctx: &mut LiveContext<S>, event: &str, params: &Params) {
        LiveView::handle_event(self, ctx, event, params).await
    }
    async fn handle_info(&mut self, ctx: &mut LiveContext<S>, message: Box<dyn Any + Send>) {
        LiveView::handle_info(self, ctx, message).await
    }
    async fn refresh(&mut self, ctx: &mut LiveContext<S>) {
        LiveView::refresh(self, ctx).await
    }
    fn render(&self, ctx: &LiveContext<S>) -> Rendered {
        LiveView::render(self, ctx)
    }
}

/// Mounts one kind of view.
#[async_trait::async_trait]
pub(crate) trait Factory<S: Send + Sync + 'static>: Send + Sync {
    /// Which kind it is.
    fn view(&self) -> TypeId;
    async fn mount(&self, ctx: &mut LiveContext<S>, params: &Params) -> Result<Box<dyn AnyView<S>>, Refusal>;
}

pub(crate) struct ViewFactory<V>(pub std::marker::PhantomData<fn() -> V>);

#[async_trait::async_trait]
impl<S: Send + Sync + 'static, V: LiveView<S>> Factory<S> for ViewFactory<V> {
    fn view(&self) -> TypeId {
        TypeId::of::<V>()
    }

    async fn mount(&self, ctx: &mut LiveContext<S>, params: &Params) -> Result<Box<dyn AnyView<S>>, Refusal> {
        Ok(Box::new(V::mount(ctx, params).await?))
    }
}
