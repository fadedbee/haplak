//! Pages that keep up: `ctx.watch` and `ctx.select` have a page's `refresh` run when something
//! it shows changes on any node, after a snapshot too, and stop when its tab closes.

use haplak::db::testing::{as_if_a_snapshot_were_installed, watches};
use haplak::db::{Models, query};
use haplak::testing::{Cluster, LiveClient, cluster};
use haplak::view::{Live, LiveSession};
use haplak::{App, Context, axum, prelude::*};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const SOON: Duration = Duration::from_secs(10);

#[haplak::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Customer {
    #[primary_key]
    username: String,
    name: String,
}

#[haplak::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Order {
    #[primary_key(serial)]
    id: u64,
    customer: Ref<Customer>,
    pence: u32,
}

struct State {
    db: Arc<Database>,
}

impl HasDb for State {
    fn db(&self) -> &Arc<Database> {
        &self.db
    }
}

/// The orders, and their number again in a component that watches them for itself.
#[derive(haplak::Template)]
#[template("tests/orders.heex")]
struct Orders {
    pence: Vec<u32>,
}

async fn pence(ctx: &LiveContext<State>) -> Vec<u32> {
    let orders = ctx.state().db.read_async(Freshness::Local, |tx| tx.all::<Order>()).await;
    orders.unwrap().iter().map(|o| o.pence).collect()
}

#[haplak::async_trait]
impl LiveView<State> for Orders {
    async fn mount(ctx: &mut LiveContext<State>, _: &Params) -> Result<Self, Refusal> {
        ctx.watch::<Order>(..)?;
        ctx.watch::<Customer>(..)?;
        Ok(Orders { pence: pence(ctx).await })
    }

    async fn refresh(&mut self, ctx: &mut LiveContext<State>) {
        self.pence = pence(ctx).await;
    }

    fn render(&self, ctx: &LiveContext<State>) -> Rendered {
        ctx.render(self)
    }
}

#[derive(haplak::Template)]
#[template("tests/count.heex")]
struct Count {
    orders: usize,
}

#[haplak::async_trait]
impl LiveComponent<State> for Count {
    type Assigns = ();

    async fn mount(ctx: &mut LiveContext<State>, _: ()) -> Self {
        let mut count = Count { orders: 0 };
        count.refresh(ctx).await;
        count
    }

    async fn update(&mut self, _: &mut LiveContext<State>, _: ()) {}

    async fn refresh(&mut self, ctx: &mut LiveContext<State>) {
        self.orders = ctx.select_value(&query!(SELECT COUNT(*) FROM Order)).await.unwrap();
    }

    fn render(&self, ctx: &LiveContext<State>) -> Rendered {
        ctx.render(self)
    }
}

/// How often `Latest` has refreshed.
static REFRESHES: AtomicUsize = AtomicUsize::new(0);

/// The latest order, with its customer's name: it watches nothing but what its query reads.
#[derive(haplak::Template)]
#[template("tests/latest.heex")]
struct Latest {
    latest: Vec<(u64, String)>,
}

impl Latest {
    async fn read(ctx: &mut LiveContext<State>) -> Latest {
        let latest = ctx.select(&query!(SELECT Order.id, Customer.name FROM Order JOIN Customer ORDER BY Order.id DESC LIMIT 1));
        Latest { latest: latest.await.unwrap() }
    }
}

#[haplak::async_trait]
impl LiveView<State> for Latest {
    async fn mount(ctx: &mut LiveContext<State>, _: &Params) -> Result<Self, Refusal> {
        Ok(Latest::read(ctx).await)
    }

    async fn refresh(&mut self, ctx: &mut LiveContext<State>) {
        REFRESHES.fetch_add(1, Ordering::SeqCst);
        *self = Latest::read(ctx).await;
    }

    fn render(&self, ctx: &LiveContext<State>) -> Rendered {
        ctx.render(self)
    }
}

