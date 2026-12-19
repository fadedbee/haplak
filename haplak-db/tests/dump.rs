//! Dumps (compaction's step 3): deterministic, so two databases driven by the same log
//! write the same bytes; an imported dump dumps back to the same bytes; and a database
//! started from a dump part-way, then driven by the rest of the log, ends where one
//! driven by all of it does.

mod common;

use haplak_db::core::dump::Header;
use haplak_db::dump::{import_dump, state_hash, write_dump};
use haplak_db::core::store::Store;
use haplak_db::store_redb::{RedbStore, DB_FORMAT, FORMAT_KEY};
use haplak_db::apply;
use common::*;
use redb::{Database, Durability};
use std::path::PathBuf;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-db-dump-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A new database file with the tests' schema recorded.
fn new_db(path: &std::path::Path) -> Database {
    let db = Database::create(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut store = RedbStore::new(&txn);
        store.set_meta(FORMAT_KEY, DB_FORMAT);
        for (id, def) in schema().models {
            store.define(id, def);
        }
    }
    txn.commit().unwrap();
    db
}

/// Applies commands `from..to` of `log` to `db`, `per` to a redb transaction, the last
/// durable.
fn drive(db: &Database, log: &Log, from: usize, to: usize, per: usize) {
    let mut i = from;
    while i < to {
        let mut txn = db.begin_write().unwrap();
        if i + per < to {
            txn.set_durability(Durability::None).unwrap();
        }
        {
            let mut store = RedbStore::new(&txn);
            for (e, _, _) in log.iter().skip(i).take(per.min(to - i)) {
                apply(&mut store, i as u64, slot_time(i), e);
                i += 1;
            }
            assert_eq!(store.error(), None);
        }
        txn.commit().unwrap();
    }
}

fn dump_bytes(db: &Database) -> (Vec<u8>, [u8; 32], Header) {
    let mut out = Vec::new();
    let d = write_dump(db, &mut out).unwrap();
    assert_eq!(d.bytes, out.len() as u64);
    (out, d.hash, d.header)
}

#[test]
fn dumps_are_deterministic_and_import_back_to_the_same_bytes() {
    let dir = temp_dir("same");
    for seed in 0..40u64 {
        let (log, _, _) = random_log(seed, 30 + seed % 40);
        let a = new_db(&dir.join(format!("a{seed}.redb")));
        let b = new_db(&dir.join(format!("b{seed}.redb")));
        // The same log, in different transactions.
        drive(&a, &log, 0, log.len(), 1);
        drive(&b, &log, 0, log.len(), 1 + (seed as usize % 7));
        let (da, ha, header) = dump_bytes(&a);
        let (db_, hb, _) = dump_bytes(&b);
        assert_eq!(da, db_, "seed {seed}: the same log, the same dump");
        assert_eq!(ha, hb);
        assert_eq!(header.index, log.len() as u64);
        assert_eq!(state_hash(&a).unwrap().hash, ha, "hashing without writing agrees");

        // Imported, it dumps to the same bytes.
        let file = dir.join(format!("a{seed}.dump"));
        std::fs::write(&file, &da).unwrap();
        let into = dir.join(format!("c{seed}.redb"));
        let imported = import_dump(&file, &into).unwrap();
        assert_eq!(imported.hash, ha);
        let c = Database::open(&into).unwrap();
        assert_eq!(dump_bytes(&c).0, da, "seed {seed}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_database_from_a_dump_part_way_ends_as_one_that_applied_everything() {
    let dir = temp_dir("midway");
    for seed in 0..40u64 {
        let (log, _, _) = random_log(seed ^ 0x5eed, 40 + seed % 30);
        let full = new_db(&dir.join(format!("full{seed}.redb")));
        drive(&full, &log, 0, log.len(), 3);
        // Another applies a prefix, is dumped, and the dump is imported elsewhere, which
        // applies the rest.
        let k = (seed as usize * 7) % log.len();
        let part = new_db(&dir.join(format!("part{seed}.redb")));
        drive(&part, &log, 0, k, 2);
        let file = dir.join(format!("part{seed}.dump"));
        let mut out = std::fs::File::create(&file).unwrap();
        write_dump(&part, &mut out).unwrap();
        drop(out);
        let into = dir.join(format!("rest{seed}.redb"));
        import_dump(&file, &into).unwrap();
        let rest = Database::open(&into).unwrap();
        drive(&rest, &log, k, log.len(), 2);
        assert_eq!(dump_bytes(&rest).0, dump_bytes(&full).0, "seed {seed}: split at {k}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_damaged_dump_is_refused_and_leaves_no_file() {
    let dir = temp_dir("refused");
    let (log, _, _) = random_log(3, 30);
    let a = new_db(&dir.join("a.redb"));
    drive(&a, &log, 0, log.len(), 4);
    let (bytes, _, _) = dump_bytes(&a);
    let into = dir.join("b.redb");
    let file = dir.join("a.dump");
    let mut damaged = bytes.clone();
    let at = damaged.len() / 2;
    damaged[at] ^= 0x40;
    std::fs::write(&file, &damaged).unwrap();
    assert!(import_dump(&file, &into).is_err());
    assert!(!into.exists(), "a damaged dump leaves nothing behind");
    std::fs::write(&file, bytes.iter().copied().take(bytes.len() - 1).collect::<Vec<u8>>()).unwrap();
    assert!(import_dump(&file, &into).is_err(), "a cut dump");
    assert!(!into.exists());
    std::fs::write(&file, &bytes).unwrap();
    import_dump(&file, &into).unwrap();
    assert!(import_dump(&file, &into).is_err(), "never over an existing file");
    let _ = std::fs::remove_dir_all(&dir);
}
