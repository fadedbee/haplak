//! The admins: the first user is one; the shop's admin pages and routes
//! are theirs alone; and closing registration on one node closes it on
//! every node.

mod common;

use haplak::auth::UserIndex;
use haplak::db::Freshness;
use haplak::testing::http;
use std::time::Duration;

/// A password good enough to register with.
const PASSWORD: &str = "correct horse battery";

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

// ANCHOR: first
#[tokio::test(flavor = "multi_thread")]
async fn the_first_user_is_an_admin() {
    let cluster =
        haplak::testing::cluster("ch08-first", 3, app, shop::router).await;
    let db = &cluster.nodes[2].context.db;
    let mut admin = None;
    for _ in 0..50 {
        let read = db
            .read(Freshness::Latest, |tx| {
                tx.get_by(UserIndex::username, "admin")
            });
        admin = read.unwrap();
        if admin.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(admin.is_some_and(|user| user.admin));
    cluster.stop().await;
}
// ANCHOR_END: first

// ANCHOR: pages
#[tokio::test(flavor = "multi_thread")]
async fn the_admin_pages_are_for_admins_only() {
    let cluster =
        haplak::testing::cluster("ch08-pages", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let stock = "/admin/stock";

    let nobody = http(addr, "GET", stock, None, &[]).await.unwrap();
    assert_eq!(nobody.location(), Some("/login"));

    let ann = common::customer(&cluster, 0, "ann").await;
    let customer = http(addr, "GET", stock, Some(&ann), &[]).await.unwrap();
    assert_eq!(customer.status, 403);
    let form = "/admin/products/new";
    let refused = http(addr, "GET", form, Some(&ann), &[]).await.unwrap();
    assert_eq!(refused.status, 403);

    let staff = common::admin(&cluster, 0, "staff").await;
    let page = http(addr, "GET", stock, Some(&staff), &[]).await.unwrap();
    let html = page.body;
    let at =
        |name: &str| html.find(name).unwrap_or_else(|| panic!("{html}"));
    assert!(at("Baking at Home") < at("Linen tea towel")); // 1 before 20
    cluster.stop().await;
}
// ANCHOR_END: pages

// ANCHOR: closed
#[tokio::test(flavor = "multi_thread")]
async fn closing_registration_on_one_node_closes_it_everywhere() {
    let cluster =
        haplak::testing::cluster("ch08-closed", 3, app, shop::router).await;
    common::admin(&cluster, 0, "staff").await;
    let auth = &cluster.nodes[0].context.auth;
    let staff =
        auth.users().unwrap().into_iter().find(|u| u.admin).unwrap();
    auth.set_signups(&staff, false).await.unwrap();

    let ben = [
        ("username", "ben"),
        ("password", PASSWORD),
        ("confirm", PASSWORD),
    ];
    let late = common::post(cluster.addr(2), "/register", None, &ben).await;
    assert_eq!(late.location(), Some("/register?problem=closed"));
    cluster.stop().await;
}
// ANCHOR_END: closed
