//! Pages of rows that share index keys: a scan starts just after a row (or ends just before
//! one), in either direction, in both stores and beside a transaction's own writes.

mod common;

use common::{free_port, single_node, temp_dir, Rng};
use haplak_db::core::memstore::MemStore;
use haplak_db::core::store::{Snapshot, Store};
use haplak_db::store_redb::{RedbSnapshot, RedbStore};
use haplak_db::core::envelope::End;
use haplak_db::{apply, Database, DbConfig, EntryRange, Error, Event, Freshness, IndexKey, Key, KeyRange, Models, RawTx, Schema, ToKey, Value};
use redb::backends::InMemoryBackend;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const ITEM: u32 = 1;

/// A row with one or two entries in the index: few keys, so most are shared.
fn random_row(rng: &mut Rng) -> (Key, Vec<IndexKey>) {
    let tags: BTreeSet<u64> = (0..1 + rng.below(2)).map(|_| rng.below(4)).collect();
    (rng.below(12).to_key(), tags.iter().map(|t| IndexKey { index: "tag".into(), key: t.to_key() }).collect())
}

/// An entry that may or may not be there.
fn random_entry(rng: &mut Rng) -> Option<(Key, Key)> {
    (rng.below(3) > 0).then(|| (rng.below(5).to_key(), rng.below(13).to_key()))
}

#[test]
fn a_scan_between_any_two_entries_is_the_sorted_entries_between_them() {
    let schema = Schema::new().model(ITEM, "Item", 1, &[("tag", false)]);
    let mut rng = Rng(17);
    let mut part_way = 0;
    for round in 0..120 {
        let empty = MemStore::default();
        let mut t = RawTx::new(&empty);
        for _ in 0..rng.below(20) {
            let (key, tags) = random_row(&mut rng);
            t.put(ITEM, key, Value::Json("1".into()), tags);
        }
        let mut mem = MemStore::with_schema(&schema);
        let db = redb::Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut store = RedbStore::new(&txn);
            for (id, def) in schema.models.clone() {
                store.define(id, def);
            }
            if let Some(e) = t.finish() {
                apply(&mut mem, 0, 0, &e);
                apply(&mut store, 0, 0, &e);
            }
        }
        txn.commit().unwrap();
        let disk = RedbSnapshot::new(&db).unwrap();
        for _ in 0..20 {
            let keys = KeyRange { from: (rng.below(3) == 0).then(|| rng.below(5).to_key()), to: (rng.below(3) == 0).then(|| rng.below(5).to_key()) };
            let (from, to) = (random_entry(&mut rng), random_entry(&mut rng));
            let range = EntryRange::new(keys.clone(), from.clone(), to.clone());
            let limit = rng.below(8) as usize;
            let within = |e: &(Key, Key)| keys.contains(&e.0) && from.as_ref().is_none_or(|f| e >= f) && to.as_ref().is_none_or(|t| e < t);
            let expect = |mut all: Vec<(Key, Key)>, last: bool| {
                all.retain(within);
                if last {
                    all.reverse();
                }
                all.truncate(limit);
                all
            };
            let all = mem.index_scan(ITEM, "tag", &KeyRange::all());
            part_way += usize::from(from.as_ref().is_some_and(|f| all.iter().any(|e| e.0 == f.0 && e < f) && all.iter().any(|e| e.0 == f.0 && e >= f)));
            let what = format!("round {round}: {range:?}, {limit}");
            assert_eq!(mem.index_scan_first(ITEM, "tag", &range, limit), expect(all.clone(), false), "{what}");
            // As the applier reads them, to check an edge.
            let check = db.begin_write().unwrap();
            {
                let store = RedbStore::new(&check);
                for (end, last) in [(End::First, false), (End::Last, true)] {
                    assert_eq!(Store::edge_entries(&mem, ITEM, "tag", &range, end, limit), expect(all.clone(), last), "{what}, {end:?}");
                    assert_eq!(store.edge_entries(ITEM, "tag", &range, end, limit), expect(all.clone(), last), "{what}, {end:?}");
                    let mut rows: Vec<Key> = mem.scan(ITEM, &keys).into_iter().map(|(k, _)| k).collect();
                    if last {
                        rows.reverse();
                    }
                    rows.truncate(limit);
                    assert_eq!(Store::edge_keys(&mem, ITEM, &keys, end, limit), rows, "{what}, {end:?}");
                    assert_eq!(store.edge_keys(ITEM, &keys, end, limit), rows, "{what}, {end:?}");
                }
            }
            check.abort().unwrap();
            assert_eq!(disk.index_scan_first(ITEM, "tag", &range, limit), expect(all.clone(), false), "{what}");
            assert_eq!(mem.index_scan_last(ITEM, "tag", &range, limit), expect(all.clone(), true), "{what}");
            assert_eq!(disk.index_scan_last(ITEM, "tag", &range, limit), expect(all, true), "{what}");

            // As a transaction sees it, its own writes included.
            let mut t = RawTx::new(&disk);
            for _ in 0..rng.below(4) {
                let (key, tags) = random_row(&mut rng);
                if rng.below(2) == 0 {
                    t.put(ITEM, key, Value::Json("2".into()), tags);
                } else {
                    let _ = t.remove(ITEM, key);
                }
            }
            let entries = |rows: Vec<(Key, Key, _)>| rows.into_iter().map(|(sk, pk, _)| (sk, pk)).collect::<Vec<_>>();
            let all = entries(t.index_scan(ITEM, "tag", &KeyRange::all()));
            assert_eq!(entries(t.index_scan_first(ITEM, "tag", &range, limit)), expect(all.clone(), false), "{what}, with writes");
            assert_eq!(entries(t.index_scan_last(ITEM, "tag", &range, limit)), expect(all, true), "{what}, with writes");
        }
        assert_eq!(disk.error(), None);
    }
    assert!(part_way > 200, "{part_way} scans started part of the way through a key's rows");
}

