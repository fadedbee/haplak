//! The app: its models, its pages and the layout around them.
//!
//! `main.rs` runs it with `haplak::App`; [`app`] and [`router`] are here,
//! in the library, so the tests in `tests/` can start it too.

mod admin;
pub mod api;
pub mod background;
pub mod baskets;
pub mod customers;
mod feeds;
pub mod orders;
mod pages;
pub mod pure;
pub mod search;
mod seed;
mod web;

pub use seed::seed;

use crate::pure::paths;
use haplak::auth::{Auth, AuthConfig, Budget, HasAuth};
use haplak::db::{Database, Models};
use haplak::view::{
    Assets, Catalogue, Flash, I18n, JournalReporter, Live, LiveContext,
    LiveSession, Page, Rate, Rendered, SessionCookie, Template, escape,
};
use pure::models::Product;
use pure::models::old::ProductV1;
use pure::settings::Settings;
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
        .define::<pure::models::Order>()?
        .define::<pure::models::OrderLine>()?
        .define::<pure::models::Delivery>()?
        .define::<pure::models::Task>()?
        .define::<pure::models::Word>()?
        .view::<pure::models::Stock>()?;
    // haplak: models
    Ok(models)
}
// ANCHOR_END: models

/// The shop's name, as people see it in emails.
pub const NAME: &str = "Kettle & Crumb";

// ANCHOR: app
/// The app, ready to run or to start in a test.
pub fn app() -> haplak::Result<haplak::App> {
    let users = AuthConfig {
        app_name: NAME.into(),
        first_user: Some("admin".into()), // <1>
        open_signup: true,                // <2>
        signup_budget: Budget::new(25, 100), // <3>
        admins_need_2fa: true,            // <4>
        ..AuthConfig::default()
    };
    let app = haplak::App::new(models()?)
        .name(NAME)
        .auth(users)
        .settings::<Settings>(); // <4>
    // ANCHOR: migrate
    let app = app.migrate_from::<ProductV1, Product>(Product::from)?;
    // ANCHOR_END: migrate
    // ANCHOR: deadline
    let app = app.on_deadline(
        pure::models::BasketIndex::empty_at,
        background::empty_basket,
    );
    // ANCHOR_END: deadline
    Ok(app.catalogue(CATALOGUE).on_start(on_start))
}
// ANCHOR_END: app

// ANCHOR: on_start
/// What each node does as it starts, with its database open: fill an empty
/// catalogue, and schedule the daily report.
fn on_start(ctx: &haplak::Context) -> Result<(), String> {
    match seed(&ctx.db) {
        Ok(0) => {}
        Ok(n) => println!(
            "n{}: seeded the catalogue with {n} products",
            ctx.node
        ),
        Err(e) => return Err(format!("seeding the catalogue: {e}")),
    }
    background::schedule(ctx, ctx.settings()?)
        .map_err(|e| format!("scheduling the report: {e}"))?;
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
    /// The shop's messages, and which languages it has them in.
    pub i18n: Arc<I18n>,
    /// The site's address, from the config, for links outside a page.
    pub base_url: Option<String>,
    /// The shop's own settings, from the config and the command line.
    pub settings: Settings,
}

/// How haplak-auth's pages and routes find the users in the shop's state.
impl HasAuth for App {
    fn auth(&self) -> &Auth {
        &self.auth
    }
}
// ANCHOR_END: state

// ANCHOR: layout
/// The layout around every page: the bar, the page, the footer.
#[derive(haplak::Template)]
#[template("layout.heex")]
struct Layout<'a> {
    node: String,
    flash: &'a Flash,
    /// Who is logged in, if anyone.
    user: Option<&'a str>,
    /// Whether they're an admin, and may add people.
    admin: bool,
    may_add: bool,
    /// For the "Log out" form.
    csrf: &'a str,
    /// The page's language, and every language the shop speaks.
    lang: &'a str,
    langs: Vec<&'a str>,
    inner: Rendered,
}

