//! Two-factor login (the `totp` feature), on a three-node cluster: enrolling, logging in
//! with a code, a code refused when replayed on another node, wrong codes locking the code
//! step on every node, recovery codes, the admin requirement, an admin removing it, and a
//! password reset leaving it on.
#![cfg(feature = "totp")]

mod common;

use common::*;
use haplak_auth::pure::totp;
use haplak_auth::{AuthConfig, UserAction};
use haplak_db::Freshness;

fn now_step() -> u64 {
    totp::step(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs())
}

/// Logs in with a password on `addr`: the cookie of the login waiting for a code.
async fn password(addr: std::net::SocketAddr, name: &str, pw: &str) -> String {
    let r = post(addr, "/login", &[("username", name), ("password", pw)]).await;
    assert_eq!(r.location(), Some("/login/code"), "{}", r.body);
    session_cookie(&r)
}

/// Sends a code for the login waiting in `cookie`: where it went, and the new cookie, if any.
async fn code(addr: std::net::SocketAddr, cookie: &str, code: &str) -> (Option<String>, Option<String>) {
    let r = post_with(addr, cookie, "/login/code", &[("code", code)]).await;
    (r.location().map(str::to_string), r.cookie("session").map(|c| format!("session={c}")))
}

fn user(app: &App, name: &str) -> haplak_auth::User {
    let id = id_of(app, name);
    app.auth.db.read(Freshness::Latest, move |tx| tx.get::<haplak_auth::User, _>(&id)).unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn codes_log_in_once_on_any_node() {
    let (dir, n, apps) = cluster_with("2fa", AuthConfig { first_user: None, ..AuthConfig::default() }).await;
    post(n[0], "/register", &[("username", "bob"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    let bob = user(&apps[0], "bob");

    // Enrolling: the password, then the first code, then ten recovery codes, shown once.
    assert!(apps[0].auth.begin_two_factor(None, &bob, "wrong horse").await.is_err());
    let secret = apps[0].auth.begin_two_factor(None, &bob, "correct horse").await.unwrap();
    let uri = apps[0].auth.two_factor_uri(&bob, &secret);
    assert!(uri.starts_with("otpauth://totp/Haplak:bob?secret="), "{uri}");
    let svg = haplak_auth::two_factor::qr_svg(&uri);
    assert!(svg.starts_with("<svg") && !svg.contains("style"), "inline, without styles the CSP would block");
    let s = now_step();
    let recovery = apps[1].auth.confirm_two_factor(&bob, &totp::code(&secret, s), None).await.unwrap();
    assert_eq!(recovery.len(), 10);

    // The password alone is a login waiting for a code, not a login.
    let waiting = password(n[1], "bob", "correct horse").await;
    assert!(private_page_is(n[1], &waiting, false).await);
    // The code that confirmed it was spent: replayed, refused.
    assert_eq!(code(n[1], &waiting, &totp::code(&secret, s)).await.0.as_deref(), Some("/login/code?problem=wrong"));
    // The next step's code logs in.
    let (to, cookie) = code(n[1], &waiting, &totp::code(&secret, s + 1)).await;
    assert_eq!(to.as_deref(), Some("/"));
    assert!(private_page_is(n[0], &cookie.unwrap(), true).await);
    // That code, replayed on another node within its 30 seconds: refused there too.
    let waiting = password(n[2], "bob", "correct horse").await;
    assert_eq!(code(n[2], &waiting, &totp::code(&secret, s + 1)).await.0.as_deref(), Some("/login/code?problem=wrong"));

    // A recovery code logs in once.
    let (to, _) = code(n[2], &waiting, &recovery[0]).await;
    assert_eq!(to.as_deref(), Some("/"));
    let waiting = password(n[0], "bob", "correct horse").await;
    assert_eq!(code(n[0], &waiting, &recovery[0]).await.0.as_deref(), Some("/login/code?problem=wrong"), "used");
    assert_eq!(apps[0].auth.recovery_codes_left(bob.id), 9);

    // Five wrong codes in a row, spread over the nodes, lock bob's code step on every node
    // (the used recovery code was the first).
    for (i, addr) in [n[1], n[2], n[0], n[1]].into_iter().enumerate() {
        let waiting = password(addr, "bob", "correct horse").await;
        assert_eq!(code(addr, &waiting, "000000").await.0.as_deref(), Some("/login/code?problem=wrong"), "wrong code {i}");
    }
    let waiting = password(n[2], "bob", "correct horse").await;
    assert_eq!(code(n[2], &waiting, &recovery[1]).await.0.as_deref(), Some("/login/code?problem=code-locked"), "even a good code");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn admins_must_have_it_and_may_remove_it() {
    let config = AuthConfig { admins_need_2fa: true, ..AuthConfig::default() };
    let (dir, n, apps) = cluster_with("2fa-admin", config).await;
    let pw = apps[0].auth.start().await.unwrap().expect("the first user");
    for a in &apps[1..] {
        a.auth.start().await.unwrap();
    }
    // Without it, admin pages send the admin to set it up.
    let admin_cookie = session_cookie(&post(n[0], "/login", &[("username", "admin"), ("password", &pw)]).await);
    let page = http(n[1], "GET", "/users", Some(&admin_cookie), &[]).await.unwrap();
    assert_eq!(page.location(), Some("/account/2fa"), "{}", page.body);
    let admin = user(&apps[0], "admin");
    assert!(apps[0].auth.needs_two_factor(&admin));
    let secret = apps[0].auth.begin_two_factor(None, &admin, &pw).await.unwrap();
    apps[0].auth.confirm_two_factor(&admin, &totp::code(&secret, now_step()), None).await.unwrap();
    for _ in 0..100 {
        if !apps[1].auth.needs_two_factor(&admin) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(http(n[1], "GET", "/users", Some(&admin_cookie), &[]).await.unwrap().status, 200);

    // Bob turns it on, loses his phone and his codes: an admin removes it.
    post(n[0], "/register", &[("username", "bob"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    let bob = user(&apps[0], "bob");
    let secret = apps[0].auth.begin_two_factor(None, &bob, "correct horse").await.unwrap();
    apps[0].auth.confirm_two_factor(&bob, &totp::code(&secret, now_step()), None).await.unwrap();
    password(n[2], "bob", "correct horse").await;
    apps[1].auth.update_user(&admin, bob.id, UserAction::RemoveTwoFactor, None).await.unwrap();
    assert_eq!(post(n[2], "/login", &[("username", "bob"), ("password", "correct horse")]).await.location(), Some("/"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_reset_leaves_it_on() {
    let (dir, n, apps) = cluster_with("2fa-reset", AuthConfig { first_user: None, ..AuthConfig::default() }).await;
    post(n[0], "/register", &[("username", "bob"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    let bob = user(&apps[0], "bob");
    let secret = apps[0].auth.begin_two_factor(None, &bob, "correct horse").await.unwrap();
    apps[0].auth.confirm_two_factor(&bob, &totp::code(&secret, now_step()), None).await.unwrap();
    // A reset link, as one emailed would be.
    let signer = haplak_view::pure::token::Signer::new(SECRET);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let token = haplak_auth::pure::tokens::reset_token(&signer, bob.id, &user(&apps[1], "bob").password_hash, now);
    let r = post(n[1], "/reset", &[("token", &token), ("password", "second horse"), ("confirm", "second horse")]).await;
    assert_eq!(r.location(), Some("/login/code"), "the new password, and still a code");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn new_recovery_codes_replace_the_old_and_go_with_the_login() {
    let (dir, n, apps) = cluster_with("2fa-codes", AuthConfig { first_user: None, ..AuthConfig::default() }).await;
    post(n[0], "/register", &[("username", "bob"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    let (auth, bob) = (&apps[0].auth, user(&apps[0], "bob"));
    let secret = auth.begin_two_factor(None, &bob, "correct horse").await.unwrap();
    let first = auth.confirm_two_factor(&bob, &totp::code(&secret, now_step()), None).await.unwrap();
    assert_eq!((first.len(), auth.recovery_codes_left(bob.id)), (10, 10));

    // One of the first is spent on asking for new ones: ten again, and the rest of the first
    // no longer work.
    let second = auth.new_recovery_codes(None, &bob, "correct horse", &first[0]).await.unwrap();
    assert_eq!((second.len(), auth.recovery_codes_left(bob.id)), (10, 10));
    assert!(auth.check_code(None, bob.id, &first[1], None).await.is_err(), "replaced");
    assert!(auth.check_code(None, bob.id, &second[1], None).await.is_ok());
    assert_eq!(auth.recovery_codes_left(bob.id), 9);

    // Turned off: its codes go with it.
    auth.disable_two_factor(None, &bob, "correct horse", &second[0], None).await.unwrap();
    assert!(auth.two_factor_of(bob.id).is_none());
    assert_eq!(auth.db.read(haplak_db::Freshness::Latest, |tx| tx.count::<haplak_auth::RecoveryCode>()).unwrap(), 0);
    let _ = std::fs::remove_dir_all(dir);
}
