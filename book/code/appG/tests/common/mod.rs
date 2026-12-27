//! What the tests share: posting forms and checking out as a browser
//! would, and admins.
#![allow(dead_code)]

use haplak::auth::{User, UserIndex};
use haplak::testing::{Cluster, HttpReply, LiveClient, Outcome, http};
use std::net::SocketAddr;

/// A token against forgery, from any page: tokens aren't tied to one.
pub async fn token(addr: SocketAddr, cookie: Option<&str>) -> String {
    let html = http(addr, "GET", "/", cookie, &[]).await.unwrap().body;
    let after =
        html.split("name=\"csrf-token\" content=\"").nth(1).unwrap();
    after.split('"').next().unwrap().to_string()
}

/// Posts a form, with a fresh token, as a browser would.
pub async fn post(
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
pub fn cookie(reply: &HttpReply) -> String {
    format!("session={}", reply.cookie("session").unwrap())
}

/// Registers `name` on node `node`, and returns their session.
pub async fn customer(
    cluster: &Cluster,
    node: usize,
    name: &str,
) -> String {
    let password = "correct horse battery";
    let fields = [
        ("username", name),
        ("password", password),
        ("confirm", password),
    ];
    let registered =
        post(cluster.addr(node), "/register", None, &fields).await;
    cookie(&registered)
}

/// Registers `name` on node `node` and makes them an admin (as another
/// admin would, on the users page), with a code from an authenticator app
/// (as the shop requires of admins), and returns their session.
pub async fn admin(cluster: &Cluster, node: usize, name: &str) -> String {
    let session = customer(cluster, node, name).await;
    let name = name.to_string();
    cluster.nodes[node]
        .context
        .db
        .write(move |tx| {
            let found = tx.get_by(UserIndex::username, name.as_str())?;
            let mut user: User = found.unwrap();
            user.admin = true;
            tx.update(user)
        })
        .unwrap();
    enrol(cluster.addr(node), &session, "correct horse battery").await;
    session
}

/// Sets up two-factor login for the session's user, on the account page,
/// as they would with an authenticator app; the secret.
pub async fn enrol(
    addr: SocketAddr,
    session: &str,
    password: &str,
) -> String {
    let path = haplak::auth::paths::two_factor();
    let page = LiveClient::connect(addr, &path, Some(session)).await;
    let mut page = page.unwrap();
    page.submit("begin", &[("password", password)])
        .await
        .unwrap();
    let html = page.html();
    let start = html.find("id=\"secret\">").expect("the secret") + 12;
    let secret = html[start..].split('<').next().unwrap().to_string();
    let code = haplak::auth::testing::current_code(&secret).unwrap();
    page.submit("confirm", &[("code", code.as_str())])
        .await
        .unwrap();
    assert!(
        page.html().contains("Your recovery codes"),
        "{}",
        page.html()
    );
    secret
}

/// Checks out on the checkout page, as a browser would: its form filled in
/// with `fields` and sent. The order's page it went to, or, if it stayed,
/// the page as it then showed.
pub async fn check_out(
    addr: SocketAddr,
    cookie: &str,
    fields: &[(&str, &str)],
) -> Result<String, String> {
    let page = LiveClient::connect(addr, "/checkout", Some(cookie)).await;
    let mut page = page.unwrap();
    match page.submit("place", fields).await.unwrap() {
        Outcome::Navigated(to) | Outcome::Redirected(to) => Ok(to),
        _ => Err(page.html()),
    }
}
