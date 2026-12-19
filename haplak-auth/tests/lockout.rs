//! Logins that an app checks itself (a protocol's passwords, say) count with the login
//! page's towards locking a network out.

mod common;

use common::*;
use haplak_auth::AuthConfig;

#[tokio::test(flavor = "multi_thread")]
async fn an_app_s_own_failed_logins_lock_the_login_page_too() {
    let (dir, n, apps) = cluster_with("lockout", AuthConfig { first_user: None, ..AuthConfig::default() }).await;
    let creds = [("username", "ann"), ("password", "correct horse"), ("confirm", "correct horse")];
    post(n[0], "/register", &creds).await;
    let auth = &apps[0].auth;
    let (here, elsewhere) = ("127.0.0.1".parse().unwrap(), "198.51.100.1".parse().unwrap());
    assert!(!auth.locked_out(here));

    // A success forgets the failures before it.
    for _ in 0..3 {
        assert!(!auth.note_login(here, false));
    }
    assert!(!auth.note_login(here, true));
    let mut failures = 0;
    while !auth.note_login(here, false) {
        failures += 1;
        assert!(failures < 1000, "never locked out");
    }
    assert!(failures > 3, "the success forgot the first three: {failures}");
    assert!(auth.locked_out(here) && !auth.locked_out(elsewhere));
    assert!(!auth.note_login(elsewhere, false));

    // The login page refuses this network now, even with the right password; other nodes
    // count for themselves.
    let login = [("username", "ann"), ("password", "correct horse")];
    assert_eq!(post(n[0], "/login", &login).await.location(), Some("/login?problem=locked"));
    assert_eq!(post(n[1], "/login", &login).await.location(), Some("/"));
    let _ = std::fs::remove_dir_all(dir);
}