/// A language's name, in that language.
fn language_name(tag: &str) -> haplak::view::Message {
    match tag {
        "en-US" => haplak::msg!("app-lang-en-US"),
        "fr" => haplak::msg!("app-lang-fr"),
        _ => haplak::msg!("app-lang-en-GB"),
    }
}

fn layout(ctx: &LiveContext<App>, inner: Rendered) -> Rendered {
    let auth = &ctx.state().auth;
    let me = auth.current(ctx.session());
    let admin = me.as_ref().is_some_and(|u| u.admin);
    let may_add = me
        .as_ref()
        .is_some_and(|u| auth.may_invite(u) || auth.may_register_others(u));
    Layout {
        admin,
        may_add,
        node: ctx.state().node.clone(),
        flash: ctx.flash(),
        user: me.as_ref().map(|u| u.name()), // <1>
        csrf: ctx.csrf_token(),
        lang: ctx.lang().tag(),
        langs: ctx.state().i18n.locales(),
        inner,
    }
    .render(ctx.lang())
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
<link rel="alternate" type="application/atom+xml" href="{feed}">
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
        feed = paths::feed(),
        head = page.head,
        body = page.body,
    )
}
// ANCHOR_END: root

// ANCHOR: guard
/// The export download's check: admins only.
fn admins_only(app: &Arc<App>) -> haplak::export::web::Guard {
    use haplak::axum::response::{IntoResponse, Redirect};
    let app = app.clone();
    Arc::new(move |parts| {
        match app.auth.current(&app.sessions.read(&parts.headers)) {
            Some(user) if user.admin => Ok(()),
            Some(_) => {
                Err(haplak::axum::http::StatusCode::FORBIDDEN
                    .into_response())
            }
            None => {
                Err(Redirect::to(&haplak::auth::paths::login())
                    .into_response())
            }
        }
    })
}
// ANCHOR_END: guard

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
        i18n: ctx.i18n.clone(),
        base_url: ctx.config.base_url.clone(),
        // ANCHOR: read_settings
        settings: ctx.settings()?,
        // ANCHOR_END: read_settings
    });
    // ANCHOR: sessions
    let shop = LiveSession::new("shop").layout(layout);
    let shop = haplak::auth::public_pages(pages::routes(shop)); // <1>
    let account = LiveSession::new("account")
        .on_mount(haplak::auth::require_user) // <2>
        .layout(layout);
    let account = haplak::auth::user_pages(pages::account_routes(account));
    // ANCHOR_END: sessions
    // ANCHOR: admin
    let admin = LiveSession::new("admin")
        .on_mount(admin::require_admin)
        .layout(layout);
    let admin = pages::admin_routes(admin);
    // ANCHOR_END: admin
    // ANCHOR: status
    let admin = haplak::status::pages(admin);
    // ANCHOR_END: status
    // ANCHOR: data
    let admin = haplak::data::pages(admin);
    // ANCHOR_END: data
    let posts = web::routes(app.clone());
    let live = Live::new(app.clone(), &ctx.secret)
        .i18n(ctx.i18n.clone())
        .session_cookie(ctx.sessions.clone())
        .who(haplak::auth::who) // <3>
        // ANCHOR: reporter
        .reporter(JournalReporter::new(format!("n{}", ctx.node)))
        // ANCHOR_END: reporter
        .root_layout(root)
        .live_session(shop)
        .live_session(account)
        .live_session(admin);
    let users = haplak::auth::web::router(app.clone(), &live); // <4>
    // ANCHOR: outside
    let limit = live.rate_limit("api", &[Rate::per_minute(120)]);
    let api = api::routes(app.clone()).route_layer(limit); // <5>
    let export =
        haplak::export::web::router(ctx.db.clone(), admins_only(&app)); // <6>
    let routes = ASSETS.router().merge(posts).merge(users);
    let routes = routes.merge(api).merge(feeds::routes(app)).merge(export);
    // ANCHOR_END: outside
    Ok(live.router_with(routes))
}
// ANCHOR_END: router
