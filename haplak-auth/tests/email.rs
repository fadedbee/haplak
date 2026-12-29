//! Email addresses and password resets on a three-node cluster (phase 4): an address set on
//! one node, confirmed through the emailed link on another, unique across users, a reset
//! asked for by address and used once, and the address gone from every node when removed.

mod common;

use haplak_auth::{AuthConfig, LoginWith};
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
    let r = post_with(n[0], &ann, "/account/email", &[("email", "Ann@Example.com"), ("current", "first horse")]).await;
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
    assert_eq!(post_with(n[1], &bob, "/account/email", &[("email", "ann@example.COM"), ("current", "first horse")]).await.location(), Some("/account?problem=in-use"));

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
    assert_eq!(post_with(n[1], &ann, "/account/email/remove", &[("current", "second horse")]).await.location(), Some("/account?done=email-removed"));
    for a in &apps {
        let user = a.auth.db.read(haplak_db::Freshness::Latest, |tx| tx.get_by(haplak_auth::pure::models::UserIndex::username, "ann")).unwrap().unwrap();
        assert_eq!(user.email, None);
    }
    // Now bob may have it.
    assert_eq!(post_with(n[1], &bob, "/account/email", &[("email", "ann@example.com"), ("current", "first horse")]).await.location(), Some("/account?done=email-sent"));

    workers.into_iter().for_each(haplak_mail::Deliverer::stop);
    let _ = std::fs::remove_dir_all(dir);
}

