//! Login cookies that outlive the database they were issued from, the app's secret being
//! kept: the user ids they carry are given out again, to other people.

mod common;

use common::*;
use haplak_auth::AuthConfig;
use haplak_export::{ExportOptions, Format, import_json, snapshot};

fn creds(name: &'static str) -> [(&'static str, &'static str); 3] {
    [("username", name), ("password", "correct horse"), ("confirm", "correct horse")]
}

fn config() -> AuthConfig {
    AuthConfig { first_user: None, ..AuthConfig::default() }
}

/// What the private page says to `cookie`: whom it greets, or `None` if it sends them to
/// log in.
async fn greeted(addr: std::net::SocketAddr, cookie: &str) -> Option<String> {
    let page = http(addr, "GET", "/private", Some(cookie), &[]).await.unwrap();
    (page.status == 200).then_some(page.body)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_from_before_the_data_was_wiped_is_refused() {
    let (dir, n, apps) = cluster_with("before-wipe", config()).await;
    let ann = session_cookie(&post(n[0], "/register", &creds("ann")).await);
    assert!(private_page_is(n[1], &ann, true).await);
    let id = id_of(&apps[0], "ann");
    let _ = std::fs::remove_dir_all(dir);

    // A new, empty cluster with the same secret. Bob is given the id Ann had.
    let (dir, n, apps) = cluster_with("after-wipe", config()).await;
    let bob = session_cookie(&post(n[0], "/register", &creds("bob")).await);
    assert_eq!(id_of(&apps[0], "bob"), id);
    for addr in n {
        assert!(private_page_is(addr, &bob, true).await, "Bob's own session");
        assert!(greeted(addr, &ann).await.is_none(), "Ann's old session isn't Bob's");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_from_before_the_data_was_wiped_is_refused_at_once() {
    // Ann registers after many changes, so her session names a slot that a new database won't
    // reach for a while: waiting for it would take the whole of the write timeout.
    let (dir, n, apps) = cluster_with("slot-before-wipe", AuthConfig { register_rates: Vec::new(), ..AuthConfig::default() }).await;
    apps[0].auth.ensure_first_user().await.unwrap();
    for name in ["bob", "cyd", "dee", "eve", "fay", "gus"] {
        post(n[0], "/register", &creds(name)).await;
    }
    let ann = session_cookie(&post(n[0], "/register", &creds("ann")).await);
    assert!(private_page_is(n[1], &ann, true).await);
    let _ = std::fs::remove_dir_all(dir);

    // The new one has only its first user, who registered after Ann, with an earlier id.
    let (dir, n, apps) = cluster_with("slot-after-wipe", AuthConfig::default()).await;
    apps[0].auth.ensure_first_user().await.unwrap();
    let began = std::time::Instant::now();
    assert!(greeted(n[0], &ann).await.is_none());
    assert!(began.elapsed() < std::time::Duration::from_secs(1), "refused after {:?}", began.elapsed());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_from_after_the_backup_is_refused_once_it_is_restored() {
    let (dir, n, apps) = cluster_with("before-restore", config()).await;
    let ann = session_cookie(&post(n[0], "/register", &creds("ann")).await);
    let file = std::env::temp_dir().join(format!("haplak-auth-backup-{}.jsonl", std::process::id()));
    let opts = ExportOptions { backup: true, ..ExportOptions::new(Format::Json) };
    snapshot(&apps[0].auth.db, &opts, &mut std::fs::File::create(&file).unwrap()).unwrap();
    // Bob registers after the backup was made, so it doesn't have him.
    let bob = session_cookie(&post(n[0], "/register", &creds("bob")).await);
    let id = id_of(&apps[0], "bob");
    let _ = std::fs::remove_dir_all(dir);

    // Restored into a new cluster with the same secret. Cyd is given the id Bob had.
    let (dir, n, apps) = cluster_with("after-restore", config()).await;
    let (app, from) = (apps[0].clone(), file.clone());
    tokio::task::spawn_blocking(move || import_json(&app.auth.db, &from)).await.unwrap().unwrap();
    let cyd = session_cookie(&post(n[0], "/register", &creds("cyd")).await);
    assert_eq!(id_of(&apps[0], "cyd"), id);
    for addr in n {
        assert!(private_page_is(addr, &cyd, true).await, "Cyd's own session");
        assert!(greeted(addr, &bob).await.is_none(), "Bob's old session isn't Cyd's");
        assert!(private_page_is(addr, &ann, true).await, "Ann was in the backup: still logged in");
    }
    let _ = std::fs::remove_file(file);
    let _ = std::fs::remove_dir_all(dir);
}
