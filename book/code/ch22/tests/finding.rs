//! Finding things: the catalogue a page at a time, with every product on
//! exactly one page even where prices are equal; and searching by words,
//! with the index following every change to a product.

mod common;

use haplak::testing::{LiveClient, http};
use shop::models::Product;
use std::net::SocketAddr;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// The product names a catalogue page lists, and the address of the next
/// page, if it links to one.
async fn page(
    addr: SocketAddr,
    path: &str,
) -> (Vec<String>, Option<String>) {
    let html = http(addr, "GET", path, None, &[]).await.unwrap().body;
    let list = html.split("class=\"products\">").nth(1).unwrap();
    let list = list.split("</ul>").next().unwrap();
    let names = list
        .split("data-phx-link-state=\"push\">")
        .skip(1)
        .filter_map(|s| s.split('<').next())
        .filter(|name| !name.trim().is_empty())
        .map(|name| name.trim().replace("&amp;", "&"))
        .collect();
    let next = html.split("href=\"/products?shown=").nth(1).map(|rest| {
        let shown = rest.split('"').next().unwrap();
        format!("/products?shown={shown}")
    });
    (names, next)
}

// ANCHOR: pages
#[tokio::test(flavor = "multi_thread")]
async fn every_product_is_on_exactly_one_page() {
    let cluster =
        haplak::testing::cluster("ch11-pages", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    // Three more at £19.50, the glass teapot's price: four products at
    // one price, across a page's end.
    cluster.nodes[0]
        .context
        .db
        .write(|tx| {
            for (code, name) in
                [("cup-a", "Cup A"), ("cup-b", "Cup B"), ("cup-c", "Cup C")]
            {
                let description = String::new();
                let (code, name) = (code.to_string(), name.to_string());
                let cup = Product {
                    code,
                    name,
                    price_pence: 1950,
                    stock: 1,
                    description,
                    picture: None,
                    added_ms: 0,
                    discontinued: false,
                };
                tx.insert(cup)?;
            }
            Ok(())
        })
        .unwrap();

    // The first page, and a link to see more.
    let (first, more) = page(addr, "/products").await;
    assert_eq!(first.len(), 4, "{first:?}");
    assert_eq!(more.as_deref(), Some("/products?shown=8"));

    // Asking for more than there are shows them all, each once, in order.
    let (seen, more) = page(addr, "/products?shown=12").await;
    assert_eq!(more, None);
    let mut sorted = seen.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(seen.len(), 11, "{seen:?}");
    assert_eq!(sorted.len(), 11, "each once: {seen:?}");
    assert_eq!(seen[0], "Linen tea towel");
    assert_eq!(seen[10], "Cast-iron kettle");
    cluster.stop().await;
}
// ANCHOR_END: pages

// ANCHOR: search
#[tokio::test(flavor = "multi_thread")]
async fn search_finds_words_and_follows_changes() {
    let cluster =
        haplak::testing::cluster("ch11-search", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let found = |path: &'static str| async move {
        http(addr, "GET", path, None, &[]).await.unwrap().body
    };

    let tea = found("/search?q=tea").await;
    assert!(tea.contains("4 products match"), "{tea}"); // teapots, towel
    let brown = found("/search?q=brown+tea").await;
    assert!(brown.contains("2 products match"), "{brown}");
    assert!(
        found("/search?q=towel")
            .await
            .contains("One product matches")
    );

    // An admin renames the towel: the index follows, in the same
    // transaction.
    let staff = common::admin(&cluster, 0, "staff").await;
    let renamed = [
        ("code", "linen-tea-towel"),
        ("name", "Linen cloth"),
        ("price", "9.00"),
        ("stock", "20"),
        ("description", "For drying cups."),
    ];
    let edit = "/admin/products/linen-tea-towel/edit";
    let mut form = LiveClient::connect(addr, edit, Some(&staff)).await;
    form.as_mut()
        .unwrap()
        .submit("save", &renamed)
        .await
        .unwrap();
    assert!(found("/search?q=towel").await.contains("Nothing we sell"));
    assert!(
        found("/search?q=cloth")
            .await
            .contains("One product matches")
    );
    cluster.stop().await;
}
// ANCHOR_END: search
