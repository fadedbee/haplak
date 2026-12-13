//! Pictures: uploaded on one node, held by a quorum, served by any node
//! with the headers that let browsers keep it; a file that isn't a picture
//! refused; and a picture kept when its product's details change.

mod common;

use haplak::testing::{LiveClient, TestFile, http};

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

/// The start of a PNG file, as far as the shop looks.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR a teapot";

const PAGE: &str = "/admin/products/brown-betty-4/picture";

// ANCHOR: upload
#[tokio::test(flavor = "multi_thread")]
async fn a_picture_uploaded_on_one_node_is_served_by_another() {
    let cluster =
        haplak::testing::cluster("ch12-picture", 3, app, shop::router)
            .await;
    let staff = common::admin(&cluster, 0, "staff").await;
    let page = LiveClient::connect(cluster.addr(0), PAGE, Some(&staff));
    let mut page = page.await.unwrap();

    let file = TestFile {
        name: "teapot.png",
        media_type: "image/png",
        content: PNG,
    };
    page.upload("check", "picture", &[file])
        .await
        .unwrap()
        .unwrap();
    page.submit("save", &[]).await.unwrap();
    assert!(
        page.html().contains("The picture is saved"),
        "{}",
        page.html()
    );

    // Node 2's product page names the picture, and node 2 serves it (once
    // node 2 has applied the save: a page reads its own node's copy).
    let n2 = &cluster.nodes[2].context.db;
    n2.catch_up(haplak::db::Freshness::Latest).unwrap();
    let product =
        http(cluster.addr(2), "GET", "/products/brown-betty-4", None, &[]);
    let product = product.await.unwrap().body;
    let src = product
        .split("<img src=\"/pictures/")
        .nth(1)
        .expect(&product);
    let src = format!("/pictures/{}", src.split('"').next().unwrap());
    let served =
        http(cluster.addr(2), "GET", &src, None, &[]).await.unwrap();
    assert_eq!(served.status, 200);
    assert_eq!(served.header("content-type"), Some("image/png"));
    let cache = served.header("cache-control").unwrap();
    assert!(cache.contains("immutable"), "{cache}");
    assert!(served.body.contains("a teapot"));
    cluster.stop().await;
}
// ANCHOR_END: upload

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_isnt_a_picture_is_refused() {
    let cluster =
        haplak::testing::cluster("ch12-refused", 1, app, shop::router)
            .await;
    let staff = common::admin(&cluster, 0, "staff").await;
    let page = LiveClient::connect(cluster.addr(0), PAGE, Some(&staff));
    let mut page = page.await.unwrap();
    let text = b"<svg onload=alert(1)>";
    let file = TestFile {
        name: "sneaky.png",
        media_type: "image/png",
        content: text,
    };
    page.upload("check", "picture", &[file])
        .await
        .unwrap()
        .unwrap();
    page.submit("save", &[]).await.unwrap();
    assert!(page.html().contains("isn&#39;t a PNG"), "{}", page.html());
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_a_product_keeps_its_picture() {
    let cluster =
        haplak::testing::cluster("ch12-keep", 1, app, shop::router).await;
    let addr = cluster.addr(0);
    let staff = common::admin(&cluster, 0, "staff").await;
    let page = LiveClient::connect(addr, PAGE, Some(&staff));
    let mut page = page.await.unwrap();
    let file = TestFile {
        name: "teapot.png",
        media_type: "image/png",
        content: PNG,
    };
    page.upload("check", "picture", &[file])
        .await
        .unwrap()
        .unwrap();
    page.submit("save", &[]).await.unwrap();

    let changed = [
        ("code", "brown-betty-4"),
        ("name", "Brown Betty teapot, four cups"),
        ("price", "25.00"),
        ("stock", "6"),
        ("description", "Now a pound dearer."),
    ];
    let edit = "/admin/products/brown-betty-4/edit";
    let mut form = LiveClient::connect(addr, edit, Some(&staff)).await;
    form.as_mut()
        .unwrap()
        .submit("save", &changed)
        .await
        .unwrap();
    let product =
        http(addr, "GET", "/products/brown-betty-4", None, &[]).await;
    let product = product.unwrap().body;
    assert!(
        product.contains("£25.00") && product.contains("/pictures/"),
        "{product}"
    );
    cluster.stop().await;
}
