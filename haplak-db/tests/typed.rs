//! The typed API on a (single-node) cluster: models, every `Tx` operation, refusals,
//! retries, `Committed` tokens, and the schema rules when reopening.

mod common;

use haplak_db::{refused, Database, DbConfig, Error, Freshness, Models};
use common::{free_port, single_node, temp_dir};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Account {
    #[primary_key]
    id: u64,
    #[index(unique)]
    email: String,
    #[index(optional)]
    team: Option<u32>,
    balance_pence: i64,
}

#[haplak_db::model(table_id = 2, version = 1, encoding = "postcard")]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Note {
    #[primary_key]
    id: (String, u32),
    text: String,
}

fn account(id: u64, email: &str, team: Option<u32>, balance_pence: i64) -> Account {
    Account { id, email: email.into(), team, balance_pence }
}

fn models() -> Models {
    Models::new().define::<Account>().unwrap().define::<Note>().unwrap()
}

fn open(dir: &std::path::Path, port: u16, models: Models) -> Result<Database, Error> {
    let config = DbConfig { path: dir.join("db.redb"), ..DbConfig::default() };
    Database::open(single_node(dir, port), models, config)
}

#[test]
fn every_operation() {
    let dir = temp_dir("typed");
    let db = open(&dir, free_port(), models()).unwrap();

    let c = db
        .write(|tx| {
            tx.insert(account(1, "ann@x", Some(7), 1_000))?;
            tx.insert(account(2, "bob@x", Some(7), 50))?;
            tx.insert(account(3, "cy@x", None, 0))?;
            tx.put(Note { id: ("ann".into(), 1), text: "hello".into() })?;
            Ok("done")
        })
        .unwrap();
    assert_eq!(c.value, "done");
    assert!(c.index.is_some() && c.time.is_some());
    assert_eq!(db.last_committed(), c.slot);

    db.read(Freshness::AtLeast(c.slot), |tx| {
        assert_eq!(tx.get::<Account, _>(&1)?.map(|a| a.email), Some("ann@x".into()));
        assert_eq!(tx.get::<Account, _>(&9)?, None);
        assert_eq!(tx.get_by(haplak_db_tests_keys::email(), "bob@x")?.map(|a: Account| a.id), Some(2));
        assert_eq!(tx.all_by(AccountIndex::team, &7)?.iter().map(|a| a.id).collect::<Vec<_>>(), [1, 2]);
        assert!(tx.all_by(AccountIndex::team, &8)?.is_empty());
        assert_eq!(tx.range::<Account>(2..)?.iter().map(|a| a.id).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(tx.range::<Account>(..=1)?.len(), 1);
        assert_eq!(tx.range_by(AccountIndex::email, "b".to_string().."c".to_string())?.len(), 1);
        assert_eq!(tx.count::<Account>()?, 3);
        assert_eq!((tx.count_by(AccountIndex::team, &7)?, tx.count_by(AccountIndex::team, &8)?, tx.count_by(AccountIndex::email, "cy@x")?), (2, 0, 1));
        assert_eq!((tx.first::<Account>()?.map(|a| a.id), tx.last::<Account>()?.map(|a| a.id)), (Some(1), Some(3)));
        assert_eq!((tx.first_by(AccountIndex::email, ..)?.map(|a| a.id), tx.last_by(AccountIndex::email, ..)?.map(|a| a.id)), (Some(1), Some(3)));
        // Newest first, and the page after it.
        let ids = |rows: Vec<Account>| rows.iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!((ids(tx.last_n(.., 2)?), ids(tx.last_n(..2, 2)?)), (vec![3, 2], vec![1]));
        assert_eq!(ids(tx.last_n_by(AccountIndex::email, .."c".to_string(), 9)?), [2, 1]);
        // One team's, newest first.
        assert_eq!(ids(tx.last_n_by(AccountIndex::team.only(&7), .., 1)?), [2]);
        assert_eq!(ids(tx.range_by(AccountIndex::team.only(&7), ..)?), [1, 2]);
        assert!(tx.range_by(AccountIndex::team.only(&8), ..)?.is_empty());
        assert_eq!(tx.all::<Account>()?.len(), 3);
        assert_eq!(tx.get::<Note, _>(&("ann".to_string(), 1))?.map(|n| n.text), Some("hello".into()), "postcard round trip");
        // A read cannot write.
        assert_eq!(tx.put(account(4, "d@x", None, 0)), Err(Error::ReadOnly));
        Ok(())
    })
    .unwrap();

    // update, upsert, remove; their refusals.
    db.write(|tx| {
        let old = tx.update(account(1, "ann@y", None, 900))?;
        assert_eq!(old.email, "ann@x");
        assert_eq!(tx.upsert(account(5, "eve@x", Some(1), 5))?, None);
        assert_eq!(tx.delete::<Account, _>(&3)?.email, "cy@x");
        Ok(())
    })
    .unwrap();
    db.read(Freshness::Local, |tx| {
        assert_eq!(tx.get_by(AccountIndex::email, "ann@x")?.map(|a: Account| a.id), None, "the old email is no longer indexed");
        assert_eq!(tx.get_by(AccountIndex::email, "ann@y")?.map(|a: Account| a.id), Some(1));
        assert_eq!(tx.all_by(AccountIndex::team, &7)?.len(), 1, "a None team is not indexed");
        Ok(())
    })
    .unwrap();
    assert_eq!(db.write(|tx| tx.insert(account(2, "z@x", None, 0))), Err(Error::AlreadyExists { model: "Account".into() }));
    assert_eq!(db.write(|tx| tx.update(account(42, "z@x", None, 0))), Err(Error::NotFound { model: "Account".into() }));
    assert_eq!(db.write(|tx| tx.delete::<Account, _>(&42)), Err(Error::NotFound { model: "Account".into() }));
    // A unique key already taken: refused at its position in the log, the same everywhere.
    assert_eq!(
        db.write(|tx| tx.insert(account(6, "bob@x", None, 0))),
        Err(Error::UniqueViolation { model: "Account".into(), index: "email".into() })
    );

    // A refusal submits nothing.
    let len = db.node().entries().len();
    let r = db.write(|tx| {
        let a: Account = tx.get(&2)?.ok_or(refused("no-such-account"))?;
        if a.balance_pence < 500 {
            return Err(refused("insufficient-funds"));
        }
        Ok(())
    });
    assert_eq!(r, Err(refused("insufficient-funds")));
    assert_eq!(db.node().entries().len(), len, "nothing was submitted");

    // A write that writes nothing is not submitted either.
    let c = db.write(|tx| tx.count::<Account>()).unwrap();
    assert_eq!((c.value, c.index), (3, None));
    assert_eq!(db.node().entries().len(), len);

    // A model the database was not opened with.
    #[haplak_db::model(table_id = 9, version = 1)]
    #[derive(Serialize, Deserialize)]
    struct Stranger {
        #[primary_key]
        id: u8,
    }
    assert_eq!(db.write(|tx| tx.put(Stranger { id: 1 })), Err(Error::UnknownModel { model: "Stranger".into() }));

    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// `AccountIndex::email` used through a function, to check the generated constants are
/// ordinary values.
mod haplak_db_tests_keys {
    pub fn email() -> haplak_db::Index<super::Account, String> {
        super::AccountIndex::email
    }
}

#[test]
fn concurrent_writers_retry_and_no_update_is_lost() {
    let dir = temp_dir("retries");
    let config = DbConfig { path: dir.join("db.redb"), max_retries: 1_000, write_timeout_ms: 60_000, ..DbConfig::default() };
    let db = Database::open(single_node(&dir, free_port()), models(), config).unwrap();
    db.write(|tx| tx.insert(account(1, "counter@x", None, 0))).unwrap();
    let runs = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..50 {
                    db.write(|tx| {
                        runs.fetch_add(1, Ordering::Relaxed);
                        let mut a: Account = tx.get(&1)?.ok_or(refused("missing"))?;
                        a.balance_pence += 1;
                        tx.update(a)?;
                        Ok(())
                    })
                    .unwrap();
                }
            });
        }
    });
    let n = db.read(Freshness::Local, |tx| Ok(tx.get::<Account, _>(&1)?.unwrap().balance_pence)).unwrap();
    assert_eq!(n, 400, "every increment counted once");
    let runs = runs.load(Ordering::Relaxed);
    assert!(runs > 400, "the writers conflicted and retried ({runs} runs for 400 commits)");
    eprintln!("400 increments by 8 writers: {runs} runs of the closure");

    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reopening_follows_the_schema_rules() {
    let dir = temp_dir("schema");
    let port = free_port();
    let db = open(&dir, port, models()).unwrap();
    db.write(|tx| tx.insert(account(1, "ann@x", None, 1))).unwrap();
    let schema_len = db.node().entries().len();
    db.shutdown().unwrap();

    // The same models: nothing new is recorded.
    let db = open(&dir, port, models()).unwrap();
    assert_eq!(db.node().entries().len(), schema_len);
    db.shutdown().unwrap();

    // The same id and version, defined differently: two releases disagree.
    #[haplak_db::model(table_id = 1, version = 1)]
    #[derive(Serialize, Deserialize)]
    struct AccountChanged {
        #[primary_key]
        id: u64,
        email: String,
    }
    match open(&dir, port, Models::new().define::<AccountChanged>().unwrap()) {
        Err(Error::SchemaMismatch { model }) => assert_eq!(model, "AccountChanged"),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("a mismatched schema opened"),
    }

    // A newer version with the same keys is recorded, and old rows still read.
    #[haplak_db::model(table_id = 1, version = 2, name = "Account")]
    #[derive(Serialize, Deserialize)]
    struct AccountV2 {
        #[primary_key]
        id: u64,
        #[index(unique)]
        email: String,
        #[index(optional)]
        team: Option<u32>,
        balance_pence: i64,
        #[serde(default)]
        nickname: Option<String>,
    }
    // (Only if the code says that it can read them.)
    let refused = open(&dir, port, Models::new().define::<AccountV2>().unwrap()).err();
    assert_eq!(refused, Some(Error::NoUpgrade { model: "Account".into(), from: 1, to: 2 }));
    let db = open(&dir, port, Models::new().define::<AccountV2>().unwrap().reads_older::<AccountV2>()).unwrap();
    let recorded = db.snapshot().unwrap();
    assert_eq!(haplak_db::core::store::Snapshot::schema(&recorded).models[&1].version, 2);
    drop(recorded);
    let old = db.read(Freshness::Local, |tx| tx.get::<AccountV2, _>(&1)).unwrap().unwrap();
    assert_eq!((old.email.as_str(), old.nickname), ("ann@x", None));
    db.shutdown().unwrap();

    // Two models with one id in one program.
    assert!(matches!(Models::new().define::<Account>().unwrap().define::<AccountChanged>(), Err(Error::TableIdClash { id: 1, .. })));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The async wrappers, as a web handler would use them.
#[test]
fn async_wrappers() {
    let dir = temp_dir("async");
    let db = std::sync::Arc::new(open(&dir, free_port(), models()).unwrap());
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let c = db.write_async(|tx| tx.insert(account(1, "ann@x", None, 5))).await.unwrap();
        let n = db.read_async(Freshness::AtLeast(c.slot), |tx| tx.count::<Account>()).await.unwrap();
        assert_eq!(n, 1);
        assert_eq!(db.write_async(|tx| tx.insert(account(1, "z@x", None, 0))).await, Err(Error::AlreadyExists { model: "Account".into() }));
    });
    std::sync::Arc::try_unwrap(db).ok().unwrap().shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_page_is_the_first_rows_of_a_scan() {
    let dir = temp_dir("typed-page");
    let db = open(&dir, free_port(), models()).unwrap();
    db.write(|tx| {
        for id in 1..=6 {
            tx.insert(account(id, &format!("{id}@x"), Some(id as u32 % 2), id as i64))?;
        }
        Ok(())
    })
    .unwrap();
    let page = db.read(Freshness::Local, |tx| tx.first_n::<Account>(2.., 3)).unwrap();
    assert_eq!(page.iter().map(|a| a.id).collect::<Vec<_>>(), [2, 3, 4]);
    let odd = db.read(Freshness::Local, |tx| tx.first_n_by(AccountIndex::team, 1..=1, 2)).unwrap();
    assert_eq!(odd.iter().map(|a| a.id).collect::<Vec<_>>(), [1, 3]);
    db.shutdown().unwrap();
}

/// Reaches haplak-db through a path of its own, as an app re-exporting it would.
mod elsewhere {
    pub use haplak_db as db;
}

#[haplak_db::model(table_id = 3, version = 1, crate = "elsewhere::db")]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Shelf {
    #[primary_key]
    id: u32,
    lines: Vec<Line>,
}

#[haplak_db::embedded(crate = "elsewhere::db")]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Line {
    note: String,
}

#[test]
fn the_crate_path_can_be_given() {
    use haplak_db::Model;
    assert_eq!(Shelf::TABLE_ID, 3);
    assert_eq!(Shelf::NAME, "Shelf");
}
