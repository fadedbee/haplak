//! Customers: registering on one node and logging in on another, a
//! session that every node accepts, a basket kept across logging in, and
//! the account page for logged-in customers only.

use haplak::testing::{HttpReply, http};
use std::net::SocketAddr;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// A token against forgery, from any page: tokens aren't tied to one.
async fn token(addr: SocketAddr, cookie: Option<&str>) -> String {
    let html = http(addr, "GET", "/", cookie, &[]).await.unwrap().body;
    let after =
        html.split("name=\"csrf-token\" content=\"").nth(1).unwrap();
    after.split('"').next().unwrap().to_string()
}

/// Posts a form, with a fresh token, as a browser would.
async fn post(
    addr: SocketAddr,
    path: &str,
    cookie: Option<&str>,
    fields: &[(&str, &str)],
) -> HttpReply {
    let token = token(addr, cookie).await;
    let mut form = vec![("_csrf_token", token.as_str())];
    form.extend_from_slice(fields);
    http(addr, "POST", path, cookie, &form).await.unwrap()
}

/// The `Cookie` header a reply's session cookie makes.
fn cookie(reply: &HttpReply) -> String {
    format!("session={}", reply.cookie("session").unwrap())
}

const ANN: &[(&str, &str)] = &[
    ("username", "ann"),
    ("password", "correct horse"),
    ("confirm", "correct horse"),
];

// ANCHOR: nodes
#[tokio::test(flavor = "multi_thread")]
async fn a_session_made_on_one_node_works_on_every_node() {
    let cluster =
        haplak::testing::cluster("ch07-nodes", 3, app, shop::router).await;
    let registered = post(cluster.addr(0), "/register", None, ANN).await;
    assert_eq!(registered.location(), Some("/"));

    // Logging in on node 2, at once: node 2 waits until it has the user.
    let login = &ANN[..2];
    let logged_in = post(cluster.addr(2), "/login", None, login).await;
    assert_eq!(logged_in.location(), Some("/"));

    let session = cookie(&logged_in);
    let home = http(cluster.addr(1), "GET", "/", Some(&session), &[]).await;
    let home = home.unwrap().body;
    assert!(home.contains("Logged in as ann"), "{home}");
    assert!(home.contains("Served by node 1"), "{home}");
    cluster.stop().await;
}
// ANCHOR_END: nodes

// ANCHOR: basket
#[tokio::test(flavor = "multi_thread")]
async fn a_basket_is_kept_when_its_visitor_logs_in() {
    let cluster =
        haplak::testing::cluster("ch07-basket", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    post(addr, "/register", None, ANN).await;

    let code = [("code", "linen-tea-towel")];
    let added = post(addr, "/basket/add", None, &code).await;
    let anonymous = cookie(&added);

    let logged_in = post(addr, "/login", Some(&anonymous), &ANN[..2]).await;
    let session = cookie(&logged_in);
    let basket = http(addr, "GET", "/basket", Some(&session), &[]).await;
    let basket = basket.unwrap().body;
    assert!(basket.contains("1 × Linen tea towel"), "{basket}");
    assert!(basket.contains("Logged in as ann"), "{basket}");
    cluster.stop().await;
}
// ANCHOR_END: basket

// ANCHOR: account
#[tokio::test(flavor = "multi_thread")]
async fn the_account_page_is_for_logged_in_customers() {
    let cluster =
        haplak::testing::cluster("ch07-account", 1, app, shop::router)
            .await;
    let addr = cluster.addr(0);
    let away = http(addr, "GET", "/account", None, &[]).await.unwrap();
    assert_eq!(away.location(), Some("/login"));

    let session = cookie(&post(addr, "/register", None, ANN).await);
    let account = http(addr, "GET", "/account", Some(&session), &[]).await;
    let account = account.unwrap().body;
    assert!(account.contains("Change your password"), "{account}");
    assert!(account.contains("Served by node 0"), "{account}");

    // A wrong password is turned away.
    let wrong = [("username", "ann"), ("password", "wrong horse")];
    let refused = post(addr, "/login", None, &wrong).await;
    assert_eq!(refused.location(), Some("/login?problem=wrong"));
    cluster.stop().await;
}
// ANCHOR_END: account

#[tokio::test(flavor = "multi_thread")]
async fn a_customer_stays_logged_in_when_their_basket_is_made() {
    let cluster =
        haplak::testing::cluster("basket-login", 1, app, shop::router)
            .await;
    let addr = cluster.addr(0);
    let session = cookie(&post(addr, "/register", None, ANN).await);

    let code = [("code", "linen-tea-towel")];
    let added = post(addr, "/basket/add", Some(&session), &code).await;
    let session = cookie(&added); // a new basket: a new cookie
    let basket = http(addr, "GET", "/basket", Some(&session), &[]).await;
    let basket = basket.unwrap().body;
    assert!(basket.contains("1 × Linen tea towel"), "{basket}");
    assert!(basket.contains("Logged in as ann"), "{basket}");
    cluster.stop().await;
}
