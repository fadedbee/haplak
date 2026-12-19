//! Recovery addresses and admins' one-time links, on a three-node cluster, as a mail server
//! uses them: people log in with a mailbox's address, which they can't read until they have.

mod common;

use common::*;
use haplak_auth::core::models::UserIndex;
use haplak_auth::{AuthConfig, LoginWith, PasswordLink, Recovery, Refused, Registration, User, UserAction};
use haplak_db::{Error, Freshness, Tx};
use haplak_mail::Memory;
use std::time::{Duration, Instant};

/// The app's own domain can't be a recovery address's.
fn ours(_: &mut Tx<'_>, address: &str) -> Result<bool, Error> {
    Ok(address.ends_with("@example.com"))
}

/// The app takes addresses of its own domain only.
fn check_domain(_: &mut Tx<'_>, user: &User) -> Result<(), Error> {
    match &user.email {
        Some(a) if a.ends_with("@example.com") => Ok(()),
        _ => Err(haplak_db::refused("auth-email-invalid")),
    }
}

fn config() -> AuthConfig {
    AuthConfig {
        login_with: LoginWith::Email,
        first_user: Some("admin@example.com".into()),
        open_signup: false,
        recovery_addresses: true,
        refuses_recovery: Some(ours),
        password_links: true,
        on_new_user: Some(check_domain),
        base_url: Some("https://mail.example.com".into()),
        email_rates: vec![haplak_view::Rate::per_minute(60)],
        login_rates: vec![haplak_view::Rate::per_minute(600)],
        ..AuthConfig::default()
    }
}

fn find(app: &App, address: &str) -> User {
    let address = address.to_string();
    app.auth.db.read(Freshness::Latest, move |tx| tx.get_by(UserIndex::email, &address)).unwrap().expect("such a user")
}

/// The token in a link.
fn token_of(link: &str) -> String {
    haplak_view::Params::from_urlencoded(link.split_once('?').unwrap().1).value("token").to_string()
}

