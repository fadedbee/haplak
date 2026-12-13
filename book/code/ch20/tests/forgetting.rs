//! Forgetting a customer: their account and email address gone from every
//! node, their orders kept without their name or delivery address; and an
//! address freed for someone else.

mod common;

use haplak::auth::UserIndex;
use haplak::db::Freshness;
use haplak::testing::http;
use haplak::view::TimeZone;
use shop::models::Order;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

// ANCHOR: forget
#[tokio::test(flavor = "multi_thread")]
async fn a_forgotten_customer_is_gone_from_every_node() {
    let cluster =
        haplak::testing::cluster("ch13-forget", 3, app, shop::router).await;
    let addr = cluster.addr(0);
    let ann = common::customer(&cluster, 0, "ann").await;
    let code = [("code", "linen-tea-towel")];
    let ann = common::cookie(
        &common::post(addr, "/basket/add", Some(&ann), &code).await,
    );
    let checkout = [
        ("email", "ann@example.com"),
        ("card", "4242 4242 4242 4242"),
        ("expiry", "12/40"),
        ("name", "Ann Example"),
        ("street", "1 Teapot Lane"),
        ("town", "Brewton"),
        ("postcode", "BR1 1TT"),
    ];
    let placed = common::check_out(addr, &ann, &checkout).await;
    let order_path = placed.unwrap();
    let page = http(addr, "GET", &order_path, Some(&ann), &[])
        .await
        .unwrap();
    assert!(page.body.contains("1 Teapot Lane"), "{}", page.body);

    let confirm = [("confirm", "ann")];
    let gone =
        common::post(addr, "/account/forget", Some(&ann), &confirm).await;
    assert_eq!(gone.location(), Some("/"));

    // On another node: no account, and the order kept without its
    // customer or its address.
    let n2 = &cluster.nodes[2].context.db;
    let (user, order) = n2
        .read(Freshness::Latest, |tx| {
            let user = tx.get_by(UserIndex::username, "ann")?;
            let orders = tx.all::<Order>()?;
            Ok((user, orders.into_iter().next().unwrap()))
        })
        .unwrap();
    assert!(user.is_none());
    assert_eq!(order.customer, None);
    assert_eq!(order.delivery, None); // <1>

    // A new "ann" isn't given the old one's orders.
    let new_ann = common::customer(&cluster, 1, "ann").await;
    let orders =
        http(cluster.addr(1), "GET", "/orders", Some(&new_ann), &[]);
    let orders = orders.await.unwrap().body;
    assert!(
        orders.contains("You haven&#39;t ordered anything yet."),
        "{orders}"
    );
    cluster.stop().await;
}
// ANCHOR_END: forget

// ANCHOR: unique
#[tokio::test(flavor = "multi_thread")]
async fn an_address_is_unique_until_its_owner_is_forgotten() {
    let cluster =
        haplak::testing::cluster("ch13-unique", 1, app, shop::router).await;
    let ctx = &cluster.nodes[0].context;
    common::customer(&cluster, 0, "ann").await;
    common::customer(&cluster, 0, "bob").await;
    let lang = ctx.i18n.lang("en-GB", TimeZone::UTC);
    let user = |name: &str| {
        ctx.auth
            .users()
            .unwrap()
            .into_iter()
            .find(|u| u.username.as_deref() == Some(name))
    };
    let base = "http://shop.example";

    let address = "ann@example.com";
    ctx.auth
        .set_email(&user("ann").unwrap(), address, &lang, base)
        .await
        .unwrap();
    let taken = ctx
        .auth
        .set_email(&user("bob").unwrap(), address, &lang, base)
        .await;
    assert!(taken.is_err(), "the address is ann's");

    shop::customers::forget(&ctx.db, user("ann").unwrap().id)
        .await
        .unwrap();
    let freed = ctx
        .auth
        .set_email(&user("bob").unwrap(), address, &lang, base)
        .await;
    assert!(freed.is_ok(), "{freed:?}");
    cluster.stop().await;
}
// ANCHOR_END: unique
