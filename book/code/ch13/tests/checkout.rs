//! Checking out: an order placed, its basket gone, and its confirmation
//! sent once, by one node; a declined card and a changed basket refused;
//! and checking out for logged-in customers only.

mod common;

use haplak::db::Freshness;
use haplak::testing::{Cluster, LiveClient, Outcome, http};
use shop::pure::models::Stock;
use std::time::Duration;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// Logs Ann in on node 0, with a towel in her basket; her session.
async fn ready(cluster: &Cluster) -> String {
    ready_on(cluster, 0, "ann").await
}

/// Logs a customer in on a node, with a towel in their basket; their
/// session.
async fn ready_on(cluster: &Cluster, node: usize, name: &str) -> String {
    let addr = cluster.addr(node);
    let who = common::customer(cluster, node, name).await;
    let towel = [("product", "8")];
    let added = common::post(addr, "/basket/add", Some(&who), &towel).await;
    common::cookie(&added)
}

/// The checkout form's fields.
fn form(card: &str) -> Vec<(&str, &str)> {
    form_for("ann@example.com", card)
}

fn form_for<'a>(email: &'a str, card: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("email", email),
        ("card", card),
        ("expiry", "12/40"),
        ("name", "Ann Example"),
        ("street", "1 Teapot Lane"),
        ("town", "Brewton"),
        ("postcode", "BR1 1TT"),
    ]
}

const GOOD: &str = "4242 4242 4242 4242";

// ANCHOR: placed
#[tokio::test(flavor = "multi_thread")]
async fn an_order_is_placed_and_confirmed_once() {
    let cluster =
        haplak::testing::cluster("ch13-order", 3, app, shop::router).await;
    let addr = cluster.addr(0);
    let session = ready(&cluster).await;

    let order = common::check_out(addr, &session, &form(GOOD)).await;
    let order = order.unwrap();
    assert_eq!(order, "/orders/1", "the shop's first order");
    let page = http(addr, "GET", &order, Some(&session), &[])
        .await
        .unwrap();
    assert!(
        page.body.contains("Thank you for your order"),
        "{}",
        page.body
    );
    let basket = http(addr, "GET", "/basket", Some(&session), &[]).await;
    assert!(basket.unwrap().body.contains("Your basket is empty."));

    // The towel it held is sold: gone from the stock, as from the basket.
    let read = cluster.nodes[0]
        .context
        .db
        .read(Freshness::Latest, |tx| tx.get::<Stock, _>(&8));
    let towel = read.unwrap().unwrap();
    assert_eq!((towel.stock, towel.held), (19, 0)); // <1>

    // The confirmation: sent by one node of the three, once.
    let mut sent = Vec::new();
    for _ in 0..100 {
        sent = cluster.mail.sent();
        if !sent.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(cluster.mail.sent().len(), 1);
    assert_eq!(sent[0].to, "ann@example.com");
    assert!(sent[0].text.contains("Thank you for your order, #1."));
    assert!(sent[0].text.contains("1 × Linen tea towel, at £9.00 each"));
    cluster.stop().await;
}
// ANCHOR_END: placed

// ANCHOR: numbers
/// Two customers check out at once, on different nodes: their orders are
/// numbered 1 and 2, each email names its own, and neither customer can
/// see the other's order by guessing its number.
#[tokio::test(flavor = "multi_thread")]
async fn orders_are_numbered_and_private() {
    let cluster =
        haplak::testing::cluster("ch13-ids", 3, app, shop::router).await;
    let ann = ready_on(&cluster, 0, "ann").await;
    let bob = ready_on(&cluster, 1, "bob").await;
    let ann_form = form(GOOD);
    let bob_form = form_for("bob@example.com", GOOD);
    let (a, b) = tokio::join!(
        common::check_out(cluster.addr(0), &ann, &ann_form),
        common::check_out(cluster.addr(1), &bob, &bob_form),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let mut both = [a.as_str(), b.as_str()];
    both.sort();
    assert_eq!(both, ["/orders/1", "/orders/2"]); // <1>

    // Each confirmation names its own order's number.
    let mut sent = Vec::new();
    for _ in 0..100 {
        sent = cluster.mail.sent();
        if sent.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for (to, order) in [("ann@example.com", &a), ("bob@example.com", &b)] {
        let number = order.trim_start_matches("/orders/");
        let mail = sent.iter().find(|m| m.to == to).unwrap();
        let named = format!("Thank you for your order, #{number}.");
        assert!(mail.text.contains(&named), "{}", mail.text);
    }

    // Numbers are easy to guess: Ann can't see Bob's order.
    let addr = cluster.addr(0);
    let peek = http(addr, "GET", &b, Some(&ann), &[]).await.unwrap();
    assert_eq!(peek.status, 404); // <2>
    let mine = http(addr, "GET", &a, Some(&ann), &[]).await.unwrap();
    assert_eq!(mine.status, 200);
    cluster.stop().await;
}
// ANCHOR_END: numbers

// ANCHOR: refused
#[tokio::test(flavor = "multi_thread")]
async fn a_declined_card_or_a_changed_basket_is_refused() {
    let cluster =
        haplak::testing::cluster("ch13-back", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let session = ready(&cluster).await;

    let declined = form("4000 0000 0000 0002");
    let shown = common::check_out(addr, &session, &declined).await;
    assert!(shown.unwrap_err().contains("The card was declined"));

    // The page shows one towel; meanwhile, in another tab, a second goes
    // in the basket.
    let mut page = LiveClient::connect(addr, "/checkout", Some(&session))
        .await
        .unwrap();
    let towel = [("product", "8")];
    common::post(addr, "/basket/add", Some(&session), &towel).await;
    let sent = page.submit("place", &form(GOOD)).await.unwrap();
    assert_eq!(sent, Outcome::Stayed); // <1>
    let html = page.html();
    assert!(html.contains("Your basket has changed"), "{html}");
    assert!(html.contains("2 × Linen tea towel"), "{html}"); // <2>

    let basket = http(addr, "GET", "/basket", Some(&session), &[]).await;
    assert!(basket.unwrap().body.contains("2 × Linen tea towel"));
    assert!(cluster.mail.sent().is_empty());
    cluster.stop().await;
}
// ANCHOR_END: refused

#[tokio::test(flavor = "multi_thread")]
async fn checking_out_is_for_logged_in_customers() {
    let cluster =
        haplak::testing::cluster("ch13-login", 1, app, shop::router).await;
    let away = http(cluster.addr(0), "GET", "/checkout", None, &[]).await;
    assert_eq!(away.unwrap().location(), Some("/login"));
    cluster.stop().await;
}
