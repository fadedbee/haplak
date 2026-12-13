//! Who may join, on a three-node cluster (phase 3): the first user, an admin closing
//! registration for every node, invitation links (once each), an admin registering someone,
//! disabling and enabling users, admins, and the cluster-wide sign-up budget.

mod common;

use haplak_auth::{AuthConfig, Budget};
use common::*;

/// The invitation link on an `/invite?make=1` page, as a path and query.
fn invite_path(body: &str) -> String {
    let start = body.find("id=\"invite-link\">").expect("a link") + 17;
    let link = haplak_view::unescape(&body[start..start + body[start..].find('<').unwrap()]);
    let after_scheme = link.split_once("://").unwrap().1;
    after_scheme[after_scheme.find('/').unwrap()..].to_string()
}

/// Where the account-only page `path` sends `cookie` on `addr` (`None`: it shows).
async fn sent(addr: std::net::SocketAddr, path: &str, cookie: Option<&str>) -> Option<String> {
    let page = http(addr, "GET", path, cookie, &[]).await.unwrap();
    if page.status == 200 { None } else { Some(page.location().map_or_else(|| page.status.to_string(), str::to_string)) }
}

#[tokio::test(flavor = "multi_thread")]
async fn admins_decide_who_joins_and_who_stays() {
    let (dir, n, apps) = cluster_with("admin", AuthConfig::default()).await;

    // Every node tries to make the first user at once: one does, and shows its password.
    let made = tokio::join!(apps[0].auth.ensure_first_user(), apps[1].auth.ensure_first_user(), apps[2].auth.ensure_first_user());
    let passwords: Vec<String> = [made.0, made.1, made.2].into_iter().filter_map(Result::unwrap).collect();
    assert_eq!(passwords.len(), 1, "exactly one node registered the first user");
    assert_eq!(apps[2].auth.ensure_first_user().await.unwrap(), None, "and again does nothing");
    let r = post(n[1], "/login", &[("username", "admin"), ("password", &passwords[0])]).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);
    let admin = session_cookie(&r);

    // An ordinary user may not manage users, nor add people (by default).
    let r = post(n[0], "/register", &[("username", "ann"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    let ann = session_cookie(&r);
    assert_eq!(sent(n[0], "/users", Some(&ann)).await.as_deref(), Some("403"));
    assert_eq!(sent(n[0], "/invite", Some(&ann)).await.as_deref(), Some("403"));
    let r = post_with(n[0], &ann, "/users/signups", &[("open", "false")]).await;
    assert_eq!(r.location(), Some("/users?problem=forbidden"));
    let page = http(n[1], "GET", "/users", Some(&admin), &[]).await.unwrap();
    assert!(page.status == 200 && page.body.contains("<strong>ann</strong>"), "{}", page.body);

    // The admin closes registration on n1; n2 refuses at once (its write meets the setting
    // at its position in the log, even if n2 had not applied it).
    let r = post_with(n[1], &admin, "/users/signups", &[("open", "false")]).await;
    assert_eq!(r.location(), Some("/users?done=signups-closed"));
    let r = post(n[2], "/register", &[("username", "bob"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    assert_eq!(r.location(), Some("/register?problem=closed"));

    // An invitation still registers one person, on any node, and logs them in.
    let page = http(n[1], "GET", "/invite?make=1", Some(&admin), &[]).await.unwrap();
    let join = invite_path(&page.body);
    let page = http(n[2], "GET", &join, None, &[]).await.unwrap();
    assert!(page.body.contains("admin has invited you"), "{}", page.body);
    let token = join.split_once("token=").unwrap().1;
    let token = haplak_view::Params::from_urlencoded(&format!("t={token}")).value("t").to_string();
    let r = post(n[2], "/join", &[("token", &token), ("username", "cyd"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    assert_eq!(r.location(), Some("/"), "{}", r.body);
    assert!(private_page_is(n[0], &session_cookie(&r), true).await);
    let r = post(n[0], "/join", &[("token", &token), ("username", "dee"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    assert!(r.location().is_some_and(|l| l.ends_with("&problem=used")), "once only: {:?}", r.location());
    assert!(http(n[0], "GET", "/join?token=forged", None, &[]).await.unwrap().body.contains("This link is not valid"));

    // The admin registers someone; they log in elsewhere.
    let r = post_with(n[1], &admin, "/users/register", &[("username", "eve"), ("password", "first horse"), ("confirm", "first horse")]).await;
    assert_eq!(r.location(), Some("/invite?done=registered"));
    assert_eq!(post(n[2], "/login", &[("username", "eve"), ("password", "first horse")]).await.location(), Some("/"));
    let users = apps[1].auth.users().unwrap();
    let by = |name: &str| users.iter().find(|u| u.username.as_deref() == Some(name)).unwrap().registered_by.map(haplak_db::Ref::into_key);
    let admin_id = id_of(&apps[1], "admin");
    assert_eq!((by("ann"), by("cyd"), by("eve")), (None, Some(admin_id), Some(admin_id)));
    let ann_id = id_of(&apps[1], "ann").to_string();
    let ann_id = ann_id.as_str();

    // Disabling ends ann's sessions everywhere and stops her logging in; enabling lets her.
    let r = post_with(n[1], &admin, "/users/update", &[("user", ann_id), ("action", "disable")]).await;
    assert_eq!(r.location(), Some("/users?done=updated"));
    assert!(private_page_is(n[0], &ann, false).await);
    assert_eq!(post(n[2], "/login", &[("username", "ann"), ("password", "correct horse")]).await.location(), Some("/login?problem=disabled"));
    post_with(n[1], &admin, "/users/update", &[("user", ann_id), ("action", "enable")]).await;
    // An admin can't disable themselves.
    let r = post_with(n[1], &admin, "/users/update", &[("user", &admin_id.to_string()), ("action", "disable")]).await;
    assert_eq!(r.location(), Some("/users?problem=self"));

    // Made an admin, ann manages users too, and opens registration again.
    post_with(n[1], &admin, "/users/update", &[("user", ann_id), ("action", "make-admin")]).await;
    let r = post(n[0], "/login", &[("username", "ann"), ("password", "correct horse")]).await;
    let ann = session_cookie(&r);
    assert_eq!(sent(n[0], "/users", Some(&ann)).await, None);
    assert_eq!(post_with(n[0], &ann, "/users/signups", &[("open", "true")]).await.location(), Some("/users?done=signups-opened"));
    let r = post(n[2], "/register", &[("username", "bob"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    assert_eq!(r.location(), Some("/"));

    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sign_up_budget_spans_the_cluster() {
    let config = AuthConfig { signup_budget: Budget::new(2, 1), ..AuthConfig::default() };
    let (dir, n, apps) = cluster_with("budget", config).await;
    let creds = |u: &'static str| [("username", u), ("password", "correct horse"), ("confirm", "correct horse")];
    assert_eq!(post(n[0], "/register", &creds("one")).await.location(), Some("/"));
    assert_eq!(post(n[1], "/register", &creds("two")).await.location(), Some("/"));
    // The third, on another node, is over the cluster's budget.
    assert_eq!(post(n[2], "/register", &creds("three")).await.location(), Some("/register?problem=busy"));
    // An admin registering someone is not charged.
    let password = apps[0].auth.start().await.unwrap().unwrap();
    let admin = session_cookie(&post(n[0], "/login", &[("username", "admin"), ("password", &password)]).await);
    assert_eq!(post_with(n[2], &admin, "/users/register", &creds("four")).await.location(), Some("/invite?done=registered"));
    let _ = std::fs::remove_dir_all(dir);
}
