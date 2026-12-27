//! Two-factor login for the shop's admins: an admin can't use the admin
//! pages until they log in with a code from an authenticator app, and once
//! they've set it up, logging in asks for one.

mod common;

use haplak::auth::core::totp;
use haplak::auth::{User, UserIndex};
use haplak::testing::http;

fn app() -> haplak::App {
    shop::app().expect("the shop's models")
}

const PASSWORD: &str = "correct horse battery";

/// The code an authenticator app shows for the next 30 seconds: the
/// current one was spent setting it up.
fn next_code(secret: &str) -> String {
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let step = totp::step(now.unwrap().as_secs()) + 1;
    totp::code(&totp::from_base32(secret).unwrap(), step)
}

// ANCHOR: admins
#[tokio::test(flavor = "multi_thread")]
async fn admins_log_in_with_a_code() {
    let cluster =
        haplak::testing::cluster("ch22-codes", 3, app, shop::router).await;
    let addr = cluster.addr(0);
    let carol = common::customer(&cluster, 0, "carol").await;
    let db = &cluster.nodes[0].context.db;
    db.write(|tx| {
        let found = tx.get_by(UserIndex::username, "carol")?;
        let mut carol: User = found.unwrap();
        carol.admin = true; // as another admin would, on the users page
        tx.update(carol)
    })
    .unwrap();

    let stock = http(addr, "GET", "/admin/stock", Some(&carol), &[]);
    let stock = stock.await.unwrap();
    assert_eq!(stock.location(), Some("/account/2fa")); // <1>
    let secret = common::enrol(addr, &carol, PASSWORD).await; // <2>
    let stock = http(addr, "GET", "/admin/stock", Some(&carol), &[]);
    assert_eq!(stock.await.unwrap().status, 200);

    // Logging in again, on another node: the password, then a code.
    let n1 = cluster.addr(1);
    let fields = [("username", "carol"), ("password", PASSWORD)];
    let login = common::post(n1, "/login", None, &fields).await;
    assert_eq!(login.location(), Some("/login/code")); // <3>
    let waiting = common::cookie(&login);
    let code = next_code(&secret);
    let fields = [("code", code.as_str())];
    let done = common::post(n1, "/login/code", Some(&waiting), &fields);
    let done = done.await;
    assert_eq!(done.location(), Some("/"));
    let carol = common::cookie(&done);
    let n2 = cluster.addr(2);
    let stock = http(n2, "GET", "/admin/stock", Some(&carol), &[]);
    assert_eq!(stock.await.unwrap().status, 200);
    cluster.stop().await;
}
// ANCHOR_END: admins
