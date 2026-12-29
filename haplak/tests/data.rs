//! The data pages: every table, its rows and where they lead, for admins only, and never what
//! a model says isn't for showing.

use haplak::auth::{Auth, HasAuth, User, UserIndex, paths};
use haplak::testing::{Cluster, LiveClient, cluster, http, post, session_cookie};
use haplak::view::{Live, LiveSession};
use haplak::{App, Context, axum, db::Models, prelude::*};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[haplak::model(table_id = 1, version = 1, index(fields(customer, code)))]
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Order {
    #[primary_key(serial)]
    id: u64,
    customer: Ref<User>,
    code: String,
    #[index]
    #[export(skip)]
    address: String,
    #[sum]
    #[sum(by = customer)]
    pence: i64,
    /// Not for showing, so nor is its sum.
    #[export(skip)]
    #[sum]
    discount_pence: i64,
}

struct State {
    auth: Arc<Auth>,
}

impl HasAuth for State {
    fn auth(&self) -> &Auth {
        &self.auth
    }
}

fn app() -> App {
    App::new(Models::new().define::<Order>().unwrap())
}

fn router(ctx: &Context) -> Result<axum::Router, String> {
    let state = Arc::new(State { auth: ctx.auth.clone() });
    let live = Live::new(state.clone(), &ctx.secret)
        .i18n(ctx.i18n.clone())
        .session_cookie(ctx.sessions.clone())
        .live_session(haplak::auth::public_pages(LiveSession::new("open")))
        .live_session(haplak::data::pages(LiveSession::new("admin")));
    let users = haplak::auth::web::router(state, &live);
    Ok(live.router_with(users))
}

async fn register(cluster: &Cluster, name: &str) -> String {
    let password = "correct horse battery";
    session_cookie(&post(cluster.addr(0), &paths::register(), &[("username", name), ("password", password), ("confirm", password)]).await)
}

