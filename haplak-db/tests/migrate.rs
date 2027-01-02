//! Migrations: a new version of a model adds an index to a table with rows (it builds until
//! `migrate` has rewritten every older row), changes values with `migrate_from`, and, in a
//! rolling upgrade, finishes only once no node is still writing the older version.

mod common;

use haplak_db::pure::store::Snapshot;
use haplak_db::{Database, DbConfig, Error, Freshness, Models};
use common::{free_port, single_node, temp_dir};

/// The model as first released: no secondary index.
mod v1 {
    use serde::{Deserialize, Serialize};
    #[haplak_db::model(table_id = 1, version = 1, name = "Person")]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Person {
        #[primary_key]
        pub id: u32,
        pub name: String,
    }
}

/// Version 2 adds a city, indexed (older rows read with the default).
mod v2 {
    use serde::{Deserialize, Serialize};
    #[haplak_db::model(table_id = 1, version = 2, name = "Person")]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Person {
        #[primary_key]
        pub id: u32,
        pub name: String,
        #[serde(default)]
        #[index]
        pub city: String,
    }
}

/// Version 3 adds a unique handle, worked out from the name by the migration.
mod v3 {
    use serde::{Deserialize, Serialize};
    #[haplak_db::model(table_id = 1, version = 3, name = "Person")]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Person {
        #[primary_key]
        pub id: u32,
        pub name: String,
        #[index]
        pub city: String,
        #[index(unique)]
        pub handle: String,
    }
}

/// Version 4 only gains a field, with no default, so it can't read an older row as it is.
mod v4 {
    use serde::{Deserialize, Serialize};
    #[haplak_db::model(table_id = 1, version = 4, name = "Person")]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Person {
        #[primary_key]
        pub id: u32,
        pub name: String,
        pub shoe_size: u32,
    }
}

/// Opens with code that reads its older rows as they are.
fn open<M: haplak_db::Model>(dir: &std::path::Path, port: u16) -> Result<Database, Error> {
    open_with(dir, port, Models::new().define::<M>().unwrap().reads_older::<M>())
}

fn open_with(dir: &std::path::Path, port: u16, models: Models) -> Result<Database, Error> {
    Database::open(single_node(dir, port), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() })
}

/// Every row's model version, as stored.
fn versions(db: &Database) -> Vec<u32> {
    let snap = db.snapshot().unwrap();
    snap.scan(1, &haplak_db::KeyRange::all()).into_iter().map(|(_, r)| r.model_version).collect()
}

