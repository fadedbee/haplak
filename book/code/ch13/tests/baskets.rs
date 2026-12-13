//! Baskets: putting a product in holds it, putting it back returns it, a
//! sold-out product is refused, two baskets racing for the last one on two
//! nodes can't both have it, and every node checks the lines' references.

use haplak::db::Ref;
use haplak::db::{Error, Freshness};
use haplak::testing::{LiveClient, http};
use shop::models::{Basket, Line, Product};
use std::net::SocketAddr;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// Posts "put one in the basket" for a product, as its page's form does.
async fn put_in(
    addr: SocketAddr,
    code: &str,
    cookie: Option<&str>,
) -> haplak::testing::HttpReply {
    let page = format!("/products/{code}");
    let html = http(addr, "GET", &page, cookie, &[]).await.unwrap().body;
    let token =
        html.split("name=\"csrf-token\" content=\"").nth(1).unwrap();
    let token = token.split('"').next().unwrap();
    let form = [("_csrf_token", token), ("code", code)];
    http(addr, "POST", "/basket/add", cookie, &form)
        .await
        .unwrap()
}

/// How many of a product the shop has on its shelves, as node `db` reads
/// it, up to date.
fn stock(db: &haplak::db::Database, code: &str) -> u32 {
    db.read(Freshness::Latest, |tx| {
        Ok(tx.get::<Product, _>(code)?.unwrap().stock)
    })
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_basket_holds_its_products_until_they_are_put_back() {
    let cluster =
        haplak::testing::cluster("ch06-basket", 1, app, shop::router).await;
    let (addr, db) = (cluster.addr(0), &cluster.nodes[0].context.db);

    let added = put_in(addr, "brown-betty-4", None).await;
    assert_eq!(added.location(), Some("/basket"));
    let cookie = format!("session={}", added.cookie("session").unwrap());
    assert_eq!(stock(db, "brown-betty-4"), 5);

    let mut basket = LiveClient::connect(addr, "/basket", Some(&cookie))
        .await
        .unwrap();
    let html = basket.html();
    assert!(html.contains("1 × Brown Betty teapot, four cups"), "{html}");
    assert!(html.contains("Total: £24.00"), "{html}");

    basket
        .click("remove", &[("code", "brown-betty-4")])
        .await
        .unwrap();
    basket
        .wait_until(std::time::Duration::from_secs(5), |html| {
            html.contains("Your basket is empty.")
        })
        .await
        .unwrap();
    assert_eq!(stock(db, "brown-betty-4"), 6);
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sold_out_product_is_refused() {
    let cluster =
        haplak::testing::cluster("ch06-sold-out", 1, app, shop::router)
            .await;
    let addr = cluster.addr(0);
    assert_eq!(
        put_in(addr, "baking-at-home", None).await.location(),
        Some("/basket")
    );

    let late = put_in(addr, "baking-at-home", None).await;
    let back = "/products/baking-at-home?problem=sold-out";
    assert_eq!(late.location(), Some(back));
    let page = http(addr, "GET", back, None, &[]).await.unwrap().body;
    assert!(
        page.contains("someone else has just taken the last one"),
        "{page}"
    );
    assert!(page.contains("<button disabled>"), "{page}");
    cluster.stop().await;
}

// ANCHOR: race
#[tokio::test(flavor = "multi_thread")]
async fn two_baskets_race_for_the_last_book_and_one_wins() {
    let cluster =
        haplak::testing::cluster("ch06-race", 3, app, shop::router).await;
    let (n0, n1) =
        (&cluster.nodes[0].context.db, &cluster.nodes[1].context.db);
    let book = "baking-at-home"; // one in stock

    let (ann, bob) = tokio::join!(
        // <1>
        shop::baskets::add(n0, "ann".into(), book.into(), 0),
        shop::baskets::add(n1, "bob".into(), book.into(), 0),
    );

    let refused =
        |r: &Result<(), Error>| matches!(r, Err(Error::Refused(_)));
    let one_won = ann.is_ok() != bob.is_ok(); // <2>
    let other_refused = refused(&ann) || refused(&bob);
    assert!(one_won && other_refused, "{ann:?} {bob:?}");
    let n2 = &cluster.nodes[2].context.db;
    assert_eq!(stock(n2, book), 0); // <3>
    let baskets = n2
        .read(Freshness::Latest, |tx| tx.all::<Basket>())
        .unwrap();
    assert_eq!(baskets.len(), 1, "{baskets:?}"); // <4>
    cluster.stop().await;
}
// ANCHOR_END: race

// ANCHOR: checked
#[tokio::test(flavor = "multi_thread")]
async fn every_node_checks_a_baskets_references() {
    let cluster =
        haplak::testing::cluster("ch06-refs", 1, app, shop::router).await;
    let db = &cluster.nodes[0].context.db;
    let teapot = "brown-betty-4";
    shop::baskets::add(db, "ann".into(), teapot.into(), 0)
        .await
        .unwrap();

    // A product in a basket can't be deleted.
    let removed = db.write(|tx| tx.delete::<Product, _>(teapot));
    let refused = Error::Referenced {
        model: "Product".into(),
        by: "Basket".into(),
        count: 1,
    };
    assert_eq!(removed.unwrap_err(), refused); // <1>

    // A line naming a product that was never written: a bug, refused.
    let mut ghost = shop::core::catalogue::first_products().remove(0);
    ghost.code = "no-such-teapot".into(); // <2>
    let written = db.write(|tx| {
        let mut basket = tx.get::<Basket, _>("ann")?.unwrap();
        let line = Line {
            product: Ref::of(&ghost),
            quantity: 1,
        };
        basket.lines.push(line);
        tx.update(basket)
    });
    let dangling = Error::ForeignKeyViolation {
        model: "Basket".into(),
        index: "lines.product".into(),
        references: "Product".into(),
    };
    assert_eq!(written.unwrap_err(), dangling); // <3>
    cluster.stop().await;
}
// ANCHOR_END: checked