/// As many emails, and tries, as a test needs.
fn unhurried() -> AuthConfig {
    let often = vec![haplak_view::Rate::per_minute(600)];
    AuthConfig { first_user: None, email_rates: often.clone(), login_rates: often.clone(), register_rates: often, ..AuthConfig::default() }
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_an_address_takes_the_password_and_tells_the_old_one() {
    let memory = Memory::default();
    let (dir, n, _apps, workers) = cluster_mail("email-change", AuthConfig { lockout_failures: 3, ..unhurried() }, Some(memory.clone())).await;
    let ann = session_cookie(&post(n[0], "/register", &[("username", "ann"), ("password", "first horse"), ("confirm", "first horse")]).await);
    let account = async |node: usize| http(n[node], "GET", "/account", Some(&ann), &[]).await.unwrap().body;
    let set = async |address: &str, password: &str| {
        let r = post_with(n[0], &ann, "/account/email", &[("email", address), ("current", password)]).await;
        r.location().unwrap().to_string()
    };
    // Each form asks for it.
    assert_eq!(account(0).await.matches("name=\"current\"").count(), 2, "the password's, and the address's");

    assert_eq!(set("one@example.com", "first horse").await, "/account?done=email-sent");
    let (_, confirm) = link_in_mail(&memory, 0).await;
    assert_eq!(account(0).await.matches("name=\"current\"").count(), 3, "and the one that removes it");
    // Replaced before it was confirmed: nobody is told.
    assert_eq!(set("two@example.com", "first horse").await, "/account?done=email-sent");
    let (mail, confirm_two) = link_in_mail(&memory, 1).await;
    assert_eq!(mail.to, "two@example.com");
    assert!(post(n[1], "/confirm-email", &[("token", &token_of(&confirm))]).await.location().unwrap().ends_with("problem=changed"));
    assert_eq!(post(n[1], "/confirm-email", &[("token", &token_of(&confirm_two))]).await.location(), Some("/confirm-email?done=email-confirmed"));

    // The wrong password changes nothing.
    assert_eq!(set("thief@example.net", "a guess").await, "/account?problem=wrong");
    let page = http(n[0], "GET", "/account?problem=wrong", Some(&ann), &[]).await.unwrap().body;
    assert!(page.contains("two@example.com") && page.contains("That is not your current password."), "{page}");
    // The right one does, and the address it was is told, with no link.
    assert_eq!(set("three@example.com", "first horse").await, "/account?done=email-sent");
    let told = async |after: usize| {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(m) = memory.sent().into_iter().skip(after).find(|m| m.subject.contains("has changed")) {
                return m;
            }
            assert!(Instant::now() < until, "{:?}", memory.sent());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let mail = told(2).await;
    assert_eq!(mail.to, "two@example.com");
    assert!(mail.text.contains("no longer the email address of your account") && !mail.text.contains("http"), "{}", mail.text);

    // Removing it is the same.
    let confirm = memory.sent().into_iter().find(|m| m.to == "three@example.com");
    let confirm = match confirm {
        Some(m) => m,
        None => link_in_mail(&memory, 3).await.0,
    };
    let link = confirm.text.lines().find(|l| l.starts_with("http")).unwrap();
    assert_eq!(post(n[1], "/confirm-email", &[("token", &token_of(link))]).await.location(), Some("/confirm-email?done=email-confirmed"));
    let remove = async |password: &str| post_with(n[0], &ann, "/account/email/remove", &[("current", password)]).await.location().unwrap().to_string();
    assert_eq!(remove("").await, "/account?problem=wrong");
    assert!(account(0).await.contains("three@example.com"));
    assert_eq!(remove("first horse").await, "/account?done=email-removed");
    assert_eq!(told(4).await.to, "three@example.com");

    // Wrong ones count as failed logins do.
    for _ in 0..2 {
        assert_eq!(set("thief@example.net", "a guess").await, "/account?problem=wrong");
    }
    assert_eq!(set("thief@example.net", "a guess").await, "/account?problem=locked");
    assert_eq!(set("four@example.com", "first horse").await, "/account?problem=locked");
    workers.into_iter().for_each(haplak_mail::Deliverer::stop);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_leads_only_to_the_site() {
    let memory = Memory::default();
    let config = AuthConfig { login_with: LoginWith::Either, invitations: true, ..unhurried() };
    let (dir, n, _apps, workers) = cluster_mail("email-host", config, Some(memory.clone())).await;
    let evil = "evil.example";
    let form = [("username", "ann"), ("email", "ann@example.com"), ("password", "first horse"), ("confirm", "first horse")];
    // She registers, but nothing is sent, as the link would lead to whatever the request said.
    assert_eq!(post_as_host(n[0], evil, None, "/register", &form).await, "/");
    let ann = session_cookie(&post(n[0], "/login", &[("username", "ann"), ("password", "first horse")]).await);
    // Whether or not there is such a user, the answer is the same.
    for who in ["ann@example.com", "nobody@example.com"] {
        assert_eq!(post_as_host(n[0], evil, None, "/forgot", &[("who", who)]).await, "/forgot?problem=no-links");
    }
    let page = http(n[0], "GET", "/forgot?problem=no-links", None, &[]).await.unwrap().body;
    assert!(page.contains("been told the site"), "{page}");
    let address = [("email", "new@example.com"), ("current", "first horse")];
    assert_eq!(post_as_host(n[0], evil, Some(&ann), "/account/email", &address).await, "/account?problem=no-links");
    let page = as_host(n[0], evil, "GET", Some(&ann), "/invite?make=1", "").await;
    assert!(page.contains("been told the site") && !page.contains("token="), "{page}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(memory.sent().is_empty(), "{:?}", memory.sent());

    // Someone at the machine itself needs no setting.
    let port = n[0].port();
    assert_eq!(post_as_host(n[0], &format!("localhost:{port}"), Some(&ann), "/account/email", &address).await, "/account?done=email-sent");
    let (mail, _) = link_in_mail(&memory, 0).await;
    assert!(mail.text.contains(&format!("http://localhost:{port}/confirm-email?token=")), "{}", mail.text);
    workers.into_iter().for_each(haplak_mail::Deliverer::stop);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_configured_address_is_what_links_name() {
    let memory = Memory::default();
    let config = AuthConfig { login_with: LoginWith::Email, base_url: Some("https://shop.example/".into()), ..unhurried() };
    let (dir, n, _apps, workers) = cluster_mail("email-base", config, Some(memory.clone())).await;
    let form = [("email", "ann@example.com"), ("password", "first horse"), ("confirm", "first horse")];
    assert_eq!(post_as_host(n[0], "evil.example", None, "/register", &form).await, "/");
    assert_eq!(post_as_host(n[0], "evil.example", None, "/forgot", &[("who", "ann@example.com")]).await, "/forgot?done=sent");
    link_in_mail(&memory, 1).await;
    for mail in memory.sent() {
        assert!(mail.text.contains("https://shop.example/") && !mail.text.contains("evil"), "{}", mail.text);
    }
    workers.into_iter().for_each(haplak_mail::Deliverer::stop);
    let _ = std::fs::remove_dir_all(dir);
}
