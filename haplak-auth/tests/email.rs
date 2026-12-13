//! Email addresses and password resets on a three-node cluster (phase 4): an address set on
//! one node, confirmed through the emailed link on another, unique across users, a reset
//! asked for by address and used once, and the address gone from every node when removed.

mod common;

use haplak_auth::AuthConfig;
use haplak_mail::Memory;
use common::*;
use std::time::{Duration, Instant};

/// Waits up to ten seconds for the `n`th email, and returns the link in it, as a path.
async fn link_in_mail(memory: &Memory, n: usize) -> (haplak_mail::Outgoing, String) {
    let until = Instant::now() + Duration::from_secs(10);
    while memory.sent().len() <= n {
        assert!(Instant::now() < until, "no email {n}: {:?}", memory.sent());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mail = memory.sent()[n].clone();
    let link = mail.text.lines().find(|l| l.starts_with("http")).expect("a link").to_string();
    let path = link.split_once("://").unwrap().1;
    let path = path[path.find('/').unwrap()..].to_string();
    (mail, path)
}

/// The token in a link's path.
fn token_of(path: &str) -> String {
    haplak_view::Params::from_urlencoded(path.split_once('?').unwrap().1).value("token").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_is_confirmed_and_a_reset_works_once() {
    let memory = Memory::default();
    let (dir, n, apps, workers) = cluster_mail("email", AuthConfig::default(), Some(memory.clone())).await;
    let r = post(n[0], "/register", &[("username", "ann"), ("password", "first horse"), ("confirm", "first horse")]).await;
    let ann = session_cookie(&r);
    assert!(http(n[0], "GET", "/login", None, &[]).await.unwrap().body.contains("Forgot your password?"));

    // Set on n0: a confirmation goes to it, in the page's language.
    let r = post_with(n[0], &ann, "/account/email", &[("email", "not an address")]).await;
    assert_eq!(r.location(), Some("/account?problem=email"));
    let r = post_with(n[0], &ann, "/account/email", &[("email", "Ann@Example.com")]).await;
    assert_eq!(r.location(), Some("/account?done=email-sent"), "{}", r.body);
    let (mail, confirm) = link_in_mail(&memory, 0).await;
    assert_eq!((mail.to.as_str(), mail.subject.as_str()), ("ann@example.com", "Confirm your email address for Haplak"), "in lower case");
    assert!(mail.text.starts_with("Hello ann,"), "{}", mail.text);
    assert!(confirm.starts_with("/confirm-email?token="), "{confirm}");
    let page = http(n[1], "GET", "/account", Some(&ann), &[]).await.unwrap();
    assert!(page.body.contains("ann@example.com") && page.body.contains("not confirmed yet"), "{}", page.body);

    // Unconfirmed, it gets no reset.
    let r = post(n[2], "/forgot", &[("who", "ann")]).await;
    assert_eq!(r.location(), Some("/forgot?done=sent"));
    // Confirmed on n2, with the button the link's page shows.
    let page = http(n[2], "GET", &confirm, None, &[]).await.unwrap();
    assert!(page.body.contains("Confirm it"), "{}", page.body);
    let r = post(n[2], "/confirm-email", &[("token", &token_of(&confirm))]).await;
    assert_eq!(r.location(), Some("/confirm-email?done=email-confirmed"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(memory.sent().len(), 1, "no reset went to the unconfirmed address");

    // The address is unique, whatever its case.
    let r = post(n[1], "/register", &[("username", "bob"), ("password", "first horse"), ("confirm", "first horse")]).await;
    let bob = session_cookie(&r);
    assert_eq!(post_with(n[1], &bob, "/account/email", &[("email", "ann@example.COM")]).await.location(), Some("/account?problem=in-use"));

    // A reset, asked for by address on n1; nobody's gets none, and the page says the same.
    assert_eq!(post(n[1], "/forgot", &[("who", "nobody")]).await.location(), Some("/forgot?done=sent"));
    assert_eq!(post(n[1], "/forgot", &[("who", "ANN@example.com")]).await.location(), Some("/forgot?done=sent"));
    let (mail, reset) = link_in_mail(&memory, 1).await;
    assert_eq!(mail.subject, "Reset your password for Haplak");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(memory.sent().len(), 2, "nobody's request sent nothing");

    // Used on n0: logged in with the new password, every other session ended.
    assert!(http(n[0], "GET", &reset, None, &[]).await.unwrap().body.contains("Save the new password"));
    let token = token_of(&reset);
    let r = post(n[0], "/reset", &[("token", &token), ("password", "second horse"), ("confirm", "second horse")]).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);
    assert!(private_page_is(n[2], &session_cookie(&r), true).await);
    assert!(private_page_is(n[1], &ann, false).await, "the old session has ended");
    // Once only.
    let r = post(n[2], "/reset", &[("token", &token), ("password", "third horse"), ("confirm", "third horse")]).await;
    assert!(r.location().is_some_and(|l| l.ends_with("&problem=link")), "{:?}", r.location());
    assert!(http(n[1], "GET", &reset, None, &[]).await.unwrap().body.contains("This link is not valid"));
    assert_eq!(post(n[2], "/login", &[("username", "ann"), ("password", "second horse")]).await.location(), Some("/"));

    // Removed: the address is gone from every node.
    let ann = session_cookie(&post(n[1], "/login", &[("username", "ann"), ("password", "second horse")]).await);
    assert_eq!(post_with(n[1], &ann, "/account/email/remove", &[]).await.location(), Some("/account?done=email-removed"));
    for a in &apps {
        let user = a.auth.db.read(haplak_db::Freshness::Latest, |tx| tx.get_by(haplak_auth::core::models::UserIndex::username, "ann")).unwrap().unwrap();
        assert_eq!(user.email, None);
    }
    // Now bob may have it.
    assert_eq!(post_with(n[1], &bob, "/account/email", &[("email", "ann@example.com")]).await.location(), Some("/account?done=email-sent"));

    workers.into_iter().for_each(haplak_mail::Deliverer::stop);
    let _ = std::fs::remove_dir_all(dir);
}
