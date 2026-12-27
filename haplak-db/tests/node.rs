//! haplak-db on a real (single-node) haplak-consensus cluster: submitting, conflicts, outcomes,
//! restarts, rebuilding from the log, and recovering from being killed mid-apply.

mod common;

use haplak_db::core::store::Snapshot;
use haplak_db::{Database, DbConfig, Envelope, Outcome, ToKey, RawTx};
use common::*;
use std::path::Path;
use std::time::{Duration, Instant};

fn open(dir: &Path, port: u16) -> Database {
    let config = DbConfig { path: dir.join("db.redb"), durable_every_ms: 200, ..DbConfig::default() };
    Database::open(single_node(dir, port), schema(), config).expect("the database opens")
}

/// Runs a program on a fresh snapshot of `db`.
fn build(db: &Database, program: &[Op]) -> Envelope {
    run(program, &db.snapshot().unwrap()).unwrap().expect("the program writes")
}

fn n_of(db: &Database, k: u32) -> Option<i64> {
    let snap = db.snapshot().unwrap();
    let mut t = RawTx::new(&snap);
    read_item(&mut t, k).map(|i| i.n)
}

#[test]
fn submit_conflict_retry_and_restart() {
    let dir = temp_dir("restart");
    let port = free_port();
    let db = open(&dir, port);

    let a = db.submit(&build(&db, &[Op::Incr(1)]), "a").unwrap();
    assert_eq!(a.outcome, Outcome::Committed);
    assert_eq!(n_of(&db, 1), Some(1), "applied before submit returns: read-your-writes");

    // Two increments from one snapshot: the second conflicts and is retried.
    let (x, y) = (build(&db, &[Op::Incr(1)]), build(&db, &[Op::Incr(1)]));
    assert_eq!(db.submit(&x, "x").unwrap().outcome, Outcome::Committed);
    assert!(matches!(db.submit(&y, "y").unwrap().outcome, Outcome::Conflict { .. }));
    assert_eq!(db.submit(&build(&db, &[Op::Incr(1)]), "y2").unwrap().outcome, Outcome::Committed);
    assert_eq!(n_of(&db, 1), Some(3), "no lost update");

    // Resubmitting a key (after a timeout, say) learns the first copy's outcome, and
    // applies nothing twice.
    let again = db.submit(&x, "x").unwrap();
    assert_eq!(again.outcome, Outcome::Committed);
    assert_eq!(n_of(&db, 1), Some(3));

    // A unique key.
    assert_eq!(db.submit(&build(&db, &[Op::SetEmail(1, 5)]), "e1").unwrap().outcome, Outcome::Committed);
    assert!(matches!(db.submit(&build(&db, &[Op::SetEmail(2, 5)]), "e2").unwrap().outcome, Outcome::UniqueViolation { .. }));

    let before = contents(&db.snapshot().unwrap());
    let applied = db.applied();
    db.shutdown().unwrap();

    // After a restart: the same contents, outcomes still known, and writing goes on.
    let db = open(&dir, port);
    db.wait_applied(applied.0, Duration::from_secs(5)).unwrap();
    assert_eq!(contents(&db.snapshot().unwrap()), before);
    assert_eq!(db.outcome("a").unwrap().map(|a| a.outcome), Some(Outcome::Committed), "outcomes are kept in redb");
    assert!(matches!(db.outcome("y").unwrap().map(|a| a.outcome), Some(Outcome::Conflict { .. })));
    assert_eq!(db.outcome("never").unwrap(), None);
    assert_eq!(db.submit(&build(&db, &[Op::Incr(1)]), "b").unwrap().outcome, Outcome::Committed);
    assert_eq!(n_of(&db, 1), Some(4));
    let after = contents(&db.snapshot().unwrap());
    let applied = db.applied();
    db.shutdown().unwrap();

    // Deleting the database rebuilds it from the log.
    std::fs::remove_file(dir.join("db.redb")).unwrap();
    let db = open(&dir, port);
    db.wait_applied(applied.0, Duration::from_secs(5)).unwrap();
    assert_eq!(contents(&db.snapshot().unwrap()), after);
    assert_eq!(db.applied(), applied);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_database_of_another_format_is_refused() {
    let dir = temp_dir("format");
    let port = free_port();
    {
        let db = redb::Database::create(dir.join("db.redb")).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(redb::TableDefinition::<&str, u64>::new("haplak_db:meta")).unwrap().insert("format", 99).unwrap();
        txn.commit().unwrap();
    }
    let config = DbConfig { path: dir.join("db.redb"), ..DbConfig::default() };
    let node = single_node(&dir, port);
    assert!(matches!(Database::open(node, schema(), config), Err(haplak_db::Error::Format(99))));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The child process of `killed_mid_apply_it_resumes_exactly`: writes as fast as it can
/// from four threads until it is killed. Does nothing in an ordinary test run.
#[test]
fn crash_child() {
    let (Ok(dir), Ok(port)) = (std::env::var("HAPLAK_DB_CRASH_DIR"), std::env::var("HAPLAK_DB_CRASH_PORT")) else { return };
    let dir = std::path::PathBuf::from(dir);
    let db = std::sync::Arc::new(open(&dir, port.parse().unwrap()));
    std::fs::write(dir.join("ready"), b"").unwrap();
    let round = std::process::id();
    std::thread::scope(|s| {
        for w in 0..4u64 {
            let db = db.clone();
            s.spawn(move || {
                let mut rng = Rng(round as u64 * 31 + w);
                for n in 0..=u64::MAX {
                    let program: Vec<Op> = (0..1 + rng.below(3)).map(|_| rng.op()).collect();
                    let Ok(snap) = db.snapshot() else { continue };
                    if let Ok(Some(e)) = run(&program, &snap) {
                        drop(snap);
                        let _ = db.submit(&e, &format!("{round}.{w}.{n}"));
                    }
                }
            });
        }
    });
}

#[test]
fn killed_mid_apply_it_resumes_exactly() {
    let dir = temp_dir("crash");
    let port = free_port();
    let exe = std::env::current_exe().unwrap();
    let mut rng = Rng(5);
    let mut last_len = 0;
    for round in 0..4 {
        let _ = std::fs::remove_file(dir.join("ready"));
        let mut child = std::process::Command::new(&exe)
            .args(["crash_child", "--exact", "--nocapture", "--test-threads=1"])
            .env("HAPLAK_DB_CRASH_DIR", &dir)
            .env("HAPLAK_DB_CRASH_PORT", port.to_string())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !dir.join("ready").exists() {
            assert!(start.elapsed() < Duration::from_secs(20), "round {round}: the child did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Kill it at a random moment while it writes (SIGKILL: no clean shutdown).
        std::thread::sleep(Duration::from_millis(150 + rng.below(600)));
        child.kill().unwrap();
        child.wait().unwrap();

        // Reopen: the database must catch up with the log and hold exactly what a fresh
        // replay of the log gives.
        let db = open(&dir, port);
        let reopened_at = db.applied().0;
        let len = db.node().entries().len() as u64;
        eprintln!("round {round}: log {len} slots; the database reopened at slot {reopened_at}, so {} replayed", len - reopened_at);
        assert!(len > last_len, "round {round}: the child wrote nothing");
        last_len = len;
        db.wait_applied(len, Duration::from_secs(30)).unwrap();
        let expected = replay_log(db.node());
        let snap = db.snapshot().unwrap();
        assert_eq!(snap.applied_index(), expected.applied_index(), "round {round}");
        assert_eq!(contents(&snap), contents(&expected), "round {round}: the database differs from its log");
        drop(snap);
        db.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Keys compare as values in the database too (a quick check through redb's ordering).
#[test]
fn scans_come_back_in_key_order() {
    let dir = temp_dir("order");
    let db = open(&dir, free_port());
    for k in [5u32, 1, 4, 2, 3] {
        db.submit(&build(&db, &[Op::Blind(k, k as i64)]), &format!("k{k}")).unwrap();
    }
    let snap = db.snapshot().unwrap();
    let keys: Vec<_> = snap.scan(ITEM, &haplak_db::KeyRange::all()).into_iter().map(|(k, _)| k).collect();
    assert_eq!(keys, [1u32, 2, 3, 4, 5].map(|k| k.to_key()));
    drop(snap);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
