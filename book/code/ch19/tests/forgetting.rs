//! Forgetting a customer: their account and email address gone from every
//! node, their orders kept without their name or delivery address; and an
//! address freed for someone else.

mod common;

use haplak::auth::UserIndex;
use haplak::db::Freshness;
use haplak::testing::http;
use haplak::view::TimeZone;
use shop::pure::models::{Delivery, Order, OrderLine};

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

// ANCHOR: forget
#[tokio::test(flavor = "multi_thread")]
async fn a_forgotten_customer_is_gone_from_every_node() {
    let cluster =
        haplak::testing::cluster("ch19-forget", 3, app, shop::router).await;
    let addr = cluster.addr(0);
    let ann = common::customer(&cluster, 0, "ann").await;
    let towel = [("product", "8")];
    let ann = common::cookie(
        &common::post(addr, "/basket/add", Some(&ann), &towel).await,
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

    // On another node: no account, no address, and the order and its line
    // kept without their customer.
    let n2 = &cluster.nodes[2].context.db;
    let (user, order, lines, addresses) = n2
        .read(Freshness::Latest, |tx| {
            let user = tx.get_by(UserIndex::username, "ann")?;
            let order = tx.get::<Order, _>(&1)?.unwrap();
            let lines = tx.belonging_to::<OrderLine>(&order)?;
            Ok((user, order, lines.len(), tx.count::<Delivery>()?))
        })
        .unwrap();
    assert!(user.is_none());
    assert_eq!(order.customer, None);
    assert_eq!((lines, addresses), (1, 0)); // <1>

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
        haplak::testing::cluster("ch19-unique", 1, app, shop::router).await;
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
    // Gives a customer this address, as their account page does.
    let give = async |name: &str| {
        let password = "correct horse battery";
        let address = "ann@example.com";
        let customer = user(name).unwrap();
        let base = "http://shop.example";
        ctx.auth
            .set_email(None, &customer, password, address, &lang, base)
            .await
    };

    give("ann").await.unwrap();
    assert!(give("bob").await.is_err(), "the address is ann's");

    shop::customers::forget(&ctx.db, user("ann").unwrap().id)
        .await
        .unwrap();
    let freed = give("bob").await;
    assert!(freed.is_ok(), "{freed:?}");
    cluster.stop().await;
}
// ANCHOR_END: unique
