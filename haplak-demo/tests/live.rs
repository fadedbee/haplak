//! A page open on one node updates when something changes on another: the home page's count
//! of registered users, on a three-node cluster in one process, driven over haplak-view's live
//! protocol (as the browser's JavaScript client does).

use haplak::auth::AuthConfig;
use haplak::testing::LiveClient;
use std::net::SocketAddr;
use std::time::Duration;

/// The demo with no first user, so the tests start from no one registered.
fn app() -> haplak::App {
    haplak_demo::app().auth(AuthConfig { first_user: None, app_name: haplak_demo::NAME.into(), ..Default::default() })
}

async fn register(addr: SocketAddr, name: &str) {
    let r = haplak::testing::post(addr, "/register", &[("username", name), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_page_updates_when_someone_registers_on_another_node() {
    let cluster = haplak::testing::cluster("demo-live", 3, app, haplak_demo::router).await;
    let n: Vec<SocketAddr> = cluster.addrs();

    let mut on_n1 = LiveClient::connect(n[1], "/", None).await.unwrap();
    let mut on_n2 = LiveClient::connect(n[2], "/", None).await.unwrap();
    assert!(on_n1.html().contains("Nobody has registered yet."), "{}", on_n1.html());

    register(n[0], "ann").await;
    for page in [&mut on_n1, &mut on_n2] {
        page.wait_until(Duration::from_secs(10), |html| html.contains("One person has registered.")).await.unwrap();
    }
    register(n[2], "bob").await;
    on_n1.wait_until(Duration::from_secs(10), |html| html.contains("2 people have registered.")).await.unwrap();

    cluster.stop().await;
}
