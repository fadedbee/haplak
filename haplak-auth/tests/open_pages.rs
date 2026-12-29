//! Pages already open when their user loses their access: whichever node each is on, it's closed,
//! and decided afresh as it connects again.

mod common;

use common::*;
use haplak_auth::{AuthConfig, Registration, UserAction};
use haplak_view::testing::LiveClient;
use std::time::Duration;

const SOON: Duration = Duration::from_secs(10);

/// Whether page `c` goes on working: it answers, and isn't told to leave for a while.
async fn stays(c: &mut LiveClient) -> bool {
    c.told_to_leave(Duration::from_millis(2500)).await.is_err() && c.heartbeat().await.is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn losing_access_closes_open_pages_on_every_node() {
    let (dir, n, apps) = cluster_with("open-pages", AuthConfig { login_rates: Vec::new(), ..AuthConfig::default() }).await;
    let mut first = None;
    for app in &apps {
        first = first.or(app.auth.start().await.unwrap());
    }
    let admin = session_cookie(&post(n[0], "/login", &[("username", "admin"), ("password", &first.unwrap())]).await);
    let mut cookies = Vec::new();
    for (name, is_admin) in [("ann", false), ("bob", false), ("cyd", true)] {
        apps[0].auth.ensure_user(&Registration::username(name, "correct horse"), is_admin).await.unwrap().unwrap();
        cookies.push(session_cookie(&post(n[1], "/login", &[("username", name), ("password", "correct horse")]).await));
    }
    let (ann, bob, cyd) = (&cookies[0], &cookies[1], &cookies[2]);
    let mut admins = LiveClient::connect(n[2], "/users", Some(&admin)).await.unwrap();

    // Logged out everywhere, on n0: ann's pages on n1 and n2 close, and lead to logging in. Her
    // page that anyone may see closes too, but comes back.
    let mut open = vec![LiveClient::connect(n[1], "/private", Some(ann)).await.unwrap(), LiveClient::connect(n[2], "/account", Some(ann)).await.unwrap(), LiveClient::connect(n[2], "/login", Some(ann)).await.unwrap()];
    let mut bobs = LiveClient::connect(n[2], "/private", Some(bob)).await.unwrap();
    post_with(n[0], ann, "/account/logout-everywhere", &[]).await;
    for c in &mut open {
        assert_eq!(c.told_to_leave(SOON).await.unwrap(), "ended");
    }
    assert!(LiveClient::connect(n[1], "/private", Some(ann)).await.is_err());
    LiveClient::connect(n[2], "/login", Some(ann)).await.unwrap();
    assert!(stays(&mut bobs).await, "bob's page is nothing to do with it");

    // A new password, on n0: bob's other pages close. The session that changed it goes on, with
    // its new cookie.
    let r = post_with(n[0], bob, "/account/password", &[("current", "correct horse"), ("password", "second horse"), ("confirm", "second horse")]).await;
    assert_eq!(r.location(), Some("/account?done=password"));
    let bob = &session_cookie(&r);
    let mut kept = LiveClient::connect(n[1], "/private", Some(bob)).await.unwrap();
    assert_eq!(bobs.told_to_leave(SOON).await.unwrap(), "ended");
    assert!(stays(&mut kept).await, "opened with the new cookie");

    // Disabled by an admin on n2.
    let by = apps[2].auth.user(&apps[2].auth.sessions.read(&cookie_header(&admin))).await.unwrap();
    apps[2].auth.update_user(&by, id_of(&apps[2], "bob"), UserAction::Disable, None).await.unwrap();
    assert_eq!(kept.told_to_leave(SOON).await.unwrap(), "ended");
    assert!(LiveClient::connect(n[1], "/private", Some(bob)).await.is_err());

    // No longer an admin: cyd's admin page is refused as it comes back, but not her others, as
    // she's still logged in.
    let mut users = LiveClient::connect(n[0], "/users", Some(cyd)).await.unwrap();
    let mut private = LiveClient::connect(n[1], "/private", Some(cyd)).await.unwrap();
    apps[2].auth.update_user(&by, id_of(&apps[2], "cyd"), UserAction::RemoveAdmin, None).await.unwrap();
    for c in [&mut users, &mut private] {
        assert_eq!(c.told_to_leave(SOON).await.unwrap(), "ended");
    }
    assert!(LiveClient::connect(n[0], "/users", Some(cyd)).await.is_err());
    let mut private = LiveClient::connect(n[1], "/private", Some(cyd)).await.unwrap();
    // Made one again, or renamed, nothing closes.
    apps[2].auth.update_user(&by, id_of(&apps[2], "cyd"), UserAction::MakeAdmin, None).await.unwrap();
    apps[2].auth.rename(id_of(&apps[2], "cyd"), "cydney").await.unwrap();
    assert!(stays(&mut private).await);
    assert!(admins.heartbeat().await.is_ok(), "the admin's own page, open throughout");

    // Removed altogether.
    let id = id_of(&apps[2], "cydney");
    apps[2].auth.db.write_async(move |tx| haplak_auth::remove_user(tx, id).map(|_| ())).await.unwrap();
    assert_eq!(private.told_to_leave(SOON).await.unwrap(), "ended");
    let _ = std::fs::remove_dir_all(dir);
}