#[tokio::test(flavor = "multi_thread")]
async fn admins_look_at_the_data_and_no_one_else() {
    let cluster = cluster("data", 1, app, router).await;
    let (addr, db) = (cluster.addr(0), cluster.nodes[0].context.db.clone());
    let (ann, bob) = (register(&cluster, "ann").await, register(&cluster, "bob").await);
    let make = db.clone();
    let bobs = tokio::task::spawn_blocking(move || {
        make.write(|tx| {
            let mut ann = tx.get_by(UserIndex::username, "ann")?.unwrap();
            ann.admin = true;
            let ann = tx.update(ann)?;
            let bob = tx.get_by(UserIndex::username, "bob")?.unwrap();
            for i in 1..=30 {
                let customer = Ref::of(if i % 10 == 0 { &bob } else { &ann });
                tx.insert_serial(|id| Order { id, customer, code: format!("<code {i}>"), address: "1 Secret Street".into(), pence: i, discount_pence: 1_000_000 })?;
            }
            Ok(bob.id)
        })
    })
    .await
    .unwrap()
    .unwrap()
    .value;

    for path in ["/admin/data", "/admin/data/User", "/admin/data/User?key=2"] {
        assert_eq!(http(addr, "GET", path, Some(&bob), &[]).await.unwrap().status, 403, "{path}");
        let anyone = http(addr, "GET", path, None, &[]).await.unwrap();
        assert_eq!(anyone.location(), Some(paths::login().as_str()), "{path}");
    }
    assert_eq!(http(addr, "GET", "/admin/data/Nothing", Some(&ann), &[]).await.unwrap().status, 404);

    let page = |path: &str| {
        let (path, ann) = (path.to_string(), ann.clone());
        async move { LiveClient::connect(addr, &path, Some(&ann)).await.unwrap() }
    };
    let tables = page(haplak::data::PATH).await.html();
    assert!(tables.contains(r#"href="/admin/data/Order""#) && tables.contains("<td>30</td>"), "{tables}");

    // The newest first, as many as asked for, and what isn't to be shown says so.
    let mut orders = page("/admin/data/order").await;
    let html = orders.html();
    assert!(html.contains("30 rows.") && html.contains("&lt;code 30&gt;") && !html.contains("code 5&gt;"), "{html}");
    assert!(html.contains("(hidden)") && !html.contains("Secret Street"), "{html}");
    assert!(html.contains(r#"href="/admin/data/Order?key=30""#) && html.contains(&format!("href=\"/admin/data/User?key={bobs}\"")), "{html}");
    assert!(html.contains(r#"<option value="customer_code""#) && !html.contains(r#"<option value="address""#), "{html}");
    // Its sums: the whole table's total, each customer's, and one that isn't shown.
    assert!(html.contains("<h2>Sums</h2>") && html.contains(">465<"), "1 + 2 + .. + 30: {html}");
    assert!(html.contains(&format!("customer {bobs}")) && html.contains(">60<"), "10 + 20 + 30: {html}");
    assert!(html.contains("Not shown: Order&#39;s sum discount_pence adds up a field that isn&#39;t shown.") && !html.contains("30000000"), "{html}");
    orders.patch("/admin/data/Order?shown=50").await.unwrap();
    assert!(orders.html().contains("&lt;code 1&gt;") && !orders.html().contains("Show more"));

    // By an index over two fields, by its first.
    orders.patch(&format!("/admin/data/Order?by=customer_code&range={bobs}&from=first")).await.unwrap();
    let html = orders.html();
    assert!(html.contains("code 10&gt;") && html.contains("code 30&gt;") && !html.contains("code 11&gt;"), "{html}");
    orders.patch("/admin/data/Order?by=address&range=A..").await.unwrap();
    assert!(orders.html().contains("isn&#39;t shown"), "{}", orders.html());
    orders.patch("/admin/data/Order?range=ten").await.unwrap();
    assert!(orders.html().contains("That can&#39;t be shown"), "{}", orders.html());

    // One row, where it leads, and what leads to it.
    let html = page("/admin/data/Order?key=10").await.html();
    assert!(html.contains(&format!("href=\"/admin/data/User?key={bobs}\"")) && html.contains("(hidden)"), "{html}");
    assert!(!html.contains("<h2>Sums</h2>"), "a row's page has no sums: {html}");
    let html = page(&format!("/admin/data/User?key={bobs}")).await.html();
    assert!(html.contains("bob") && html.contains("(secret)") && !html.contains("argon2"), "{html}");
    assert!(html.contains(&format!("href=\"/admin/data/Order?by=customer&amp;range={bobs}\"")), "{html}");
    assert!(page("/admin/data/User?key=99").await.html().contains("There is no row"));

    // An admin no longer: the open page is closed, and refused as it comes back.
    tokio::task::spawn_blocking(move || {
        db.write(|tx| {
            let mut ann: User = tx.get_by(UserIndex::username, "ann")?.unwrap();
            ann.admin = false;
            tx.update(ann)
        })
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(orders.told_to_leave(std::time::Duration::from_secs(10)).await.unwrap(), "ended");
    assert_eq!(http(addr, "GET", "/admin/data/Order", Some(&ann), &[]).await.unwrap().status, 403);
    cluster.stop().await;
}

/// Every page for admins only, and the export download: a visitor, a user, an admin who must log
/// in with a code but doesn't yet, and the same admin once they do.
#[cfg(all(feature = "auth-totp", feature = "export"))]
#[tokio::test(flavor = "multi_thread")]
async fn an_admin_without_a_code_is_sent_to_set_it_up() {
    use haplak::auth::pure::totp;

    let codes = || app().auth(haplak::auth::AuthConfig { admins_need_2fa: true, ..Default::default() });
    let routes = |ctx: &Context| {
        let state = Arc::new(State { auth: ctx.auth.clone() });
        let live = Live::new(state.clone(), &ctx.secret)
            .i18n(ctx.i18n.clone())
            .session_cookie(ctx.sessions.clone())
            .live_session(haplak::auth::public_pages(LiveSession::new("open")))
            .live_session(haplak::data::pages(haplak::status::pages(LiveSession::new("admin"))));
        let auth = ctx.auth.clone();
        let export = haplak::export::web::router(ctx.db.clone(), Arc::new(move |parts| auth.check_admin(&parts.headers)));
        let users = haplak::auth::web::router(state, &live);
        Ok(live.router_with(users.merge(export)))
    };
    const PAGES: [&str; 5] = ["/admin/status", "/admin/data", "/admin/data/User", "/admin/data/User?key=1", "/admin/export"];
    let answers = async |addr, who: Option<&String>| {
        let mut found = Vec::new();
        for path in PAGES {
            let reply = http(addr, "GET", path, who.map(String::as_str), &[]).await.unwrap();
            found.push((reply.status, reply.location().map(str::to_string)));
        }
        found
    };
    let make_admin = async |cluster: &Cluster| {
        let db = cluster.nodes[0].context.db.clone();
        let write = tokio::task::spawn_blocking(move || {
            db.write(|tx| {
                let mut ann: User = tx.get_by(UserIndex::username, "ann")?.unwrap();
                ann.admin = true;
                tx.update(ann.clone())?;
                Ok(ann)
            })
        });
        write.await.unwrap().unwrap().value
    };

    let cluster_1 = cluster("data-codes", 1, codes, routes).await;
    let addr = cluster_1.addr(0);
    let ann = register(&cluster_1, "ann").await;
    let to = |page: String| vec![(303, Some(page)); PAGES.len()];
    assert_eq!(answers(addr, None).await, to(paths::login()));
    assert_eq!(answers(addr, Some(&ann)).await, vec![(403, None); PAGES.len()]);
    let user = make_admin(&cluster_1).await;
    assert_eq!(answers(addr, Some(&ann)).await, to(paths::two_factor()));
    let auth = cluster_1.nodes[0].context.auth.clone();
    let secret = auth.begin_two_factor(None, &user, "correct horse battery").await.unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    auth.confirm_two_factor(&user, &totp::code(&secret, totp::step(now)), None).await.unwrap();
    assert_eq!(answers(addr, Some(&ann)).await, vec![(200, None); PAGES.len()]);
    cluster_1.stop().await;

    // A cluster's own config has the last word, here on this machine.
    let local = haplak::testing::cluster_with("data-no-codes", 1, codes, routes, |config| config.auth.admins_need_2fa = Some(false)).await;
    let ann = register(&local, "ann").await;
    make_admin(&local).await;
    assert_eq!(answers(local.addr(0), Some(&ann)).await, vec![(200, None); PAGES.len()]);
    local.stop().await;
}