fn app() -> App {
    App::new(Models::new().define::<Customer>().unwrap().define::<Order>().unwrap())
}

fn router(ctx: &Context) -> Result<axum::Router, String> {
    let live = Live::new(Arc::new(State { db: ctx.db.clone() }), &ctx.secret)
        .i18n(ctx.i18n.clone())
        .session_cookie(ctx.sessions.clone())
        .live_session(LiveSession::new("open").live::<Orders>("/").live::<Latest>("/latest"));
    Ok(live.router())
}

async fn put_customer(cluster: &Cluster, node: usize, username: &'static str, name: &'static str) {
    cluster.nodes[node].context.db.write_async(move |tx| tx.put(Customer { username: username.into(), name: name.into() })).await.unwrap();
}

async fn put_orders(cluster: &Cluster, node: usize, customer: &'static str, pence: &'static [u32]) {
    let put = cluster.nodes[node].context.db.write_async(move |tx| {
        let customer = tx.get::<Customer, _>(customer)?.unwrap();
        pence.iter().try_for_each(|&pence| tx.insert_serial(|id| Order { id, customer: Ref::of(&customer), pence }).map(drop))
    });
    put.await.unwrap();
}

/// Waits until `db` has `n` watches.
async fn has_watches(db: &Database, n: usize) {
    let start = std::time::Instant::now();
    while watches(db) != n {
        assert!(start.elapsed() < SOON, "{} watches, not {n}", watches(db));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_follows_what_it_watches_until_its_tab_closes() {
    let cluster = cluster("watching", 3, app, router).await;
    let db = cluster.nodes[0].context.db.clone();
    // (The framework watches some things for itself: the users, say. A watch of events that has
    // been dropped is forgotten at the next change.)
    put_customer(&cluster, 0, "ann", "Ann").await;
    let before = watches(&db);
    let mut page = LiveClient::connect(cluster.addr(0), "/", None).await.unwrap();
    assert_eq!(watches(&db), before + 2, "the page's, however much it watches, and its component's");
    // A change on another node, of more rows than any watch of events holds.
    put_orders(&cluster, 1, "ann", &[7, 8]).await;
    page.wait_until(SOON, |html| html.contains("<li>8</li>") && html.contains("2 orders")).await.unwrap();
    // As after a snapshot's install, which ends watches of events.
    as_if_a_snapshot_were_installed(&db);
    put_orders(&cluster, 2, "ann", &[9]).await;
    page.wait_until(SOON, |html| html.contains("<li>9</li>") && html.contains("3 orders")).await.unwrap();
    drop(page);
    has_watches(&db, before).await;
    drop(db);
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_selected_query_is_followed_as_it_is_now() {
    let cluster = cluster("selecting", 3, app, router).await;
    put_customer(&cluster, 0, "ann", "Ann").await;
    put_customer(&cluster, 0, "bob", "Bob").await;
    put_orders(&cluster, 0, "ann", &[1, 2]).await;
    let mut page = LiveClient::connect(cluster.addr(0), "/latest", None).await.unwrap();
    assert!(page.html().contains("2 for Ann"), "{}", page.html());
    put_customer(&cluster, 1, "ann", "Anna").await;
    page.wait_until(SOON, |html| html.contains("2 for Anna")).await.unwrap();
    put_orders(&cluster, 2, "bob", &[3]).await;
    page.wait_until(SOON, |html| html.contains("3 for Bob")).await.unwrap();
    // Neither what an earlier refresh read, nor what no refresh has, is watched now.
    let refreshes = REFRESHES.load(Ordering::SeqCst);
    put_customer(&cluster, 0, "ann", "Annie").await;
    put_customer(&cluster, 0, "cat", "Cat").await;
    put_customer(&cluster, 0, "bob", "Robert").await;
    page.wait_until(SOON, |html| html.contains("3 for Robert")).await.unwrap();
    assert_eq!(REFRESHES.load(Ordering::SeqCst), refreshes + 1);
    drop(page);
    cluster.stop().await;
}