/// Waits for the `n`th email.
async fn mail(memory: &Memory, n: usize) -> haplak_mail::Outgoing {
    let until = Instant::now() + Duration::from_secs(10);
    while memory.sent().len() <= n {
        assert!(Instant::now() < until, "no email {n}: {:?}", memory.sent());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    memory.sent()[n].clone()
}

fn link_in(mail: &haplak_mail::Outgoing) -> String {
    mail.text.lines().find(|l| l.starts_with("https://mail.example.com/")).expect("a link").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mailbox_is_added_by_link_and_recovered_elsewhere() {
    let memory = Memory::default();
    let (dir, n, apps, workers) = cluster_mail("recovery", config(), Some(memory.clone())).await;
    let mut first = None;
    for a in &apps {
        first = first.or(a.auth.start().await.unwrap());
    }
    let first = first.expect("one node made the first user");
    let admin = find(&apps[1], "admin@example.com");

    // Added by name: no password, so nobody logs in until the link is used.
    let named = |email: &str| Registration { email: email.into(), display_name: "Dan".into(), ..Registration::default() };
    let wrong = apps[0].auth.add_user(&admin, &named("dan@example.net"), "https://mail.example.com").await;
    assert!(matches!(&wrong, Err(Refused::Invalid(m)) if m.key == "auth-email-invalid"), "the app refused it: {wrong:?}");
    let added = apps[0].auth.add_user(&admin, &named("Dan@example.com"), "https://mail.example.com").await.unwrap();
    let (dan, link) = added.value;
    assert_eq!(dan.email.as_deref(), Some("dan@example.com"));
    assert!(link.starts_with("https://mail.example.com/reset?token="), "{link}");
    let again = apps[1].auth.add_user(&admin, &named("dan@example.com"), "").await;
    assert!(matches!(again, Err(Refused::InUse)), "{again:?}");
    let none = [("username", "dan@example.com"), ("password", "")];
    assert_eq!(post(n[2], "/login", &none).await.location(), Some("/login?problem=wrong"));
    // No other way in, and no password for an admin to know.
    assert_eq!(apps[0].auth.update_user(&admin, dan.id, UserAction::NewPassword, None).await, Err(Refused::NotAllowed));
    assert_eq!(apps[0].auth.invite_link(&admin, ""), Err(Refused::NotAllowed));
    let typed = Registration { password: "long enough".into(), confirm: "long enough".into(), ..named("eve@example.com") };
    assert_eq!(apps[0].auth.register_by(&admin, &typed, None).await, Err(Refused::NotAllowed));

    // Used on another node: logged in; and once only.
    let token = token_of(&link);
    let page = http(n[2], "GET", &format!("/reset?token={}", haplak_view::encode(&token)), None, &[]).await.unwrap();
    assert!(page.body.contains("For dan@example.com."), "{}", page.body);
    let chosen = [("token", token.as_str()), ("password", "first horse"), ("confirm", "first horse")];
    let r = post(n[1], "/reset", &chosen).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);
    let cookie = session_cookie(&r);
    assert!(private_page_is(n[0], &cookie, true).await);
    assert!(post(n[0], "/reset", &chosen).await.location().is_some_and(|l| l.ends_with("problem=link")));
    assert!(!find(&apps[0], "dan@example.com").email_confirmed, "an admin's link confirms nothing");
    assert!(apps[1].auth.links_unseen(dan.id).await.unwrap().is_empty(), "his first link isn't news to him");

    // A reset goes nowhere without a confirmed recovery address, least of all to the mailbox.
    assert_eq!(post(n[0], "/forgot", &[("who", "dan@example.com")]).await.location(), Some("/forgot?done=sent"));
    // The login address isn't his to change.
    assert_eq!(post_with(n[0], &cookie, "/account/email", &[("email", "dan@example.org")]).await.location(), Some("/account?problem=forbidden"));
    // Not the mailbox itself, nor another here; and not without the password.
    for (address, password, problem) in [
        ("dan@example.com", "first horse", "elsewhere"),
        ("ann@example.com", "first horse", "elsewhere"),
        ("dan@example.org", "wrong horse", "wrong"),
        ("nonsense", "first horse", "email"),
    ] {
        let r = post_with(n[1], &cookie, "/account/recovery", &[("email", address), ("current", password)]).await;
        assert_eq!(r.location(), Some(format!("/account?problem={problem}").as_str()), "{address}");
    }
    let r = post_with(n[1], &cookie, "/account/recovery", &[("email", "Dan@example.org"), ("current", "first horse")]).await;
    assert_eq!(r.location(), Some("/account?done=email-sent"));
    let sent = mail(&memory, 0).await;
    assert_eq!((sent.to.as_str(), memory.sent().len()), ("dan@example.org", 1), "and nothing before it");
    // Unconfirmed, still nothing.
    post(n[2], "/forgot", &[("who", "dan@example.com")]).await;
    let confirm = token_of(&link_in(&sent));
    assert_eq!(post(n[2], "/confirm-email", &[("token", &confirm)]).await.location(), Some("/confirm-email?done=email-confirmed"));
    let page = http(n[2], "GET", "/account", Some(&cookie), &[]).await.unwrap();
    assert!(page.body.contains("Your recovery address is") && page.body.contains("It is confirmed"), "{}", page.body);

    // Now a reset goes there.
    assert_eq!(post(n[0], "/forgot", &[("who", "dan@example.com")]).await.location(), Some("/forgot?done=sent"));
    let sent = mail(&memory, 1).await;
    assert_eq!((sent.to.as_str(), sent.subject.contains("Reset")), ("dan@example.org", true));
    let reset = token_of(&link_in(&sent));
    let r = post(n[0], "/reset", &[("token", &reset), ("password", "second horse"), ("confirm", "second horse")]).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);
    let cookie = session_cookie(&r);

    // An admin's link for him: told at once, elsewhere; the password goes on until it's used.
    let lang = haplak_view::I18n::new(&[haplak_view::CATALOGUE, haplak_auth::CATALOGUE], "en-GB").unwrap().lang("en-GB", haplak_view::TimeZone::UTC);
    let old = apps[0].auth.password_link(&admin, dan.id, "https://mail.example.com", Some(&lang)).await.unwrap().value.1;
    let new = apps[0].auth.password_link(&admin, dan.id, "https://mail.example.com", Some(&lang)).await.unwrap().value.1;
    let told = mail(&memory, 2).await;
    assert_eq!(told.to, "dan@example.org");
    assert!(told.text.contains("has made a link") && !told.text.contains("token="), "{}", told.text);
    assert!(private_page_is(n[2], &cookie, true).await);
    assert!(matches!(apps[2].auth.password_link(&dan, admin.id, "", None).await, Err(Refused::NotAllowed)), "only admins");
    // Only the latest works, and he's told of both.
    let refused = apps[1].auth.reset_password(&token_of(&old), "third horse", "third horse").await;
    assert!(matches!(refused, Err(Refused::Link(_))), "{refused:?}");
    apps[1].auth.reset_password(&token_of(&new), "third horse", "third horse").await.unwrap();
    assert!(private_page_is(n[2], &cookie, false).await, "every session ended");
    let cookie = session_cookie(&post(n[0], "/login", &[("username", "dan@example.com"), ("password", "third horse")]).await);
    let unseen = apps[0].auth.links_unseen(dan.id).await.unwrap();
    assert_eq!(unseen.iter().map(|l| (l.by.as_deref(), l.used)).collect::<Vec<_>>(), [(Some("admin@example.com"), true), (Some("admin@example.com"), false)]);
    let page = http(n[0], "GET", "/account", Some(&cookie), &[]).await.unwrap();
    assert!(page.body.contains("and it has been used."), "{}", page.body);
    assert_eq!(post_with(n[0], &cookie, "/account/links-seen", &[]).await.location(), Some("/"));
    assert!(apps[0].auth.links_unseen(dan.id).await.unwrap().is_empty());

    // Any other change of password spends a link too.
    let spent = apps[0].auth.password_link(&admin, dan.id, "", None).await.unwrap().value.1;
    apps[0].auth.change_password(None, dan.id, "third horse", "fourth horse", "fourth horse").await.unwrap();
    assert!(matches!(apps[0].auth.reset_password(&token_of(&spent), "fifth horse", "fifth horse").await, Err(Refused::Link(_))));

    // The admin's page makes links, not passwords.
    let r = post(n[0], "/login", &[("username", "admin@example.com"), ("password", &first)]).await;
    let admin_cookie = session_cookie(&r);
    let page = http(n[0], "GET", "/users", Some(&admin_cookie), &[]).await.unwrap();
    assert!(page.body.contains("password-link") && !page.body.contains("phx-click=\"new-password\""), "{}", page.body);
    let page = http(n[0], "GET", "/invite", Some(&admin_cookie), &[]).await.unwrap();
    assert!(page.body.contains("Add someone") && !page.body.contains("name=\"password\"") && !page.body.contains("invitation link"), "{}", page.body);

    // Removed, with everything kept about him.
    let id = dan.id;
    apps[2].auth.db.write(move |tx| haplak_auth::remove_user(tx, id)).unwrap();
    let left = apps[0].auth.db.read(Freshness::Latest, |tx| Ok((tx.count::<Recovery>()?, tx.count::<PasswordLink>()?, tx.count::<User>()?))).unwrap();
    assert_eq!(left, (0, 0, 1));
    workers.into_iter().for_each(haplak_mail::Deliverer::stop);
    let _ = std::fs::remove_dir_all(dir);
}
