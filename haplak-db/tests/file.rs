//! The database file (the billion-row plan's fixes 1 and 2): compacting it offline keeps
//! what is left; opening never compacts it, but reports how much is free; `haplak-db
//! compact-file` compacts a stopped node's file but not one in use; and after a crash, the
//! file reopens without redb's full repair (every durable commit saves its allocator state).

mod common;

use haplak_db::file::{compact_file, space};
use haplak_db::{Database, DbConfig, Models};
use common::{free_port, single_node, temp_dir};
use redb::{ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// A table of the application's own (haplak-db leaves it alone).
const BLOAT: TableDefinition<u64, &[u8]> = TableDefinition::new("app:bloat");

/// Writes 32 MiB into `path`'s bloat table, then deletes all but the last row (each
/// durably), leaving the file large and mostly free: free pages at a file's end are
/// truncated on commit, so the last row (written last, near the end) holds the rest open.
fn bloat(path: &Path) {
    let db = redb::Database::create(path).unwrap();
    let value = vec![7u8; 64 << 10];
    let txn = db.begin_write().unwrap();
    {
        let mut t = txn.open_table(BLOAT).unwrap();
        for k in 0..512u64 {
            t.insert(k, value.as_slice()).unwrap();
        }
    }
    txn.commit().unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut t = txn.open_table(BLOAT).unwrap();
        for k in 0..511u64 {
            t.remove(k).unwrap();
        }
    }
    txn.commit().unwrap();
    // A second commit, so the pages the deletion freed are free in the durable state too.
    db.begin_write().unwrap().commit().unwrap();
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).unwrap().len()
}