#[haplak_db::model(table_id = 1, version = 1, index(fields(shop, price)))]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Product {
    #[primary_key]
    id: u64,
    #[index]
    price: u64,
    shop: String,
}

fn ids(rows: Vec<Product>) -> Vec<u64> {
    rows.iter().map(|p| p.id).collect()
}

#[test]
fn every_row_is_on_one_page_though_most_share_a_key() {
    let dir = temp_dir("pages");
    let models = Models::new().define::<Product>().unwrap();
    let db = Database::open(single_node(&dir, free_port()), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    let product = |id, price, shop: &str| Product { id, price, shop: shop.into() };
    db.write(|tx| {
        for id in 1..=7 {
            tx.insert(product(id, 1950, if id % 2 == 0 { "leeds" } else { "york" }))?;
        }
        tx.insert(product(8, 900, "leeds"))?;
        tx.insert(product(9, 2400, "leeds"))
    })
    .unwrap();
    let price = ProductIndex::price;
    db.read(Freshness::Latest, |tx| {
        // Cheapest first, from before the first: ids start at 1.
        let (mut pages, mut last) = (Vec::new(), (0, 0));
        loop {
            let page = tx.first_n_by(price.after(&last.0, &last.1), .., 3)?;
            let Some(end) = page.last() else { break };
            last = (end.price, end.id);
            pages.push(ids(page));
        }
        assert_eq!(pages, [[8, 1, 2], [3, 4, 5], [6, 7, 9]]);
        // Dearest first: the next page ends before the last one shown.
        let first = tx.last_n_by(price, .., 4)?;
        assert_eq!(ids(first), [9, 7, 6, 5]);
        assert_eq!(ids(tx.last_n_by(price.before(&1950, &5), .., 4)?), [4, 3, 2, 1]);
        // Between two rows, and within a range of keys.
        assert_eq!(ids(tx.range_by(price.after(&1950, &2).before(&1950, &6), ..)?), [3, 4, 5]);
        assert_eq!(ids(tx.range_by(price.after(&1950, &5), ..2000)?), [6, 7]);
        assert!(tx.range_by(price.after(&1950, &5), ..1000)?.is_empty(), "it ends before it starts");
        // The row a page ended at may have gone, or never have been.
        assert_eq!(ids(tx.first_n_by(price.after(&1000, &99), .., 1)?), [1]);

        // One key's rows, by their primary keys.
        let same = || price.only(&1950);
        assert_eq!(ids(tx.last_n_by(same(), .., 3)?), [7, 6, 5]);
        assert_eq!(ids(tx.last_n_by(same(), ..5, 3)?), [4, 3, 2]);
        assert_eq!(ids(tx.range_by(same(), 6..)?), [6, 7]);
        assert_eq!(tx.get_by(same(), &4)?.map(|p| p.id), Some(4));
        assert_eq!(tx.get_by(same(), &8)?, None, "it has another price");
        assert_eq!((tx.count_by(price, &1950)?, tx.count_by(same(), &4)?, tx.count_by(same(), &8)?), (7, 1, 0));
        assert_eq!(tx.count_by(price.after(&1950, &5), &1950)?, 2);

        // What is left of an index over several fields.
        let leeds = || ProductIndex::shop_price.starting("leeds");
        assert_eq!(ids(tx.range_by(leeds(), ..)?), [8, 2, 4, 6, 9]);
        assert_eq!(ids(tx.first_n_by(leeds().after(&1950, &2), .., 2)?), [4, 6]);
        assert_eq!(ids(tx.last_n_by(leeds().before(&1950, &4), .., 9)?), [2, 8]);
        Ok(())
    })
    .unwrap();

    // Watched, it's only those rows.
    let mut watch = db.watch_by(price.after(&1950, &5), ..).unwrap();
    db.write(|tx| {
        tx.update(product(5, 1950, "ripon"))?;
        tx.update(product(6, 1950, "ripon")).map(|_| ())
    })
    .unwrap();
    assert!(matches!(watch.try_next(), Some(Ok(Event::Updated { new, .. })) if new.id == 6));
    assert!(watch.try_next().is_none());

    // A page conflicts with a new row in it that another transaction wrote meanwhile.
    let mut runs = 0;
    let seen = db
        .write(|tx| {
            runs += 1;
            let page = tx.first_n_by(price.after(&1950, &6), .., 2)?;
            if runs == 1 {
                db.write(|other| other.insert(product(10, 1950, "york")))?;
            }
            tx.put(product(11, 5000, "york"))?;
            Ok::<_, Error>(ids(page))
        })
        .unwrap();
    assert_eq!((runs, seen.value), (2, vec![7, 10]));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_cheapest_and_a_page_conflict_only_with_what_they_saw() {
    let dir = temp_dir("edges");
    let models = Models::new().define::<Product>().unwrap().define::<Note>().unwrap();
    let db = Database::open(single_node(&dir, free_port()), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    let product = |id, price, shop: &str| Product { id, price, shop: shop.into() };
    db.write(|tx| {
        for (id, price) in [(1, 900), (2, 1950), (3, 2400), (4, 3000)] {
            tx.insert(product(id, price, "leeds"))?;
        }
        Ok(())
    })
    .unwrap();
    let price = ProductIndex::price;
    db.read(Freshness::Latest, |tx| {
        assert_eq!((tx.min_by(price, ..)?, tx.max_by(price, ..)?, tx.min_by(price, 1000..)?, tx.max_by(price, ..2000)?), (Some(900), Some(3000), Some(1950), Some(1950)));
        assert_eq!(tx.min_by(price, 5000..)?, None);
        Ok(())
    })
    .unwrap();

    // Another product's price changing, meanwhile, doesn't make "the cheapest" or the first
    // page run again; a new cheapest does.
    let runs_with = |change: Product| {
        let mut runs = 0;
        let seen = db
            .write(|tx| {
                runs += 1;
                let cheapest = tx.min_by(price, ..)?;
                let page = ids(tx.first_n_by(price, .., 2)?);
                if runs == 1 {
                    db.write(|other| other.put(change.clone()))?;
                }
                tx.put(Note { id: runs, text: format!("{cheapest:?} {page:?}") })?;
                Ok::<_, Error>((cheapest, page))
            })
            .unwrap();
        (runs, seen.value)
    };
    assert_eq!(runs_with(product(4, 3100, "leeds")), (1, (Some(900), vec![1, 2])));
    assert_eq!(runs_with(product(3, 2500, "york")), (1, (Some(900), vec![1, 2])));
    assert_eq!(runs_with(product(5, 500, "york")), (2, (Some(500), vec![5, 1])));
    assert_eq!(runs_with(product(1, 950, "leeds")), (2, (Some(500), vec![5, 1])), "a row on the page changed");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[haplak_db::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Note {
    #[primary_key]
    id: u64,
    text: String,
}
