//! The demo app on one node, in process: the home page, registering (which logs in), the
//! home page again, logging out, and the stylesheet.

use haplak::auth::AuthConfig;
use haplak::testing::http;

/// The demo with no first user, so the tests start from no one registered.
fn app() -> haplak::App {
    haplak_demo::app().auth(AuthConfig { first_user: None, app_name: haplak_demo::NAME.into(), ..Default::default() })
}

#[tokio::test(flavor = "multi_thread")]
async fn register_see_home_log_out() {
    let cluster = haplak::testing::cluster("demo-smoke", 1, app, haplak_demo::router).await;
    let addr = cluster.addr(0);

    let home = http(addr, "GET", "/", None, &[]).await.unwrap();
    assert_eq!(home.status, 200);
    assert!(home.body.contains("You are not logged in.") && home.body.contains("Served by node 0"), "{}", home.body);
    let css = home.body.split("rel=\"stylesheet\" href=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    assert_eq!(http(addr, "GET", &css, None, &[]).await.unwrap().status, 200, "the stylesheet at {css}");

    let page = http(addr, "GET", "/register", None, &[]).await.unwrap();
    let token = page.body.split("name=\"csrf-token\" content=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let r = http(addr, "POST", "/register", None, &[("_csrf_token", &token), ("username", "Ann"), ("password", "correct horse"), ("confirm", "correct horse")])
        .await
        .unwrap();
    assert_eq!((r.status, r.location()), (303, Some("/")), "{}", r.body);
    let cookie = format!("session={}", r.cookie("session").unwrap());

    let home = http(addr, "GET", "/", Some(&cookie), &[]).await.unwrap();
    assert!(home.body.contains("Welcome, Ann.") && home.body.contains("Logged in as Ann"), "{}", home.body);

    // The account page, in the app's layout, for a logged-in user only.
    let account = http(addr, "GET", "/account", Some(&cookie), &[]).await.unwrap();
    assert!(account.body.contains("Change your password") && account.body.contains("Served by node 0"), "{}", account.body);
    assert_eq!(http(addr, "GET", "/account", None, &[]).await.unwrap().location(), Some("/login"));

    let r = http(addr, "POST", "/logout", Some(&cookie), &[("_csrf_token", &token)]).await.unwrap();
    assert_eq!((r.status, r.cookie("session")), (303, Some("")));

    // Logging out everywhere ends the session even where the browser kept its cookie.
    let r = http(addr, "POST", "/account/logout-everywhere", Some(&cookie), &[("_csrf_token", &token)]).await.unwrap();
    assert_eq!((r.status, r.cookie("session")), (303, Some("")));
    let home = http(addr, "GET", "/", Some(&cookie), &[]).await.unwrap();
    assert!(home.body.contains("You are not logged in.") && !home.body.contains("Logged in as"), "{}", home.body);
    assert_eq!(http(addr, "GET", "/account", Some(&cookie), &[]).await.unwrap().location(), Some("/login"));

    // /up: serving, with its figures for a local request.
    let up = http(addr, "GET", "/up", None, &[]).await.unwrap();
    assert_eq!(up.status, 200, "{}", up.body);
    assert!(up.body.contains("\"state\":\"serving\""), "{}", up.body);

    cluster.stop().await;
}
