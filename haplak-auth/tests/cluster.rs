//! haplak-auth on a three-node cluster in one process, each node serving the pages over
//! real HTTP: register on one node and log in on another at once, a cookie from one node
//! accepted by another, a protected page, wrong passwords and the lockout, two people taking
//! one username at once, and the live forms; and the account page: changing the password
//! ends every other session, and "log out everywhere" ends them all.

mod common;

use common::*;
use haplak_view::testing::LiveClient;

#[tokio::test(flavor = "multi_thread")]
async fn register_on_one_node_log_in_on_another() {
    let (dir, n) = cluster("http").await;
    let creds = [("username", "Ann"), ("password", "correct horse"), ("confirm", "correct horse")];

    // Register on n0: logged in at once.
    let r = post(n[0], "/register", &creds).await;
    assert_eq!((r.status, r.location()), (303, Some("/")), "{}", r.body);
    let cookie = session_cookie(&r);

    // Log in on n2 straight away (it may not have the row yet: the linearisable recheck).
    let r = post(n[2], "/login", &[("username", "ann"), ("password", "correct horse")]).await;
    assert_eq!((r.status, r.location()), (303, Some("/")), "{}", r.body);

    // n0's cookie on n1: the protected page knows ann.
    let page = http(n[1], "GET", "/private", Some(&cookie), &[]).await.unwrap();
    assert_eq!(page.status, 200);
    assert!(page.body.contains("Hello Ann"), "{}", page.body);
    // Without a session, the page sends you to log in.
    let page = http(n[1], "GET", "/private", None, &[]).await.unwrap();
    assert_eq!((page.status, page.location()), (303, Some("/login")));

    // Wrong passwords, and then the lockout (5 in a row from one network, on n1).
    let r = post(n[1], "/login", &[("username", "ann"), ("password", "wrong horse")]).await;
    assert_eq!(r.location(), Some("/login?problem=wrong"));
    for _ in 0..4 {
        post(n[1], "/login", &[("username", "nobody"), ("password", "whatever1")]).await;
    }
    let r = post(n[1], "/login", &[("username", "ann"), ("password", "correct horse")]).await;
    assert_eq!(r.location(), Some("/login?problem=locked"), "locked out, even with the right password");

    // A stale or forged form.
    let r = http(n[0], "POST", "/login", None, &[("_csrf_token", "forged"), ("username", "ann"), ("password", "correct horse")]).await.unwrap();
    assert_eq!(r.location(), Some("/login?problem=expired"));

    // Logging out clears the cookie.
    let token = csrf(n[0], "/login").await;
    let r = http(n[0], "POST", "/logout", Some(&cookie), &[("_csrf_token", &token)]).await.unwrap();
    assert_eq!(r.status, 303);
    assert_eq!(r.cookie("session"), Some(""));

    // Two people take one username on two nodes at once: exactly one gets it.
    let bob = [("username", "bob"), ("password", "battery staple"), ("confirm", "battery staple")];
    let (a, b) = tokio::join!(post(n[0], "/register", &bob), post(n[1], "/register", &bob));
    let mut places = [a.location().unwrap_or("").to_string(), b.location().unwrap_or("").to_string()];
    places.sort();
    assert_eq!(places, ["/".to_string(), "/register?problem=taken".to_string()]);

    // Rules broken (by a form that skipped the live checks).
    let r = post(n[2], "/register", &[("username", "x"), ("password", "short"), ("confirm", "short")]).await;
    assert_eq!(r.location(), Some("/register?problem=username"));

    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_live_forms_check_as_you_type_and_trigger_the_post() {
    let (dir, n) = cluster("live").await;
    let r = post(n[0], "/register", &[("username", "cyril"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);

    // Registering: rules as you type, a taken name, then a good one triggers the post.
    let mut c = LiveClient::connect(n[0], "/register", None).await.unwrap();
    c.change("validate", &[("username", "cy ril"), ("password", "short"), ("confirm", "")], "username", &[]).await.unwrap();
    assert!(c.html().contains("starting with a letter or digit"), "{}", c.html());
    c.submit("register", &[("username", "cyril"), ("password", "correct horse"), ("confirm", "correct horse")]).await.unwrap();
    assert!(c.html().contains("That username is taken."), "{}", c.html());
    assert!(!c.html().contains("phx-trigger-action"), "not triggered");
    c.submit("register", &[("username", "dee"), ("password", "correct horse"), ("confirm", "correct horse")]).await.unwrap();
    assert!(c.html().contains("phx-trigger-action"), "a good form triggers the real post");

    // Logging in: a wrong password says so; the right one triggers the post.
    let mut c = LiveClient::connect(n[1], "/login", None).await.unwrap();
    c.submit("login", &[("username", "cyril"), ("password", "wrong horse")]).await.unwrap();
    assert!(c.html().contains("Wrong username or password."), "{}", c.html());
    c.submit("login", &[("username", "cyril"), ("password", "correct horse")]).await.unwrap();
    assert!(c.html().contains("phx-trigger-action"), "{}", c.html());

    // A problem left by a failed post, shown on the page.
    let page = http(n[2], "GET", "/login?problem=wrong", None, &[]).await.unwrap();
    assert!(page.body.contains("Wrong username or password."));

    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_password_ends_other_sessions_and_logging_out_everywhere_ends_all() {
    let (dir, n) = cluster("account").await;
    let r = post(n[0], "/register", &[("username", "eve"), ("password", "first horse"), ("confirm", "first horse")]).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);
    let a = session_cookie(&r);
    let r = post(n[1], "/login", &[("username", "eve"), ("password", "first horse")]).await;
    let b = session_cookie(&r);
    assert!(private_page_is(n[1], &b, true).await);

    // The account page, for a user only.
    let page = http(n[2], "GET", "/account", Some(&a), &[]).await.unwrap();
    assert_eq!(page.status, 200);
    assert!(page.body.contains("Change your password"), "{}", page.body);
    let page = http(n[2], "GET", "/account", None, &[]).await.unwrap();
    assert_eq!(page.location(), Some("/login"));

    // A wrong current password, or a new one breaking the rules, changes nothing.
    let r = post_with(n[2], &a, "/account/password", &[("current", "wrong horse"), ("password", "second horse"), ("confirm", "second horse")]).await;
    assert_eq!(r.location(), Some("/account?problem=wrong"));
    let r = post_with(n[2], &a, "/account/password", &[("current", "first horse"), ("password", "short"), ("confirm", "short")]).await;
    assert_eq!(r.location(), Some("/account?problem=invalid"));
    // Without a session, it is a login.
    let token = csrf(n[2], "/login").await;
    let r = http(n[2], "POST", "/account/password", None, &[("_csrf_token", &token)]).await.unwrap();
    assert_eq!(r.location(), Some("/login"));

    // Changed on n2 with session a: a goes on, with a new cookie; b, on n1, is ended.
    let r = post_with(n[2], &a, "/account/password", &[("current", "first horse"), ("password", "second horse"), ("confirm", "second horse")]).await;
    assert_eq!(r.location(), Some("/account?done=password"), "{}", r.body);
    let a2 = session_cookie(&r);
    assert!(private_page_is(n[0], &a2, true).await, "the new cookie works on every node");
    assert!(private_page_is(n[1], &b, false).await, "the other session has ended");
    assert!(private_page_is(n[1], &a, false).await, "and so has a's old cookie");
    let page = http(n[0], "GET", "/account?done=password", Some(&a2), &[]).await.unwrap();
    assert!(page.body.contains("Your password has been changed"), "{}", page.body);

    // Only the new password logs in now.
    let r = post(n[1], "/login", &[("username", "eve"), ("password", "first horse")]).await;
    assert_eq!(r.location(), Some("/login?problem=wrong"));
    let r = post(n[1], "/login", &[("username", "eve"), ("password", "second horse")]).await;
    assert_eq!(r.location(), Some("/"));
    let c = session_cookie(&r);

    // Log out everywhere from n0: every session ends, this one's cookie is cleared.
    let r = post_with(n[0], &a2, "/account/logout-everywhere", &[]).await;
    assert_eq!((r.location(), r.cookie("session")), (Some("/"), Some("")));
    for (node, cookie) in [(n[0], &a2), (n[1], &c), (n[2], &a2)] {
        assert!(private_page_is(node, cookie, false).await);
    }
    // Logging in again works, with a session of the new generation.
    let r = post(n[2], "/login", &[("username", "eve"), ("password", "second horse")]).await;
    assert!(private_page_is(n[0], &session_cookie(&r), true).await);

    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_account_form_checks_as_you_type_and_triggers_the_post() {
    let (dir, n) = cluster("account-live").await;
    let r = post(n[0], "/register", &[("username", "fay"), ("password", "first horse"), ("confirm", "first horse")]).await;
    let cookie = session_cookie(&r);
    let mut c = LiveClient::connect(n[0], "/account", Some(&cookie)).await.unwrap();
    assert!(c.html().contains("You are fay"), "{}", c.html());
    c.change("validate", &[("current", ""), ("password", "short"), ("confirm", "")], "password", &[]).await.unwrap();
    assert!(c.html().contains("8 to 128 characters"), "{}", c.html());
    c.submit("change", &[("current", "wrong horse"), ("password", "second horse"), ("confirm", "second horse")]).await.unwrap();
    assert!(c.html().contains("That is not your current password."), "{}", c.html());
    assert!(!c.html().contains("phx-trigger-action"));
    c.submit("change", &[("current", "first horse"), ("password", "second horse"), ("confirm", "second horse")]).await.unwrap();
    assert!(c.html().contains("phx-trigger-action"), "{}", c.html());
    // Not changed yet: the plain post does that.
    let r = post(n[1], "/login", &[("username", "fay"), ("password", "first horse")]).await;
    assert_eq!(r.location(), Some("/"));
    // Without a session, the page cannot be joined.
    assert!(LiveClient::connect(n[0], "/account", None).await.is_err());
    let _ = std::fs::remove_dir_all(dir);
}
