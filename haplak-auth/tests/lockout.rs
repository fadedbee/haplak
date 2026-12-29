//! Who has to wait after failed logins: networks, and whoever guesses at one account from many
//! of them. Logins that an app checks itself (a protocol's passwords, say) count with the login
//! page's.

mod common;

use common::*;
use haplak_auth::{AuthConfig, Login};
use std::net::IpAddr;

fn config() -> AuthConfig {
    AuthConfig { first_user: None, ..AuthConfig::default() }
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// The `n`th of many networks.
fn nth(n: u8) -> Option<IpAddr> {
    Some(IpAddr::from([10, 0, 0, n]))
}

async fn register(addr: std::net::SocketAddr, name: &str) {
    let r = post(addr, "/register", &[("username", name), ("password", "correct horse"), ("confirm", "correct horse")]).await;
    assert_eq!(r.location(), Some("/"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_s_own_failed_logins_lock_the_login_page_too() {
    let (dir, n, apps) = cluster_with("lockout", config()).await;
    register(n[0], "ann").await;
    let auth = &apps[0].auth;
    let (here, elsewhere) = (ip("127.0.0.1"), ip("198.51.100.1"));
    assert!(!auth.locked_out(here, "ann"));

    // A success forgets the failures before it.
    for _ in 0..3 {
        assert!(!auth.note_login(here, "ann", false));
    }
    assert!(!auth.note_login(here, " Ann ", true));
    let mut failures = 0;
    while !auth.note_login(here, "ann", false) {
        failures += 1;
        assert!(failures < 1000, "never locked out");
    }
    assert!(failures > 3, "the success forgot the first three: {failures}");
    assert!(auth.locked_out(here, "ann") && auth.locked_out(here, "bob") && !auth.locked_out(elsewhere, "ann"));
    assert!(!auth.note_login(elsewhere, "ann", false));

    // The login page refuses this network now, even with the right password; other nodes
    // count for themselves.
    let login = [("username", "ann"), ("password", "correct horse")];
    assert_eq!(post(n[0], "/login", &login).await.location(), Some("/login?problem=locked"));
    assert_eq!(post(n[1], "/login", &login).await.location(), Some("/"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn logging_in_to_ones_own_account_forgives_no_guesses_at_another() {
    let (dir, n, apps) = cluster_with("lockout-own", config()).await;
    register(n[0], "ann").await;
    register(n[0], "eve").await;
    let (auth, eves) = (&apps[0].auth, Some(ip("192.0.2.7")));
    for guess in 1..5 {
        assert_eq!(auth.attempt_login(eves, "ann", &format!("guess {guess}")).await.unwrap(), Login::Wrong);
        assert!(matches!(auth.attempt_login(eves, "eve", "correct horse").await.unwrap(), Login::Ok(_)));
    }
    assert_eq!(auth.attempt_login(eves, "ann", "guess 5").await.unwrap(), Login::LockedOut);
    assert_eq!(auth.attempt_login(eves, "eve", "correct horse").await.unwrap(), Login::LockedOut);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn guesses_from_many_networks_are_slowed_and_the_owner_is_not() {
    let (dir, n, apps) = cluster_with("lockout-many", config()).await;
    register(n[0], "ann").await; // from 127.0.0.1
    let (auth, home) = (&apps[0].auth, Some(ip("127.0.0.1")));
    // The same for her as for a name that nobody has.
    for name in ["ann", "nobody"] {
        for k in 0..20 {
            assert_eq!(auth.attempt_login(nth(k), name, "a guess").await.unwrap(), Login::Wrong, "{name} {k}");
        }
        assert_eq!(auth.attempt_login(nth(20), name, "correct horse").await.unwrap(), Login::LockedOut, "{name}");
        assert!(auth.locked_out(nth(21).unwrap(), name), "nor by a protocol");
    }
    assert!(matches!(auth.attempt_login(home, "ann", "correct horse").await.unwrap(), Login::Ok(_)), "she registered from there");
    // Nor does it keep her out of what asks for her password again.
    let ann = id_of(&apps[0], "ann");
    assert_eq!(auth.check_password(home, ann, "correct horse").await, Ok(()));
    assert_eq!(auth.check_password(nth(30), ann, "correct horse").await, Err(haplak_auth::Refused::LockedOut));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hundred_logins_at_once_are_all_answered() {
    let (dir, n, apps) = cluster_with("lockout-hundred", config()).await;
    register(n[0], "ann").await;
    let started = std::time::Instant::now();
    let logins: Vec<_> = (0..100)
        .map(|_| {
            let app = apps[0].clone();
            tokio::spawn(async move { app.auth.attempt_login(Some(ip("127.0.0.1")), "ann", "correct horse").await })
        })
        .collect();
    let (mut let_in, mut told_to_try_again) = (0, 0);
    for login in logins {
        match login.await.unwrap() {
            Ok(Login::Ok(_)) => let_in += 1,
            Err(e) => {
                assert_eq!(e, haplak_db::refused("auth-unavailable"));
                told_to_try_again += 1;
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(let_in > 0 && let_in + told_to_try_again == 100, "{let_in} {told_to_try_again} after {:?}", started.elapsed());
    assert!(!apps[0].auth.locked_out(ip("127.0.0.1"), "ann"), "waiting too long isn't a failure");
    let _ = std::fs::remove_dir_all(dir);
}
