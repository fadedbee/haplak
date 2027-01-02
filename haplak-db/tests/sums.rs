//! Sums: declared on fields and on the model's line, kept by every write, read without reading
//! rows, conflicting only when the total read has changed, built by a migration when a new
//! version adds one, and the same on every node.

mod common;

use common::{free_port, single_node, temp_dir, three, wait_until};
use haplak_db::{Database, DbConfig, Error, Freshness, Models, Ref};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Customer {
    #[primary_key]
    id: u64,
    name: String,
}

mod v1 {
    use super::Customer;
    use haplak_db::Ref;
    use serde::{Deserialize, Serialize};

    #[haplak_db::model(table_id = 2, version = 1, sum(of = total_pence, by = customer, name = "spent"))]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Order {
        #[primary_key]
        pub id: u64,
        #[index]
        pub day: u32,
        pub customer: Ref<Customer>,
        #[sum]
        #[sum(by = day)]
        pub total_pence: i64,
        /// Most orders have no tip: `None` adds nothing.
        #[sum]
        pub tip_pence: Option<u16>,
    }
}

mod v2 {
    use super::Customer;
    use haplak_db::Ref;
    use serde::{Deserialize, Serialize};

    /// Adds a sum of what a function makes of the row, and drops the tips' sum.
    #[haplak_db::model(table_id = 2, version = 2, sum(of = total_pence, by = customer, name = "spent"), sum(value = Order::with_tip, by = day, name = "taken"))]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Order {
        #[primary_key]
        pub id: u64,
        #[index]
        pub day: u32,
        pub customer: Ref<Customer>,
        #[sum]
        #[sum(by = day)]
        pub total_pence: i64,
        pub tip_pence: Option<u16>,
    }

    impl Order {
        pub fn with_tip(&self) -> i64 {
            self.total_pence + i64::from(self.tip_pence.unwrap_or(0))
        }
    }
}

use v1::{Order, OrderSum};

fn ann() -> Customer {
    Customer { id: 1, name: "Ann".into() }
}

fn bob() -> Customer {
    Customer { id: 2, name: "Bob".into() }
}

fn order(id: u64, day: u32, who: &Customer, pence: i64, tip: Option<u16>) -> Order {
    Order { id, day, customer: Ref::of(who), total_pence: pence, tip_pence: tip }
}

fn models<O: haplak_db::Model>() -> Models {
    Models::new().define::<Customer>().unwrap().define::<O>().unwrap().reads_older::<O>()
}

