//! Languages: choosing French, pages and haplak-auth's pages in it, prices
//! as French readers write them, read back from French forms, and the
//! confirmation email in the language the customer shopped in; and
//! American English, which says "cart" and borrows the rest from British.

mod common;

use haplak::testing::{LiveClient, Outcome, http};
use std::time::Duration;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// Chooses French, as the layout's form does; the session it makes.
async fn french(
    addr: std::net::SocketAddr,
    cookie: Option<&str>,
) -> String {
    let chosen =
        common::post(addr, "/language", cookie, &[("locale", "fr")]).await;
    common::cookie(&chosen)
}

// ANCHOR: choose
#[tokio::test(flavor = "multi_thread")]
async fn choosing_french_turns_the_shop_and_its_users_pages_french() {
    let cluster =
        haplak::testing::cluster("ch17-fr", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let fr = french(addr, None).await;
    let get = |path: &'static str| {
        let fr = fr.clone();
        async move {
            http(addr, "GET", path, Some(&fr), &[]).await.unwrap().body
        }
    };

    let home = get("/").await;
    assert!(home.contains("Bienvenue chez Kettle &amp; Crumb"), "{home}");
    assert!(home.contains("lang=\"fr\""));
    assert!(!home.contains("value=\"ar\""), "only the shop's languages");
    let teapot = get("/products/brown-betty-4").await;
    assert!(teapot.contains("24,00"), "{teapot}"); // a French price
    assert!(teapot.contains("6 en stock"), "{teapot}");
    let login = get("/login").await;
    // haplak-auth's page, in French too.
    assert!(login.contains("Nom d’utilisateur"), "{login}");
    cluster.stop().await;
}
// ANCHOR_END: choose

// ANCHOR: american
#[tokio::test(flavor = "multi_thread")]
async fn an_american_gets_a_cart_and_the_rest_in_british_english() {
    let cluster =
        haplak::testing::cluster("ch17-us", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let chosen =
        common::post(addr, "/language", None, &[("locale", "en-US")]).await;
    let us = common::cookie(&chosen);
    let get = |path: &'static str| {
        let us = us.clone();
        async move {
            http(addr, "GET", path, Some(&us), &[]).await.unwrap().body
        }
    };

    let teapot = get("/products/brown-betty-4").await;
    assert!(teapot.contains("lang=\"en-US\""));
    assert!(teapot.contains("Add one to the cart"), "{teapot}");
    assert!(teapot.contains("£24.00"), "{teapot}"); // still pounds
    assert!(get("/basket").await.contains("Your cart is empty."));
    // Borrowed from British English: the shop's and haplak-auth's.
    assert!(teapot.contains("About us"), "{teapot}");
    assert!(get("/login").await.contains("Username"));
    cluster.stop().await;
}
// ANCHOR_END: american

#[tokio::test(flavor = "multi_thread")]
async fn a_french_admin_types_a_french_price() {
    let cluster =
        haplak::testing::cluster("ch17-price", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let staff = common::admin(&cluster, 0, "staff").await;
    let staff = french(addr, Some(&staff)).await;
    let cosy = [
        ("code", "teapot-cosy"),
        ("name", "Couvre-théière"),
        ("price", "12,50"),
        ("stock", "8"),
        ("description", "Garde le thé chaud."),
    ];
    let new = "/admin/products/new";
    let mut form =
        LiveClient::connect(addr, new, Some(&staff)).await.unwrap();
    let saved = form.submit("save", &cosy).await.unwrap();
    let cosy = "/products/teapot-cosy";
    assert_eq!(saved, Outcome::Redirected(cosy.into()));
    let page = http(addr, "GET", cosy, None, &[]).await;
    assert!(page.unwrap().body.contains("£12.50"));
    cluster.stop().await;
}

// ANCHOR: mail
#[tokio::test(flavor = "multi_thread")]
async fn the_confirmation_is_in_the_language_the_customer_shopped_in() {
    let cluster =
        haplak::testing::cluster("ch17-mail", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let ann = common::customer(&cluster, 0, "ann").await;
    let ann = french(addr, Some(&ann)).await;
    let code = [("code", "linen-tea-towel")];
    let ann = common::cookie(
        &common::post(addr, "/basket/add", Some(&ann), &code).await,
    );
    let checkout = [
        ("email", "ann@example.com"),
        ("card", "4242 4242 4242 4242"),
        ("expiry", "12/40"),
        ("name", "Anne Exemple"),
        ("street", "1 rue de la Théière"),
        ("town", "Paris"),
        ("postcode", "75001"),
    ];
    common::check_out(addr, &ann, &checkout).await.unwrap();
    let mut sent = Vec::new();
    for _ in 0..100 {
        sent = cluster.mail.sent();
        if !sent.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(sent[0].subject, "Votre commande chez Kettle & Crumb");
    assert!(sent[0].text.contains("Bonjour ann"), "{}", sent[0].text);
    cluster.stop().await;
}
// ANCHOR_END: mail
