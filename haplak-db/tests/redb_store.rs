//! The redb store behaves exactly as the in-memory one: the same random logs, applied
//! through `RedbStore` with random commit boundaries and durability, give the same
//! outcomes and the same contents, read back through `RedbSnapshot`.

mod common;

use haplak_db::core::store::{Snapshot, Store};
use haplak_db::store_redb::{RedbSnapshot, RedbStore};
use haplak_db::{apply, ToKey, RawTx};
use common::*;
use redb::backends::InMemoryBackend;
use redb::Durability;

/// A database with the tests' schema recorded (as a schema transaction would).
fn with_schema(db: redb::Database) -> redb::Database {
    let txn = db.begin_write().unwrap();
    {
        let mut store = RedbStore::new(&txn);
        for (id, def) in schema().models {
            store.define(id, def);
        }
    }
    txn.commit().unwrap();
    db
}

#[test]
fn redb_matches_the_in_memory_store() {
    let (mut commands, mut totals) = (0, 0);
    for seed in 0..150 {
        let (log, history, _) = random_log(seed, 40 + seed % 50);
        let expected = history.last().unwrap();
        let db = with_schema(redb::Database::builder().create_with_backend(InMemoryBackend::new()).unwrap());
        let mut rng = Rng(seed ^ 0xdb);
        let mut i = 0;
        while i < log.len() {
            // A random number of commands per redb transaction, some durable, some not.
            let n = 1 + rng.below(5) as usize;
            let mut txn = db.begin_write().unwrap();
            if rng.below(2) == 0 {
                txn.set_durability(Durability::None).unwrap();
            }
            {
                let mut store = RedbStore::new(&txn);
                for (e, _, outcome) in log.iter().skip(i).take(n) {
                    assert_eq!(&apply(&mut store, i as u64, slot_time(i), e), outcome, "seed {seed}: command {i}");
                    i += 1;
                }
                assert_eq!(store.error(), None);
            }
            txn.commit().unwrap();
            // A snapshot taken now sees exactly the state after `i` commands.
            let snap = RedbSnapshot::new(&db).unwrap();
            assert_eq!(snap.applied_index(), i as u64);
            assert_eq!(contents(&snap), contents(&history[i]), "seed {seed}: after {i} commands");
        }
        let snap = RedbSnapshot::new(&db).unwrap();
        assert_eq!(contents(&snap), contents(expected), "seed {seed}");
        assert_eq!(snap.error(), None);
        commands += log.len();
        totals += ITEM_SUMS.iter().map(|s| snap.sum_groups(ITEM, s, &haplak_db::KeyRange::all(), usize::MAX).len()).sum::<usize>();
    }
    assert!(commands > 4_000, "{commands} commands");
    assert!(totals > 300, "{totals} sums' totals compared");
}

/// A transaction runs on a redb snapshot exactly as on an in-memory one.
#[test]
fn transactions_run_on_redb_snapshots() {
    let (log, history, _) = random_log(7, 80);
    let db = with_schema(redb::Database::builder().create_with_backend(InMemoryBackend::new()).unwrap());
    let txn = db.begin_write().unwrap();
    {
        let mut store = RedbStore::new(&txn);
        for (i, (e, _, _)) in log.iter().enumerate() {
            apply(&mut store, i as u64, slot_time(i), e);
        }
    }
    txn.commit().unwrap();
    let snap = RedbSnapshot::new(&db).unwrap();
    let mem = history.last().unwrap();
    let mut rng = Rng(99);
    for _ in 0..200 {
        let program: Vec<Op> = (0..1 + rng.below(4)).map(|_| rng.op()).collect();
        assert_eq!(run(&program, &snap), run(&program, mem), "{program:?}");
    }
    // Reads of tables that were never created are simply empty.
    let mut t = RawTx::new(&snap);
    assert_eq!(t.get(77, &1u32.to_key()), None);
    assert!(t.scan(77, &haplak_db::KeyRange::all()).is_empty());
}
