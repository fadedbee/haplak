//! Random concurrent transactions, decided in a random order,
//! give identical stores on every node, and the committed ones are serialisable: each does
//! exactly what it would have done had it run alone at its position in the log.
//!
//! Transactions are small programs (increment a counter, copy a row, count by tag, sum a
//! table, insert, remove, set a unique email address...). Each runs against a snapshot that
//! lags the log by a random amount, as on a node that is behind or slow, and is decided
//! later, in a random order, so transactions really are concurrent and many conflict.

mod common;

use haplak_db::pure::memstore::MemStore;
use haplak_db::pure::store::Snapshot;
use haplak_db::{apply, KeyRange, Outcome, RawTx};
use common::*;

#[derive(Default)]
struct Stats {
    committed: usize,
    conflicts: usize,
    unique: usize,
    refused: usize,
}

fn simulate(seed: u64, stats: &mut Stats) {
    let steps = 60 + Rng(seed ^ 0x5eed).below(60);
    let (log, history, refused) = random_log(seed, steps);
    stats.refused += refused;
    let store = history.last().unwrap().clone();

    // Every node applying the same log reaches the same state and the same outcomes.
    for _ in 0..3 {
        let mut replica = MemStore::with_schema(&schema());
        for (i, (e, _, outcome)) in log.iter().enumerate() {
            assert_eq!(&apply(&mut replica, i as u64, slot_time(i), e), outcome, "seed {seed}: outcome of {i}");
        }
        assert_eq!(replica, store, "seed {seed}: replicas differ");
    }

    for (i, (e, program, outcome)) in log.iter().enumerate() {
        let (before, after) = (&history[i], &history[i + 1]);
        match outcome {
            // Serialisable: run alone at its position, it does exactly what it did.
            Outcome::Committed => {
                stats.committed += 1;
                let again = run(program, before).unwrap_or_else(|err| panic!("seed {seed}: {i} committed, but alone it refuses: {err:?}"));
                assert_eq!(again.map(|a| a.writes), Some(e.writes.clone()), "seed {seed}: {i} is not serialisable");
            }
            Outcome::Conflict { .. } | Outcome::UniqueViolation { .. } => {
                if matches!(outcome, Outcome::Conflict { .. }) { stats.conflicts += 1 } else { stats.unique += 1 }
                assert_eq!(contents(before), contents(after), "seed {seed}: aborted {i} changed something");
            }
            Outcome::Expired => panic!("seed {seed}: {i} expired, but nothing here says until when it counts"),
            Outcome::Invalid { reason } => panic!("seed {seed}: {i} invalid: {reason}"),
            Outcome::SchemaMismatch { .. } => panic!("seed {seed}: {i} is not a schema transaction"),
            Outcome::Dangling { .. } => panic!("seed {seed}: {i} dangles, but this schema checks no references"),
            Outcome::SumOverflow { sum, .. } => panic!("seed {seed}: {i} overflows {sum}, but its values are small i64s, whose totals are i128s"),
            Outcome::BelowSum { sum, .. } | Outcome::AboveSum { sum, .. } => panic!("seed {seed}: {i} breaks a bound on {sum}, but this schema has none"),
        }
    }

    store.check_indexes().unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    event_times(&store).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    let emails = store.index_scan(USER, "email", &KeyRange::all());
    let mut seen = std::collections::BTreeSet::new();
    assert!(emails.iter().all(|(e, _)| seen.insert(e.clone())), "seed {seed}: an email has two users");
    assert_eq!(store.applied_index(), log.len() as u64);
}

#[test]
fn concurrent_transactions_are_serialisable_and_replicas_agree() {
    let mut stats = Stats::default();
    for seed in 0..400 {
        simulate(seed, &mut stats);
    }
    // The test only means something if every path is taken, and often.
    assert!(
        stats.committed > 5_000 && stats.conflicts > 2_000 && stats.unique > 50 && stats.refused > 500,
        "committed {}, conflicts {}, unique violations {}, refused {}",
        stats.committed,
        stats.conflicts,
        stats.unique,
        stats.refused
    );
    eprintln!(
        "400 seeds: {} committed, {} conflicts, {} unique violations, {} refused before submitting",
        stats.committed, stats.conflicts, stats.unique, stats.refused
    );
}

/// A blind write never conflicts, and the last writer wins.
#[test]
fn blind_writes_do_not_conflict() {
    let base = MemStore::with_schema(&schema());
    let a = run(&[Op::Blind(1, 10)], &base).unwrap().unwrap();
    let b = run(&[Op::Blind(1, 20)], &base).unwrap().unwrap();
    let mut s = MemStore::with_schema(&schema());
    assert_eq!(apply(&mut s, 0, 0, &a), Outcome::Committed);
    assert_eq!(apply(&mut s, 1, 0, &b), Outcome::Committed);
    let mut t = RawTx::new(&s);
    assert_eq!(read_item(&mut t, 1), Some(Item { n: 20, tag: 1 }));
}

/// Two increments from the same snapshot: one commits, the other conflicts, so no update
/// is lost.
#[test]
fn no_lost_updates() {
    let mut s = MemStore::with_schema(&schema());
    let first = run(&[Op::Incr(1)], &s).unwrap().unwrap();
    apply(&mut s, 0, 0, &first);
    let snap = s.clone();
    let a = run(&[Op::Incr(1)], &snap).unwrap().unwrap();
    let b = run(&[Op::Incr(1)], &snap).unwrap().unwrap();
    assert_eq!(apply(&mut s, 1, 0, &a), Outcome::Committed);
    assert!(matches!(apply(&mut s, 2, 0, &b), Outcome::Conflict { .. }));
    let retry = run(&[Op::Incr(1)], &s.clone()).unwrap().unwrap();
    assert_eq!(apply(&mut s, 3, 0, &retry), Outcome::Committed);
    let mut t = RawTx::new(&s);
    assert_eq!(read_item(&mut t, 1).map(|i| i.n), Some(3));
}