fn open<O: haplak_db::Model>(dir: &std::path::Path, port: u16) -> Database {
    Database::open(single_node(dir, port), models::<O>(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap()
}

/// The whole table's totals (the tips', of a `u16`, a `u64`), each day's and each customer's.
fn totals(db: &Database) -> (i128, u64, i128, i128, i128, i128) {
    db.read(Freshness::Local, |tx| {
        Ok((
            tx.sum(OrderSum::total_pence)?,
            tx.sum(OrderSum::tip_pence)?,
            tx.sum_by(OrderSum::total_pence_by_day, &1)?,
            tx.sum_by(OrderSum::total_pence_by_day, &2)?,
            tx.sum_by(OrderSum::spent, &Ref::of(&ann()))?,
            tx.sum_by(OrderSum::spent, &Ref::of(&bob()))?,
        ))
    })
    .unwrap()
}

#[test]
fn sums_follow_every_write_and_are_read_without_reading_rows() {
    let dir = temp_dir("sums");
    let db = open::<Order>(&dir, free_port());
    db.write(|tx| {
        tx.insert(ann())?;
        tx.insert(bob())?;
        tx.insert(order(1, 1, &ann(), 1250, None))?;
        tx.insert(order(2, 1, &bob(), 800, Some(100)))?;
        tx.insert(order(3, 2, &ann(), 400, None))
    })
    .unwrap();
    assert_eq!(totals(&db), (2450, 100, 2050, 400, 1650, 800));
    // An update moving an order to another day and customer, with another total.
    db.write(|tx| tx.update(order(1, 2, &bob(), 1000, Some(50)))).unwrap();
    assert_eq!(totals(&db), (2200, 150, 800, 1400, 400, 1800));
    // A transaction sees its own writes in the totals.
    let seen = db
        .write(|tx| {
            tx.delete::<Order, _>(&2)?;
            tx.insert(order(4, 2, &ann(), 5, None))?;
            Ok((tx.sum(OrderSum::total_pence)?, tx.sum_by(OrderSum::total_pence_by_day, &1)?, tx.sum_by(OrderSum::total_pence_by_day, &2)?))
        })
        .unwrap()
        .value;
    assert_eq!(seen, (1405, 0, 1405));
    assert_eq!(totals(&db), (1405, 50, 0, 1405, 405, 1000));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn groups_list_each_key_with_its_count_and_each_group_with_its_total() {
    let dir = temp_dir("sums-groups");
    let db = open::<Order>(&dir, free_port());
    db.write(|tx| {
        tx.insert(ann())?;
        tx.insert(bob())?;
        for (id, day, pence) in [(1, 3, 100), (2, 3, 50), (3, 5, 70), (4, 8, 10), (5, 9, 1)] {
            let who = if id % 2 == 0 { bob() } else { ann() };
            tx.insert(order(id, day, &who, pence, None))?;
        }
        Ok(())
    })
    .unwrap();
    let day = v1::OrderIndex::day;
    let (groups, page, sums, spent) = db
        .read(Freshness::Local, |tx| {
            Ok((
                tx.count_each(day, .., 10)?,
                tx.count_each(day, 4..9, 2)?,
                tx.sum_each(OrderSum::total_pence_by_day, 4.., 10)?,
                tx.sum_each(OrderSum::spent, .., 10)?,
            ))
        })
        .unwrap();
    assert_eq!(groups, vec![(3, 2), (5, 1), (8, 1), (9, 1)]);
    assert_eq!(page, vec![(5, 1), (8, 1)]);
    assert_eq!(sums, vec![(5, 70), (8, 10), (9, 1)]);
    assert_eq!(spent, vec![(Ref::of(&ann()), 171), (Ref::of(&bob()), 60)]);
    // A transaction's own writes count: a day emptied goes, a new one comes, and the page is
    // cut after them.
    let seen = db
        .write(|tx| {
            tx.delete::<Order, _>(&3)?;
            tx.insert(order(6, 4, &ann(), 30, None))?;
            tx.update(order(1, 3, &ann(), 400, None))?;
            Ok((tx.count_each(day, .., 3)?, tx.sum_each(OrderSum::total_pence_by_day, .., 3)?))
        })
        .unwrap()
        .value;
    assert_eq!(seen, (vec![(3, 2), (4, 1), (8, 1)], vec![(3, 450), (4, 30), (8, 10)]));
    assert_eq!(db.read(Freshness::Local, |tx| tx.sum_each(OrderSum::total_pence_by_day, .., 10)).unwrap(), vec![(3, 450), (4, 30), (8, 10), (9, 1)]);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Note {
    #[primary_key]
    id: u64,
    text: String,
}

#[test]
fn reading_a_total_conflicts_only_when_it_changes() {
    let dir = temp_dir("sums-conflicts");
    let models = models::<Order>().define::<Note>().unwrap();
    let db = Database::open(single_node(&dir, free_port()), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    db.write(|tx| {
        tx.insert(ann())?;
        tx.insert(order(1, 1, &ann(), 100, None))
    })
    .unwrap();
    // A write that reads day 1's takings, while another transaction changes something.
    let runs_with = |change: Order| {
        let mut runs = 0;
        let seen = db
            .write(|tx| {
                runs += 1;
                let day = tx.sum_by(OrderSum::total_pence_by_day, &1)?;
                if runs == 1 {
                    db.write(|other| other.put(change.clone()))?;
                }
                tx.put(Note { id: runs, text: format!("day 1: {day}") })?;
                Ok::<_, Error>(day)
            })
            .unwrap();
        (runs, seen.value)
    };
    // Another day's order, or an order of day 1 changing in a way that leaves the total.
    assert_eq!(runs_with(order(2, 2, &ann(), 999, None)), (1, 100));
    assert_eq!(runs_with(order(1, 1, &ann(), 100, Some(20))), (1, 100), "the tip isn't in this total");
    // A new order on day 1 changes it.
    assert_eq!(runs_with(order(3, 1, &ann(), 50, None)), (2, 150));

    // Two transactions adding to one total both commit, without running again.
    let runs = AtomicUsize::new(0);
    let adding = |id: u64| {
        db.write(|tx| {
            runs.fetch_add(1, Ordering::SeqCst);
            if id == 10 {
                db.write(|other| {
                    runs.fetch_add(1, Ordering::SeqCst);
                    other.insert(order(11, 1, &ann(), 7, None))
                })?;
            }
            tx.insert(order(id, 1, &ann(), 7, None))
        })
        .unwrap()
    };
    adding(10);
    assert_eq!(runs.load(Ordering::SeqCst), 2, "neither ran again");
    assert_eq!(db.read(Freshness::Local, |tx| tx.sum_by(OrderSum::total_pence_by_day, &1)).unwrap(), 164);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_sum_added_to_a_live_table_builds_then_serves() {
    let dir = temp_dir("sums-migrate");
    let port = free_port();
    let db = open::<Order>(&dir, port);
    db.write(|tx| {
        tx.insert(ann())?;
        (1..=150).try_for_each(|i| tx.insert(order(i, (i % 2) as u32 + 1, &ann(), 10, Some(1))))
    })
    .unwrap();
    db.shutdown().unwrap();

    // Version 2 opens: "taken" is building, and refused; the sums it kept go on.
    let db = open::<v2::Order>(&dir, port);
    let taken = |db: &Database, day: u32| db.read(Freshness::Local, |tx| tx.sum_by(v2::OrderSum::taken, &day));
    assert_eq!(taken(&db, 1), Err(Error::SumBuilding { model: "Order".into(), sum: "taken".into() }));
    assert_eq!(db.read(Freshness::Local, |tx| tx.sum(v2::OrderSum::total_pence)).unwrap(), 1500);
    // Writing goes on meanwhile, as version 2.
    db.write(|tx| tx.insert(v2::Order { id: 1_000, day: 1, customer: Ref::of(&ann()), total_pence: 5, tip_pence: Some(2) })).unwrap();

    let m = db.migrate::<v2::Order>().unwrap();
    assert_eq!(m.rows, 150);
    // 75 orders each day of 10 pence and a 1 penny tip, and the new one on day 1.
    assert_eq!((taken(&db, 1).unwrap(), taken(&db, 2).unwrap()), (75 * 11 + 7, 75 * 11));
    assert_eq!(db.read(Freshness::Local, |tx| tx.sum(v2::OrderSum::total_pence)).unwrap(), 1505);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn three_nodes_adding_to_one_total_agree_and_none_conflicts() {
    let (dir, _peers, dbs) = three("sums-cluster", models::<Order>());
    dbs[0].write(|tx| tx.insert(ann())).unwrap();
    // Each node has the customer before it writes orders referring to her.
    for db in &dbs {
        wait_until(30, "every node has the customer", || db.read(Freshness::Local, |tx| tx.get::<Customer, _>(&1)).unwrap().is_some());
    }
    let runs = AtomicUsize::new(0);
    let per_node = 10u64;
    std::thread::scope(|s| {
        for (n, db) in dbs.iter().enumerate() {
            let runs = &runs;
            s.spawn(move || {
                for i in 0..per_node {
                    let id = 100 * n as u64 + i;
                    db.write(|tx| {
                        runs.fetch_add(1, Ordering::SeqCst);
                        tx.insert(order(id, 1, &ann(), 3, None))
                    })
                    .unwrap();
                }
            });
        }
    });
    assert_eq!(runs.load(Ordering::SeqCst), 3 * per_node as usize, "no order ran twice");
    let want = 3 * per_node as i128 * 3;
    for db in &dbs {
        wait_until(30, "every node has every order", || db.read(Freshness::Local, |tx| tx.sum_by(OrderSum::total_pence_by_day, &1)).unwrap() == want);
    }
    // Stopped at the same slot, their files hold the same totals.
    let slot = dbs.iter().map(|db| db.applied().0).max().unwrap();
    for db in &dbs {
        wait_until(30, "every node is at the same slot", || db.applied().0 >= slot);
    }
    for db in &dbs {
        common::stop_node(db);
    }
    drop(dbs);
    let files: Vec<_> = (0..3).map(|i| common::db_config(&dir, i).path).collect();
    let verified = haplak_db::verify::verify(&files).unwrap();
    assert!(verified.agree(), "{}", verified.report());
    let _ = std::fs::remove_dir_all(dir);
}

/// Counted in `u8`s, so its total is a `u64`.
#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Tally {
    #[primary_key]
    id: u32,
    #[sum]
    n: u8,
    #[sum]
    change: i16,
}

#[test]
fn totals_are_wider_than_their_fields() {
    let dir = temp_dir("sums-wider");
    let models = Models::new().define::<Tally>().unwrap();
    let db = Database::open(single_node(&dir, free_port()), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    db.write(|tx| (1..=300).try_for_each(|id| tx.insert(Tally { id, n: 255, change: i16::MIN }).map(drop))).unwrap();
    let (n, change): (u64, i64) = db.read(Freshness::Local, |tx| Ok((tx.sum(TallySum::n)?, tx.sum(TallySum::change)?))).unwrap();
    assert_eq!((n, change), (76_500, -9_830_400));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// A model implemented by hand, with a sum of `u128`s. `#[haplak_db::model]` refuses one, as
/// its total is a `u128` too, but only such a total can be overflowed by few enough rows to
/// test what then happens.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Huge {
    id: u32,
    n: u128,
}

impl haplak_db::Model for Huge {
    const TABLE_ID: u32 = 4;
    const NAME: &'static str = "Huge";
    const VERSION: u32 = 1;
    const ENCODING: haplak_db::Encoding = haplak_db::Encoding::Json;
    type Key = u32;
    fn primary_key(&self) -> u32 {
        self.id
    }
    fn index_keys(&self) -> Vec<haplak_db::IndexKey> {
        Vec::new()
    }
    fn indexes() -> &'static [(&'static str, bool)] {
        &[]
    }
    fn sum_defs() -> Vec<(String, haplak_db::SumDef)> {
        vec![("n".into(), haplak_db::SumDef { by: None, over: None, building: false, of: haplak_db::IntType::U128, at_least: None, at_most: None })]
    }
    fn sum_values(&self) -> std::collections::BTreeMap<String, haplak_db::Amount> {
        [("n".to_string(), self.n.into())].into()
    }
}

#[test]
fn a_write_that_would_overflow_a_total_is_refused_with_its_own_error() {
    const N: haplak_db::Sum<Huge, (), u128> = haplak_db::Sum::new("n", None);
    let dir = temp_dir("sums-overflow");
    let models = Models::new().define::<Huge>().unwrap();
    let db = Database::open(single_node(&dir, free_port()), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    let total = |db: &Database| db.read(Freshness::Local, |tx| tx.sum(N)).unwrap();
    db.write(|tx| {
        tx.insert(Huge { id: 1, n: u128::MAX - 5 })?;
        tx.insert(Huge { id: 2, n: 5 })
    })
    .unwrap();
    assert_eq!(total(&db), u128::MAX);
    let over = db.write(|tx| tx.insert(Huge { id: 3, n: 1 })).err();
    assert!(matches!(&over, Some(Error::SumOverflow { model, sum }) if model == "Huge" && sum == "n"), "{over:?}");
    assert_eq!(total(&db), u128::MAX, "nothing written");
    // Room made in the same write is room.
    db.write(|tx| {
        tx.insert(Huge { id: 3, n: 1 })?;
        tx.update(Huge { id: 1, n: u128::MAX - 6 })
    })
    .unwrap();
    assert_eq!(total(&db), u128::MAX);
}
