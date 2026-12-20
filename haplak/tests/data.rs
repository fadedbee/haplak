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

    // An admin no longer: the open page shows nothing more.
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
    assert!(matches!(orders.patch("/admin/data/Order").await, Ok(haplak::testing::Outcome::Redirected(_))));
    cluster.stop().await;
}
