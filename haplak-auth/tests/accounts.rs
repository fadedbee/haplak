//! User ids, renaming, an admin's new password, and logging in with an email address, on a
//! three-node cluster.

mod common;

use common::*;
use haplak_auth::{AuthConfig, LoginWith, UserAction};
use haplak_db::Freshness;

fn creds(name: &'static str) -> [(&'static str, &'static str); 3] {
    [("username", name), ("password", "correct horse"), ("confirm", "correct horse")]
}

#[tokio::test(flavor = "multi_thread")]
async fn ids_are_numbered_and_never_reused() {
    let (dir, n, apps) = cluster_with("ids", AuthConfig { first_user: None, ..AuthConfig::default() }).await;
    // Two registrations at once, on different nodes: both get in, with different ids.
    let (ann, bob) = (creds("ann"), creds("bob"));
    let (a, b) = tokio::join!(post(n[0], "/register", &ann), post(n[1], "/register", &bob));
    assert_eq!((a.location(), b.location()), (Some("/"), Some("/")));
    let mut ids = [id_of(&apps[2], "ann"), id_of(&apps[2], "bob")];
    ids.sort();
    assert_eq!(ids, [1, 2]);
    // Forgetting the newest: the next user is 3, so nothing holding 2 names a stranger.
    let newest = ids[1];
    apps[0].auth.db.write(move |tx| haplak_auth::remove_user(tx, newest)).unwrap();
    post(n[2], "/register", &creds("cyd")).await;
    assert_eq!(id_of(&apps[0], "cyd"), 3);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn renaming_keeps_sessions_and_frees_the_old_name() {
    let (dir, n, apps) = cluster_with("rename", AuthConfig::default()).await;
    let ann = session_cookie(&post(n[0], "/register", &creds("ann")).await);
    let id = id_of(&apps[0], "ann");
    let r = post_with(n[1], &ann, "/account/username", &[("username", "Ann.Smith")]).await;
    assert_eq!(r.location(), Some("/account?done=username"));
    assert!(private_page_is(n[2], &ann, true).await, "still logged in");
    assert_eq!(id_of(&apps[2], "ann.smith"), id, "the same user");
    assert_eq!(post(n[2], "/login", &[("username", "ann.smith"), ("password", "correct horse")]).await.location(), Some("/"));
    // `ann` is free again; a taken name isn't.
    assert_eq!(post(n[0], "/register", &creds("ann")).await.location(), Some("/"));
    let r = post_with(n[1], &ann, "/account/username", &[("username", "ann")]).await;
    assert_eq!(r.location(), Some("/account?problem=taken"));

    // An admin gives Ann a new password, shown once: her sessions end, and it logs her in.
    let password = apps[0].auth.start().await.unwrap().expect("the first user");
    let admin = apps[0].auth.db.read(Freshness::Latest, |tx| tx.get_by(haplak_auth::core::models::UserIndex::username, "admin")).unwrap().unwrap();
    let _ = password;
    let given = apps[1].auth.update_user(&admin, id, UserAction::NewPassword, None).await.unwrap();
    let new = given.value.password.expect("a new password");
    assert!(private_page_is(n[0], &ann, false).await, "every session ended");
    assert_eq!(post(n[2], "/login", &[("username", "ann.smith"), ("password", &new)]).await.location(), Some("/"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_logs_in_by_email() {
    let memory = haplak_mail::Memory::default();
    let config = AuthConfig { login_with: LoginWith::Email, first_user: None, ..AuthConfig::default() };
    let (dir, n, apps, workers) = cluster_mail("email-mode", config, Some(memory.clone())).await;
    // Registering asks for an address (and a name), and logs in at once.
    let form = [("email", "Ann@Example.com"), ("display_name", "Ann"), ("password", "correct horse"), ("confirm", "correct horse")];
    let r = post(n[0], "/register", &form).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);
    assert!(http(n[0], "GET", "/register", None, &[]).await.unwrap().body.contains("name=\"email\""));
    assert_eq!(post(n[1], "/login", &[("username", "ann@example.com"), ("password", "correct horse")]).await.location(), Some("/"));
    // A wrong login names the address, not a username: live, and after a failed plain post.
    let mut c = haplak_view::testing::LiveClient::connect(n[2], "/login", None).await.unwrap();
    c.submit("login", &[("username", "ann"), ("password", "correct horse")]).await.unwrap();
    assert!(c.html().contains("Wrong email address or password."), "{}", c.html());
    assert_eq!(post(n[2], "/login", &[("username", "ann"), ("password", "correct horse")]).await.location(), Some("/login?problem=wrong"));
    assert!(http(n[2], "GET", "/login?problem=wrong", None, &[]).await.unwrap().body.contains("Wrong email address or password."));
    // A confirmation link was sent; unconfirmed, a reset still goes to the login address.
    for _ in 0..100 {
        if !memory.sent().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(memory.sent()[0].subject.contains("Confirm"), "{:?}", memory.sent());
    assert_eq!(post(n[2], "/forgot", &[("who", "ann@example.com")]).await.location(), Some("/forgot?done=sent"));
    let mut reset = None;
    for _ in 0..100 {
        reset = memory.sent().into_iter().find(|m| m.subject.contains("Reset"));
        if reset.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let reset = reset.expect("a reset email, though the address isn't confirmed");
    let link = reset.text.lines().find(|l| l.starts_with("http")).unwrap();
    let token = haplak_view::Params::from_urlencoded(link.split_once('?').unwrap().1).value("token").to_string();
    let r = post(n[1], "/reset", &[("token", &token), ("password", "second horse"), ("confirm", "second horse")]).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);
    // Following it proved the address: it's confirmed now.
    let user = apps[2].auth.db.read(Freshness::Latest, |tx| tx.get_by(haplak_auth::core::models::UserIndex::email, "ann@example.com")).unwrap().unwrap();
    assert!(user.email_confirmed && user.username.is_none());
    workers.into_iter().for_each(haplak_mail::Deliverer::stop);
    let _ = std::fs::remove_dir_all(dir);
}
