//! haplak-demo: the smallest useful web app on Haplak (haplak-consensus, haplak-db and
//! haplak-view). People register (or join through an invitation), log in and out, and on their
//! account page change their password, log out everywhere, and give an email address for
//! password resets; an admin manages users and opens or closes registration (all of it
//! haplak-auth's). A home page says who they are. Every page's footer says which node
//! served it, so a visitor can see that a login made on one node works on the others.
//!
//! Admins can download an export of the database (`/admin/export`, as JSON, or with
//! `?format=mariadb` or `?format=postgres` as SQL), and the binary has `export` and `import`
//! subcommands (haplak's, with its `export` feature).
//!
//! `main.rs` runs it with `haplak::App`; [`router`] is the app itself, for tests too.

use haplak::auth::{Auth, HasAuth, User};
use haplak::db::Freshness;
use haplak::view::{Assets, Catalogue, Live, LiveContext, LiveSession, LiveView, Page, Params, Refusal, Rendered, Template, escape};
use std::sync::{Arc, LazyLock};

/// The app's name, as people see it (in emails).
pub const NAME: &str = "the Haplak demo";

/// The app's messages (keys `demo-*`).
pub const CATALOGUE: Catalogue = haplak::catalogue!();

/// The stylesheet, embedded (each file compressed once per process).
static ASSETS: LazyLock<Assets> = LazyLock::new(|| haplak::assets!());

/// The app, ready to run or start: its models (only the features' here), name and messages.
pub fn app() -> haplak::App {
    haplak::App::new(haplak::db::Models::new()).name(NAME).catalogue(CATALOGUE)
}

/// The app's state: the users, and which node this is (for the footer).
pub struct App {
    pub auth: Arc<Auth>,
    pub node: u16,
}

impl HasAuth for App {
    fn auth(&self) -> &Auth {
        &self.auth
    }
}

/// The home page.
#[derive(haplak::Template)]
#[template("home.heex")]
struct Home {
    /// The logged-in user's display name.
    name: Option<String>,
    /// How many people have registered, kept up to date as they register on any node.
    users: u64,
}

/// A message to the home page: the users have changed.
struct UsersChanged;

async fn count_users(app: &App) -> u64 {
    app.auth.db.read_async(Freshness::Local, |tx| tx.count::<User>()).await.map_or(0, |n| n as u64)
}

#[haplak::async_trait]
impl LiveView<App> for Home {
    async fn mount(ctx: &mut LiveContext<App>, _: &Params) -> Result<Self, Refusal> {
        ctx.set_title(ctx.t(&haplak::msg!("demo-title-home")));
        // Read at least as fresh as the session has seen, so a user registered on another
        // node a moment ago is found here.
        let user = ctx.state().auth.user(ctx.session()).await;
        // Once connected, watch the users (before counting them, so no change falls in
        // between), and have every change sent to this view; it stops when the tab goes.
        if let Some(mailbox) = ctx.mailbox()
            && let Ok(watch) = ctx.state().auth.db.watch::<User>(..)
        {
            watch.forward(move |_| mailbox.send(UsersChanged).is_ok());
        }
        let users = count_users(ctx.state()).await;
        Ok(Home { name: user.map(|u| u.display_name), users })
    }

    async fn handle_info(&mut self, ctx: &mut LiveContext<App>, message: Box<dyn std::any::Any + Send>) {
        if message.is::<UsersChanged>() {
            self.users = count_users(ctx.state()).await;
        }
    }

    fn render(&self, ctx: &LiveContext<App>) -> Rendered {
        Template::render(self, ctx.lang())
    }
}

/// The layout around every page: the bar, the page, the footer.
#[derive(haplak::Template)]
#[template("layout.heex")]
struct Layout<'a> {
    user: Option<&'a str>,
    /// Whether to link to the users page, and to adding people.
    admin: bool,
    may_add: bool,
    csrf: &'a str,
    node: u16,
    inner: Rendered,
}

fn layout(ctx: &LiveContext<App>, inner: Rendered) -> Rendered {
    // Not a session someone has ended (by logging out everywhere, say).
    let auth = &ctx.state().auth;
    let me = auth.current(ctx.session());
    let user = me.as_ref().map(|u| u.name());
    let admin = me.as_ref().is_some_and(|u| u.admin);
    let may_add = me.as_ref().is_some_and(|u| auth.may_invite(u) || auth.may_register_others(u));
    Layout { user, admin, may_add, csrf: ctx.csrf_token(), node: ctx.state().node, inner }.render(ctx.lang())
}

/// The HTML page around everything, with the stylesheet.
fn root(page: &Page) -> String {
    format!(
        "<!doctype html>\n<html lang=\"{}\" dir=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<link rel=\"stylesheet\" href=\"{}\">\n{}\n</head>\n<body>\n{}\n</body>\n</html>\n",
        escape(page.lang.tag()),
        page.lang.dir(),
        escape(page.title.unwrap_or("")),
        haplak::asset!("app.css"),
        page.head,
        page.body
    )
}

/// The whole app: the home page, haplak-auth's pages (the account page for logged-in
/// users only) and routes, the admin's export download, and the stylesheet.
pub fn router(ctx: &haplak::Context) -> Result<haplak::axum::Router, String> {
    let app = Arc::new(App { auth: ctx.auth.clone(), node: ctx.node });
    let pages = haplak::auth::public_pages(LiveSession::new("main").layout(layout)).live::<Home>("/");
    let users = haplak::auth::user_pages(LiveSession::new("users").on_mount(haplak::auth::require_user).layout(layout));
    let live = Live::new(app.clone(), &ctx.secret)
        .i18n(ctx.i18n.clone())
        .session_cookie(ctx.sessions.clone())
        .who(haplak::auth::who)
        .root_layout(root)
        .live_session(pages)
        .live_session(users);
    // The admin download: an export of the database, for admins only.
    let guard: haplak::export::web::Guard = {
        let (app, sessions) = (app.clone(), ctx.sessions.clone());
        Arc::new(move |parts| {
            use haplak::axum::response::IntoResponse;
            match app.auth.current(&sessions.read(&parts.headers)) {
                Some(u) if u.admin => Ok(()),
                Some(_) => Err((haplak::axum::http::StatusCode::FORBIDDEN, "admins only").into_response()),
                None => Err(haplak::axum::response::Redirect::to(&haplak::auth::paths::login()).into_response()),
            }
        })
    };
    let export = haplak::export::web::router(ctx.db.clone(), guard);
    let routes = haplak::auth::web::router(app, &live).merge(ASSETS.router()).merge(export);
    Ok(live.router_with(routes))
}