#[test]
fn an_index_added_to_a_live_table_builds_then_serves() {
    let dir = temp_dir("migrate");
    let port = free_port();
    let db = open::<v1::Person>(&dir, port).unwrap();
    db.write(|tx| (0..250).try_for_each(|i| tx.insert(v1::Person { id: i, name: format!("p{i}") }))).unwrap();
    db.shutdown().unwrap();

    // Version 2 opens: the new index is building, and refuses queries.
    let db = open::<v2::Person>(&dir, port).unwrap();
    let r = db.read(Freshness::Local, |tx| tx.all_by(v2::PersonIndex::city, ""));
    assert_eq!(r, Err(Error::IndexBuilding { model: "Person".into(), index: "city".into() }));
    // Writing goes on meanwhile, as version 2, indexed.
    db.write(|tx| tx.insert(v2::Person { id: 1_000, name: "ann".into(), city: "Paris".into() })).unwrap();
    // Older rows read as version 2 already (with the default city).
    assert_eq!(db.read(Freshness::Local, |tx| tx.get::<v2::Person, _>(&7)).unwrap().unwrap().city, "");

    let m = db.migrate::<v2::Person>().unwrap();
    assert_eq!((m.rows, m.passes), (250, 1));
    assert!(m.batches >= 3, "100 rows to a transaction: {m:?}");
    assert!(versions(&db).iter().all(|&v| v == 2));
    let (paris, none) = db
        .read(Freshness::Local, |tx| Ok((tx.all_by(v2::PersonIndex::city, "Paris")?.len(), tx.all_by(v2::PersonIndex::city, "")?.len())))
        .unwrap();
    assert_eq!((paris, none), (1, 250));
    // Migrating again has nothing to do.
    assert_eq!(db.migrate::<v2::Person>().unwrap().rows, 0);
    db.shutdown().unwrap();

    // Version 1 code after the migration: it opens (the schema never goes back) and reads,
    // but can no longer write the model.
    let db = open::<v1::Person>(&dir, port).unwrap();
    assert_eq!(db.read(Freshness::Local, |tx| tx.get::<v1::Person, _>(&1_000)).unwrap().unwrap().name, "ann");
    assert!(matches!(db.write(|tx| tx.put(v1::Person { id: 5, name: "old".into() })), Err(Error::Invalid(_))));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn migrate_from_changes_values_and_builds_a_unique_index() {
    let dir = temp_dir("migrate-from");
    let port = free_port();
    let db = open::<v2::Person>(&dir, port).unwrap();
    db.write(|tx| (0..40).try_for_each(|i| tx.insert(v2::Person { id: i, name: format!("Person {i}"), city: "Leeds".into() }))).unwrap();
    db.shutdown().unwrap();

    // It opens only with code that says what to do with version 2's rows.
    let upgrade = |p: v2::Person| v3::Person { handle: p.name.to_lowercase().replace(' ', "-"), id: p.id, name: p.name, city: p.city };
    let models = Models::new().define::<v3::Person>().unwrap().upgrade::<v2::Person, v3::Person>(upgrade).unwrap();
    let db = open_with(&dir, port, models).unwrap();
    let m = db.migrate_from::<v2::Person, v3::Person>(upgrade).unwrap();
    assert_eq!(m.rows, 40);
    let found = db.read(Freshness::Local, |tx| tx.get_by(v3::PersonIndex::handle, "person-7")).unwrap();
    assert_eq!(found.map(|p| p.id), Some(7));
    // The index it built is unique.
    assert!(matches!(
        db.write(|tx| tx.insert(v3::Person { id: 99, name: "x".into(), city: "Leeds".into(), handle: "person-7".into() })),
        Err(Error::UniqueViolation { .. })
    ));
    // Nothing older is left: migrating again rewrites nothing.
    assert_eq!(db.migrate_from::<v3::Person, v3::Person>(|p| p).unwrap().rows, 0);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_rolling_upgrade_finishes_once_no_node_writes_the_older_version() {
    let dir = temp_dir("rolling");
    let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    let config = |i: u16| DbConfig { path: dir.join(format!("n{i}.redb")), max_retries: 1_000, write_timeout_ms: 60_000, ..DbConfig::default() };
    let node = |i: u16| haplak_consensus::spawn(haplak_consensus::NodeConfig { id: i, peers: peers.clone(), data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..Default::default() }).unwrap();
    let v1 = || Models::new().define::<v1::Person>().unwrap();
    let v2 = || Models::new().define::<v2::Person>().unwrap().reads_older::<v2::Person>();
    let mut dbs: Vec<Option<Database>> = std::thread::scope(|s| {
        let h: Vec<_> = (0..3u16).map(|i| s.spawn(move || Database::open(node(i), v1(), config(i)).unwrap())).collect();
        h.into_iter().map(|h| Some(h.join().unwrap())).collect()
    });
    dbs[0].as_ref().unwrap().write(|tx| (0..120).try_for_each(|i| tx.insert(v1::Person { id: i, name: format!("p{i}") }))).unwrap();

    // n0 is upgraded to version 2 (its node keeps running); n2 still runs version 1.
    let n0 = dbs[0].take().unwrap().close().unwrap();
    let up = Database::open(n0, v2(), config(0)).unwrap();
    let old = dbs[2].take().unwrap();
    // Until the migration finishes, version 1 code may still write.
    for i in 0..30u32 {
        old.write(|tx| tx.put(v1::Person { id: 300 + i, name: format!("during {i}") })).unwrap();
    }
    // n2 goes on writing version 1 rows while n0 migrates, until it is refused (the migration
    // finished). Rows it wrote before that are part of the migration, or stop it finishing.
    let (m, late) = std::thread::scope(|s| {
        let writer = s.spawn(|| {
            let mut ok = 0;
            for i in 0..60u32 {
                match old.write(|tx| tx.put(v1::Person { id: 500 + i, name: format!("late {i}") })) {
                    Ok(_) => ok += 1,
                    Err(Error::Invalid(_)) => break,
                    Err(e) => panic!("{e}"),
                }
            }
            ok
        });
        let m = up.migrate::<v2::Person>();
        (m, writer.join().unwrap())
    });
    match m {
        // The first 120 and n2's 30, at least, were rewritten in one call.
        Ok(m) => assert!(m.rows >= 150, "the first 120 and n2's 30: {m:?}"),
        // It ran out of passes while n2 was still writing: now n2 has stopped, it finishes
        // (rewriting only what the first call left, so its count says nothing).
        Err(Error::Invalid(_)) => {
            up.migrate::<v2::Person>().unwrap();
        }
        Err(e) => panic!("{e}"),
    }
    assert!(versions(&up).iter().all(|&v| v == 2), "every row is version 2");
    // n2, still version 1, can no longer write.
    assert!(matches!(old.write(|tx| tx.put(v1::Person { id: 900, name: "too late".into() })), Err(Error::Invalid(_))));
    // Every node holds the same.
    let last = up.applied().0 - 1;
    let a = up.read(Freshness::AtLeast(last), |tx| tx.all::<v2::Person>()).unwrap();
    let b = dbs[1].as_ref().unwrap().read(Freshness::AtLeast(last), |tx| tx.count::<v1::Person>()).unwrap();
    assert_eq!((a.len(), b), (150 + late, 150 + late));
    up.shutdown().unwrap();
    old.shutdown().unwrap();
    dbs[1].take().unwrap().shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// Opens with `M` and nothing about older rows, which must be refused.
fn refused<M: haplak_db::Model>(dir: &std::path::Path, port: u16) -> Error {
    match open_with(dir, port, Models::new().define::<M>().unwrap()) {
        Err(e) => e,
        Ok(_) => panic!("opened, though nothing says how to read the older rows"),
    }
}

#[test]
fn rows_no_code_can_read_are_found_as_it_opens() {
    let dir = temp_dir("no-upgrade");
    let port = free_port();
    let db = open::<v1::Person>(&dir, port).unwrap();
    db.write(|tx| tx.insert(v1::Person { id: 1, name: "ann".into() })).unwrap();
    db.shutdown().unwrap();

    let e = refused::<v4::Person>(&dir, port);
    assert_eq!(e, Error::NoUpgrade { model: "Person".into(), from: 1, to: 4 });
    assert!(e.to_string().contains("Person has rows of version 1") && e.to_string().contains(".migrate::<Person>()"), "{e}");
    // Nothing was recorded: the older code still reads and writes it.
    let db = open::<v1::Person>(&dir, port).unwrap();
    assert_eq!(db.snapshot().unwrap().schema().models[&1].version, 1);
    db.write(|tx| tx.insert(v1::Person { id: 2, name: "bob".into() })).unwrap();
    db.shutdown().unwrap();

    // With a way to read them, it opens; without it again before they're all rewritten, not.
    let upgrade = |p: v1::Person| v4::Person { id: p.id, name: p.name, shoe_size: 40 };
    let models = || Models::new().define::<v4::Person>().unwrap().upgrade::<v1::Person, v4::Person>(upgrade).unwrap();
    let db = open_with(&dir, port, models()).unwrap();
    assert_eq!(db.snapshot().unwrap().schema().models[&1].rows_from, Some(1));
    db.shutdown().unwrap();
    assert_eq!(refused::<v4::Person>(&dir, port), Error::NoUpgrade { model: "Person".into(), from: 1, to: 4 });
    let db = open_with(&dir, port, models()).unwrap();
    assert_eq!(db.migrate_from::<v1::Person, v4::Person>(upgrade).unwrap().rows, 2);
    assert_eq!(db.snapshot().unwrap().schema().models[&1].rows_from, None);
    db.shutdown().unwrap();
    // Now the function can go.
    let db = open_with(&dir, port, Models::new().define::<v4::Person>().unwrap()).unwrap();
    assert_eq!(db.read(Freshness::Local, |tx| tx.get::<v4::Person, _>(&2)).unwrap().unwrap().shoe_size, 40);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_version_with_no_new_index_leaves_older_nodes_writing_too() {
    let dir = temp_dir("rolling-plain");
    let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    let config = |i: u16| DbConfig { path: dir.join(format!("n{i}.redb")), max_retries: 1_000, write_timeout_ms: 60_000, ..DbConfig::default() };
    let node = |i: u16| haplak_consensus::spawn(haplak_consensus::NodeConfig { id: i, peers: peers.clone(), data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..Default::default() }).unwrap();
    let v1 = || Models::new().define::<v1::Person>().unwrap();
    let upgrade = |p: v1::Person| v4::Person { id: p.id, name: p.name, shoe_size: 40 };
    let v4 = || Models::new().define::<v4::Person>().unwrap().upgrade::<v1::Person, v4::Person>(upgrade).unwrap();
    let mut dbs: Vec<Option<Database>> = std::thread::scope(|s| {
        let h: Vec<_> = (0..3u16).map(|i| s.spawn(move || Database::open(node(i), v1(), config(i)).unwrap())).collect();
        h.into_iter().map(|h| Some(h.join().unwrap())).collect()
    });
    let old = dbs[2].take().unwrap();
    old.write(|tx| tx.insert(v1::Person { id: 1, name: "ann".into() })).unwrap();
    let n0 = dbs[0].take().unwrap().close().unwrap();
    let up = Database::open(n0, v4(), config(0)).unwrap();
    old.write(|tx| tx.insert(v1::Person { id: 2, name: "bob".into() })).unwrap();
    up.migrate_from::<v1::Person, v4::Person>(upgrade).unwrap();
    assert!(matches!(old.write(|tx| tx.insert(v1::Person { id: 3, name: "too late".into() })), Err(Error::Invalid(_))));
    for db in [up, old, dbs[1].take().unwrap()] {
        db.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Makes a stopped node's file say that its log is of another format.
fn set_log_format(dir: &std::path::Path, format: u64) {
    use haplak_db::store_redb::{RedbStore, LOG_FORMAT_KEY};
    let db = redb::Database::open(dir.join("db.redb")).unwrap();
    let txn = db.begin_write().unwrap();
    RedbStore::new(&txn).set_meta(LOG_FORMAT_KEY, format);
    txn.commit().unwrap();
}

/// Data from haplak-db 0.4.0, whose log is of format 7: kept, and format 8 from now on.
#[test]
fn a_log_of_the_format_before_is_read_and_carried_on() {
    let dir = temp_dir("log-format-7");
    let port = free_port();
    let db = open::<v1::Person>(&dir, port).unwrap();
    db.write(|tx| tx.insert(v1::Person { id: 1, name: "ann".into() })).unwrap();
    // As 0.4.0 wrote it: a transaction without `until`.
    let mut seven = haplak_db::Envelope::new(vec![], vec![haplak_db::Write::Remove { model: 1, key: haplak_db::ToKey::to_key(&1u32) }]);
    seven.format = 7;
    assert_eq!(db.submit(&seven, "seven").unwrap().outcome, haplak_db::Outcome::Committed);
    db.shutdown().unwrap();
    set_log_format(&dir, 7);
    let inventory = haplak_db::console::file_inventory(&dir.join("db.redb")).unwrap();
    assert_eq!(inventory.formats.log, 7);

    // Its database lost, too, so that the log is replayed from the start.
    for lost in [false, true] {
        if lost {
            std::fs::remove_file(dir.join("db.redb")).unwrap();
        }
        let db = open::<v1::Person>(&dir, port).unwrap();
        assert_eq!(db.inventory().unwrap().formats.log, 8);
        assert!(db.read(haplak_db::Freshness::Latest, |tx| tx.all::<v1::Person>()).unwrap().iter().all(|p| p.id != 1), "removed by the format 7 transaction");
        db.write(|tx| tx.put(v1::Person { id: 2, name: "bob".into() })).unwrap();
        db.shutdown().unwrap();
        assert_eq!(haplak_db::console::file_inventory(&dir.join("db.redb")).unwrap().formats.log, 8);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_log_of_another_format_is_refused_before_anything_is_written_to_it() {
    let dir = temp_dir("log-format");
    let port = free_port();
    open::<v1::Person>(&dir, port).unwrap().shutdown().unwrap();
    // As code that writes an older log format, but the same database format, would have left it.
    let older = u64::from(haplak_db::pure::envelope::OLDEST_FORMAT) - 1;
    set_log_format(&dir, older);
    let inventory = haplak_db::console::file_inventory(&dir.join("db.redb")).unwrap();
    assert_eq!((inventory.formats.log, inventory.models.len()), (older, 0));
    let Err(e) = open::<v1::Person>(&dir, port) else { panic!("it would stop every older node") };
    assert_eq!(e, Error::LogFormat(older));
    assert!(e.to_string().contains("earlier version of haplak"), "{e}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_node_says_what_it_holds_and_so_does_its_file() {
    use haplak_db::pure::upgrade::{judge, verdict, Verdict};
    let dir = temp_dir("inventory");
    let port = free_port();
    let db = open::<v1::Person>(&dir, port).unwrap();
    db.write(|tx| (0..3).try_for_each(|i| tx.insert(v1::Person { id: i, name: "x".into() }))).unwrap();
    let inventory = db.inventory().unwrap();
    assert_eq!((inventory.models[&1].rows, inventory.models[&1].definition.version), (3, 1));
    db.shutdown().unwrap();
    // Only a running node says which version its program has.
    let mut file = haplak_db::console::file_inventory(&dir.join("db.redb")).unwrap();
    assert_eq!((inventory.models[&1].known, file.models[&1].known), (Some(1), None));
    file.models.get_mut(&1).unwrap().known = Some(1);
    assert_eq!(file, inventory);
    let judged = |models: Models| verdict(&judge(&inventory, models.code()));
    assert_eq!(judged(Models::new().define::<v1::Person>().unwrap()), Verdict::Keep);
    assert_eq!(judged(Models::new().define::<v2::Person>().unwrap().reads_older::<v2::Person>()), Verdict::Migrate);
    assert_eq!(judged(Models::new().define::<v4::Person>().unwrap()), Verdict::Refuse);
    let _ = std::fs::remove_dir_all(dir);
}
