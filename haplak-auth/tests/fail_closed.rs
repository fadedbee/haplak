//! A build without the `totp` feature, serving a user who logs in with a code: refused,
//! never let in on the password alone.
#![cfg(not(feature = "totp"))]

mod common;

use common::*;
use haplak_auth::{AuthConfig, TwoFactor};
use haplak_db::Ref;

#[tokio::test(flavor = "multi_thread")]
async fn a_build_that_cant_check_codes_refuses() {
    let (dir, n, apps) = cluster_with("fail-closed", AuthConfig { first_user: None, ..AuthConfig::default() }).await;
    post(n[0], "/register", &[("username", "bob"), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    let id = id_of(&apps[0], "bob");
    // As a build with the feature would have left it.
    apps[0]
        .auth
        .db
        .write(move |tx| {
            let bob = tx.get::<haplak_auth::User, _>(&id)?.unwrap();
            tx.insert(TwoFactor { user: id, account: Ref::of(&bob), secret: "00".into(), confirmed: true, last_step: 0, failures: 0, locked_until: None, recovery: vec![], enabled_at: Some(haplak_db::AgreedTime::on_commit()) })
        })
        .unwrap();
    let r = post(n[1], "/login", &[("username", "bob"), ("password", "correct horse")]).await;
    assert_eq!(r.location(), Some("/login?problem=code-unavailable"));
    assert!(r.cookie("session").is_none(), "no login, and no login waiting for a code");
    let _ = std::fs::remove_dir_all(dir);
}