#[test]
fn a_mostly_free_file_is_compacted_and_keeps_its_rows() {
    let dir = temp_dir("file-compact");
    let path = dir.join("db.redb");
    bloat(&path);
    let mut db = redb::Database::open(&path).unwrap();
    let (before, after) = compact_file(&mut db, &path, false).unwrap();
    assert!(before.file_bytes >= 32 << 20, "{before:?}");
    assert!(before.free_percent() > 90, "deleting nearly every row leaves the file nearly all free: {before:?}");
    assert!(after.file_bytes < 8 << 20, "{after:?}");
    assert_eq!(file_len(&path), after.file_bytes);
    assert_eq!(space(&db, &path).unwrap(), after);
    // What was left is still there.
    let txn = db.begin_read().unwrap();
    let t = txn.open_table(BLOAT).unwrap();
    assert_eq!(t.len().unwrap(), 1);
    assert_eq!(t.get(511).unwrap().unwrap().value().len(), 64 << 10);
    drop((t, txn));
    // Compacting again (maximum, this time) does no harm.
    compact_file(&mut db, &path, true).unwrap();
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Note {
    #[primary_key]
    id: u64,
    text: String,
}

fn models() -> Models {
    Models::new().define::<Note>().unwrap()
}

#[test]
fn opening_never_compacts_but_reports_the_free_share() {
    let dir = temp_dir("file-open");
    let path = dir.join("db.redb");
    let config = DbConfig { path: path.clone(), ..DbConfig::default() };
    let port = free_port();
    let db = Database::open(single_node(&dir, port), models(), config.clone()).unwrap();
    db.write(|tx| tx.insert(Note { id: 1, text: "kept".into() })).unwrap();
    db.shutdown().unwrap();
    bloat(&path);
    let len = file_len(&path);
    assert!(len >= 32 << 20);

    let db = Database::open(single_node(&dir, port), models(), config).unwrap();
    assert!(file_len(&path) >= len, "opening left the file as it was");
    let space = db.file_space().unwrap();
    assert!(space.free_percent() > 90, "{space:?}");
    let note = db.read(haplak_db::Freshness::Local, |tx| tx.get::<Note, _>(&1u64)).unwrap();
    assert_eq!(note.map(|n| n.text).as_deref(), Some("kept"));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_command_compacts_a_stopped_nodes_file_but_not_one_in_use() {
    let dir = temp_dir("file-cli");
    let path = dir.join("db.redb");
    bloat(&path);
    assert!(file_len(&path) >= 32 << 20);
    let run = || Command::new(env!("CARGO_BIN_EXE_haplak-db")).arg("compact-file").arg(&path).output().unwrap();

    let in_use = redb::Database::open(&path).unwrap();
    let out = run();
    assert!(!out.status.success(), "a file in use is refused");
    assert!(String::from_utf8_lossy(&out.stderr).contains("is its node still running?"));
    drop(in_use);

    let out = run();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("became") && said.contains("% free"), "{said}");
    assert!(file_len(&path) < 8 << 20);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Where the crashing child writes, and how (`database`: through haplak-db; `plain`: a
/// durable redb commit without quick-repair, as haplak-db made before).
const CRASH_DIR: &str = "HAPLAK_DB_CRASH_DIR";
const CRASH_HOW: &str = "HAPLAK_DB_CRASH_HOW";

/// Run only as the child of `a_crash_needs_no_full_repair`: writes, waits for a durable
/// commit, then dies without closing anything.
#[test]
#[ignore = "the crash test's child process"]
fn crash_child() {
    let Ok(dir) = std::env::var(CRASH_DIR) else { return };
    let dir = Path::new(&dir);
    let path = dir.join("db.redb");
    if std::env::var(CRASH_HOW).as_deref() == Ok("plain") {
        let db = redb::Database::create(&path).unwrap();
        let value = vec![7u8; 64 << 10];
        for round in 0..4u64 {
            let txn = db.begin_write().unwrap();
            {
                let mut t = txn.open_table(BLOAT).unwrap();
                for k in 0..128u64 {
                    if round % 2 == 0 {
                        t.insert(k, value.as_slice()).unwrap();
                    } else if k % 2 == 0 {
                        t.remove(k).unwrap();
                    }
                }
            }
            txn.commit().unwrap();
        }
    } else {
        let config = DbConfig { path, durable_every_ms: 20, ..DbConfig::default() };
        let db = Database::open(single_node(dir, free_port()), models(), config).unwrap();
        for id in 0..20 {
            db.write(|tx| tx.insert(Note { id, text: "x".repeat(1_000) })).unwrap();
        }
        // Long enough for the applier's next durable commit.
        std::thread::sleep(Duration::from_millis(300));
    }
    std::process::abort();
}

/// Whether the file at `path` opens without a full repair (a repair callback that aborts
/// is never called).
fn opens_without_repair(path: &Path) -> bool {
    match redb::Builder::new().set_repair_callback(|s| s.abort()).open(path) {
        Ok(_) => true,
        Err(redb::DatabaseError::RepairAborted) => false,
        Err(e) => panic!("opening {}: {e}", path.display()),
    }
}

fn crash(dir: &Path, how: &str) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["crash_child", "--exact", "--ignored", "--nocapture"])
        .env(CRASH_DIR, dir)
        .env(CRASH_HOW, how)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success(), "the child crashed");
}

/// haplak-db's durable commits save redb's allocator state (quick-repair), which redb
/// documents as what spares a full repair after a crash. (Found on 2026-12-05: redb 5.0.1
/// also reopened files whose durable commits were plain without one, after a process
/// crash, as `plain` shows; a power loss can't be tested here. So the test checks that
/// haplak-db's file reopens at once, and only reports the plain case.)
#[test]
fn a_crash_needs_no_full_repair() {
    let dir = temp_dir("file-crash-plain");
    crash(&dir, "plain");
    eprintln!("plain durable commits, then a crash: opens without a full repair: {}", opens_without_repair(&dir.join("db.redb")));
    let _ = std::fs::remove_dir_all(&dir);

    // haplak-db's durable commits save the allocator state, so its file reopens at once.
    let dir = temp_dir("file-crash");
    crash(&dir, "database");
    assert!(opens_without_repair(&dir.join("db.redb")), "after a crash, haplak-db's file needs no full repair");
    let _ = std::fs::remove_dir_all(&dir);
}
