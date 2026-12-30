//! Every page, as each kind of visitor gets it: anyone, a customer, and
//! an admin. A new page goes in the table, and its rules are checked.

mod common;

use haplak::testing::http;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// What a visitor gets: the page, sent to log in, or refused.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Gets {
    Page,
    LogIn,
    Refused,
}
use Gets::*;

// ANCHOR: table
/// Every page, and what anyone, a customer and an admin get.
const PAGES: &[(&str, Gets, Gets, Gets)] = &[
    ("/", Page, Page, Page),
    ("/about", Page, Page, Page),
    ("/products", Page, Page, Page),
    ("/products/1", Page, Page, Page),
    ("/search?q=tea", Page, Page, Page),
    ("/basket", Page, Page, Page),
    ("/login", Page, Page, Page),
    ("/api/products", Page, Page, Page),
    ("/sitemap.xml", Page, Page, Page),
    ("/feed.xml", Page, Page, Page),
    ("/account", LogIn, Page, Page),
    ("/orders", LogIn, Page, Page),
    ("/checkout", LogIn, Page, Page),
    ("/account/forget", LogIn, Page, Page),
    ("/admin/stock", LogIn, Refused, Page),
    ("/admin/orders", LogIn, Refused, Page),
    ("/admin/status", LogIn, Refused, Page),
    ("/admin/data", LogIn, Refused, Page),
    ("/admin/data/Order", LogIn, Refused, Page),
    ("/admin/products/new", LogIn, Refused, Page),
    ("/admin/products/1/edit", LogIn, Refused, Page),
    ("/admin/products/1/picture", LogIn, Refused, Page),
    ("/admin/export", LogIn, Refused, Page),
];
// ANCHOR_END: table

#[tokio::test(flavor = "multi_thread")]
async fn every_page_answers_each_visitor_as_it_should() {
    let cluster =
        haplak::testing::cluster("ch22-pages", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let ann = common::customer(&cluster, 0, "ann").await;
    let staff = common::admin(&cluster, 0, "staff").await;
    let gets = |reply: &haplak::testing::HttpReply| match (
        reply.status,
        reply.location(),
    ) {
        (200, _) => Page,
        (303, Some("/login")) => LogIn,
        (403, _) => Refused,
        (status, to) => panic!("{status} {to:?}"),
    };
    let mut wrong = Vec::new();
    for &(path, anyone, customer, admin) in PAGES {
        for (who, cookie, want) in [
            ("anyone", None, anyone),
            ("a customer", Some(&ann), customer),
            ("an admin", Some(&staff), admin),
        ] {
            let reply =
                http(addr, "GET", path, cookie.map(String::as_str), &[])
                    .await
                    .unwrap();
            if gets(&reply) != want {
                wrong.push(format!(
                    "{path} for {who}: {:?}, not {want:?}",
                    gets(&reply)
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    cluster.stop().await;
}
