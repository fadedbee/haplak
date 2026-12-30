//! The app: its models, its pages and the layout around them.
//!
//! `main.rs` runs it with `haplak::App`; [`app`] and [`router`] are here,
//! in the library, so the tests in `tests/` can start it too.

pub mod baskets;
mod pages;
pub mod pure;
mod seed;
mod web;

pub use seed::seed;

use crate::pure::paths;
use haplak::HasDb;
use haplak::auth::{Auth, HasAuth};
use haplak::db::{Database, Models};
use haplak::view::{
    Assets, Catalogue, Flash, Live, LiveContext, LiveSession, Page,
    Rendered, SessionCookie, escape,
};
use std::sync::{Arc, LazyLock};

/// The app's messages, from `locales/` (every key starts `app-`).
pub const CATALOGUE: Catalogue = haplak::catalogue!();

/// The files in `assets/`, embedded in the binary.
static ASSETS: LazyLock<Assets> = LazyLock::new(|| haplak::assets!());

/// The app's models: the tables its database holds.
// ANCHOR: models
pub fn models() -> Result<Models, haplak::db::Error> {
    let models = Models::new()
        .define::<pure::models::Product>()?
        .define::<pure::models::Basket>()?
        .define::<pure::models::BasketLine>()?
        .view::<pure::models::Stock>()?;
    // haplak: models
    Ok(models)
}
// ANCHOR_END: models

// ANCHOR: app
/// The shop's name, as people see it in emails.
pub const NAME: &str = "Kettle & Crumb";

/// The app, ready to run or to start in a test.
pub fn app() -> haplak::Result<haplak::App> {
    Ok(haplak::App::new(models()?)
        .name(NAME)
        .catalogue(CATALOGUE)
        .on_start(on_start))
}
// ANCHOR_END: app

// ANCHOR: on_start
/// What each node does as it starts, with its database open: fill an empty
/// catalogue.
fn on_start(ctx: &haplak::Context) -> Result<(), String> {
    match seed(&ctx.db) {
        Ok(0) => {}
        Ok(n) => println!(
            "n{}: seeded the catalogue with {n} products",
            ctx.node
        ),
        Err(e) => return Err(format!("seeding the catalogue: {e}")),
    }
    Ok(())
}
// ANCHOR_END: on_start

// ANCHOR: state
/// What every page can reach: the database, and which node this is.
pub struct App {
    pub db: Arc<Database>,
    pub node: String,
    /// The secret every node signs with, to check posted forms' tokens.
    pub secret: Arc<[u8]>,
    /// The session cookie, which carries a visitor's basket.
    pub sessions: SessionCookie,
    /// The shop's users: registering, logging in, sessions.
    pub auth: Arc<Auth>,
}

/// How haplak-auth's pages and routes find the users in the shop's state.
impl HasAuth for App {
    fn auth(&self) -> &Auth {
        &self.auth
    }
}
// ANCHOR_END: state

// ANCHOR: has_db
/// How the pages find the database, to watch it (`ctx.watch`).
impl HasDb for App {
    fn db(&self) -> &Arc<Database> {
        &self.db
    }
}
// ANCHOR_END: has_db

// ANCHOR: layout
/// The layout around every page: the bar, the page, the footer.
#[derive(haplak::Template)]
#[template("layout.heex")]
struct Layout<'a> {
    node: String,
    flash: &'a Flash,
    /// Who is logged in, if anyone.
    user: Option<&'a str>,
    inner: Rendered,
}

fn layout(ctx: &LiveContext<App>, inner: Rendered) -> Rendered {
    let me = ctx.state().auth.current(ctx.session());
    ctx.render(&Layout {
        node: ctx.state().node.clone(),
        flash: ctx.flash(),
        user: me.as_ref().map(|u| u.name()), // <1>
        inner,
    })
}
// ANCHOR_END: layout

// ANCHOR: root
/// The HTML page around everything, with the stylesheet.
fn root(page: &Page) -> String {
    format!(
        r#"<!doctype html>
<html lang="{lang}" dir="{dir}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<link rel="stylesheet" href="{css}">
{head}
</head>
<body>
{body}
</body>
</html>
"#,
        lang = escape(page.lang.tag()),
        dir = page.lang.dir(),
        title = escape(page.title.unwrap_or("")),
        css = haplak::asset!("app.css"),
        head = page.head,
        body = page.body,
    )
}
// ANCHOR_END: root

// ANCHOR: router
/// The whole app: its pages, and the files in `assets/`.
pub fn router(
    ctx: &haplak::Context,
) -> Result<haplak::axum::Router, String> {
    let app = Arc::new(App {
        db: ctx.db.clone(),
        node: ctx.node_name.clone(),
        secret: ctx.secret.clone(),
        sessions: ctx.sessions.clone(),
        auth: ctx.auth.clone(),
    });
    // ANCHOR: sessions
    let shop = LiveSession::new("shop").layout(layout);
    let shop = haplak::auth::public_pages(pages::routes(shop)); // <1>
    let account = LiveSession::new("account")
        .on_mount(haplak::auth::require_user) // <2>
        .layout(layout);
    let account = haplak::auth::user_pages(account);
    // ANCHOR_END: sessions
    let posts = web::routes(app.clone());
    let live = Live::new(app.clone(), &ctx.secret)
        .i18n(ctx.i18n.clone())
        .session_cookie(ctx.sessions.clone())
        .who(haplak::auth::who) // <3>
        .root_layout(root)
        .live_session(shop)
        .live_session(account);
    let users = haplak::auth::web::router(app, &live); // <4>
    let routes = ASSETS.router().merge(posts).merge(users);
    Ok(live.router_with(routes))
}
// ANCHOR_END: router
