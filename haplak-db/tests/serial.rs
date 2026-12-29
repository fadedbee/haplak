//! Serial keys (`#[primary_key(serial)]`): ids numbered 1, 2, 3 by a counter read and
//! bumped in the inserting transaction, never reused, with no gaps; explicit ids moving the
//! counter; a table that becomes serial with rows in it; and `last`/`last_by`, the reverse
//! reads the counter starts from. Then three nodes numbering rows at once.

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::{Database, DbConfig, Error, Freshness, Model, Models, Ref, Sequence};
use serde::{Deserialize, Serialize};

#[haplak_db::model(table_id = 7, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Ticket {
    #[primary_key(serial)]
    id: u64,
    #[index(unique)]
    subject: String,
    #[index]
    customer: String,
}

#[haplak_db::model(table_id = 8, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Message {
    #[primary_key(serial)]
    id: u64,
    ticket: Ref<Ticket>,
    text: String,
}

/// A model that isn't serial, for the refusal.
#[haplak_db::model(table_id = 9, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Plain {
    #[primary_key]
    id: u64,
}

fn ticket(id: u64, subject: &str) -> Ticket {
    Ticket { id, subject: subject.into(), customer: "ann".into() }
}

fn open(dir: &std::path::Path, port: u16, models: Models) -> Database {
    let config = DbConfig { path: dir.join("db.redb"), ..DbConfig::default() };
    Database::open(single_node(dir, port), models, config).unwrap()
}

fn models() -> Models {
    Models::new().define::<Ticket>().unwrap().define::<Message>().unwrap().define::<Plain>().unwrap()
}

fn ids(db: &Database) -> Vec<u64> {
    db.read(Freshness::Latest, |tx| Ok(tx.all::<Ticket>()?.into_iter().map(|t| t.id).collect::<Vec<u64>>())).unwrap()
}

#[test]
fn ids_are_numbered_never_reused_and_without_gaps() {
    let dir = temp_dir("serial");
    let db = open(&dir, free_port(), models());
    assert!(models().codec(Sequence::TABLE_ID).is_some(), "a serial model brings Sequence");

    // 1, 2, 3; the id is known in the closure, so the same transaction can refer to the row.
    for subject in ["a", "b"] {
        let t = db.write(|tx| tx.insert_serial(|id| ticket(id, subject))).unwrap().value;
        assert_eq!(t.subject, subject);
    }
    let (t, m) = db
        .write(|tx| {
            let t = tx.insert_serial(|id| ticket(id, "c"))?;
            let m = tx.insert_serial(|id| Message { id, ticket: Ref::of(&t), text: "help".into() })?;
            Ok((t.id, m.id))
        })
        .unwrap()
        .value;
    assert_eq!((t, m), (3, 1), "each model counts on its own");
    // Two ids in one transaction: consecutive, the counter written once.
    let two = db.write(|tx| Ok((tx.next_id::<Ticket>()?, tx.next_id::<Ticket>()?))).unwrap().value;
    assert_eq!(two, (4, 5));
    assert_eq!(db.write(|tx| tx.insert_serial(|id| ticket(id, "d"))).unwrap().value.id, 6, "4 and 5 were taken, if never used");

    // Removing the newest: its id isn't given again.
    db.write(|tx| tx.delete::<Ticket, _>(&6)).unwrap();
    assert_eq!(db.write(|tx| tx.insert_serial(|id| ticket(id, "e"))).unwrap().value.id, 7);

    // A refused insert (a unique key taken) commits nothing, so leaves no gap.
    let refused = db.write(|tx| tx.insert_serial(|id| ticket(id, "e")));
    assert!(matches!(refused, Err(Error::AlreadyExists { .. }) | Err(Error::UniqueViolation { .. })), "{refused:?}");
    assert_eq!(db.write(|tx| tx.insert_serial(|id| ticket(id, "f"))).unwrap().value.id, 8);

    // An id given explicitly (an import's) moves the counter past it, as MariaDB's does.
    db.write(|tx| tx.insert(ticket(20, "imported"))).unwrap();
    assert_eq!(db.write(|tx| tx.insert_serial(|id| ticket(id, "g"))).unwrap().value.id, 21);
    db.write(|tx| tx.put(ticket(30, "put"))).unwrap();
    db.write(|tx| tx.upsert(ticket(10, "lower"))).unwrap();
    assert_eq!(db.write(|tx| tx.insert_serial(|id| ticket(id, "h"))).unwrap().value.id, 31, "a lower id leaves it");
    assert_eq!(ids(&db), [1, 2, 3, 7, 8, 10, 20, 21, 30, 31]);

    // Refusals: a model without a serial key; a read; a row built with another id.
    let e = db.write(|tx| tx.next_id::<Plain>()).unwrap_err();
    assert!(e.to_string().contains("#[primary_key(serial)]"), "{e}");
    assert_eq!(db.read(Freshness::Local, |tx| tx.next_id::<Ticket>()).unwrap_err(), Error::ReadOnly);
    let e = db.write(|tx| tx.insert_serial(|_| ticket(99, "x"))).unwrap_err();
    assert!(e.to_string().contains("must have the id it was given"), "{e}");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn last_reads_backwards() {
    let dir = temp_dir("serial-last");
    let db = open(&dir, free_port(), models());
    db.write(|tx| {
        assert_eq!(tx.last::<Ticket>()?, None);
        tx.insert(Ticket { id: 1, subject: "a".into(), customer: "bob".into() })?;
        tx.insert(Ticket { id: 2, subject: "b".into(), customer: "ann".into() })?;
        tx.insert(Ticket { id: 3, subject: "c".into(), customer: "bob".into() })?;
        Ok(())
    })
    .unwrap();
    db.read(Freshness::Latest, |tx| {
        assert_eq!(tx.last::<Ticket>()?.map(|t| t.id), Some(3));
        // The largest customer, then the largest id among theirs.
        assert_eq!(tx.last_by(TicketIndex::customer, ..)?.map(|t| t.id), Some(3));
        assert_eq!(tx.last_by(TicketIndex::customer, ..="ann".to_string())?.map(|t| t.id), Some(2));
        assert_eq!(tx.last_by(TicketIndex::customer, .."ann".to_string())?, None);
        Ok(())
    })
    .unwrap();
    // In a write, its own rows count.
    db.write(|tx| {
        tx.delete::<Ticket, _>(&3)?;
        assert_eq!(tx.last::<Ticket>()?.map(|t| t.id), Some(2));
        tx.insert(Ticket { id: 9, subject: "z".into(), customer: "ann".into() })?;
        assert_eq!(tx.last_by(TicketIndex::customer, ..)?.map(|t| t.id), Some(1), "bob's, the largest name");
        assert_eq!(tx.last_by(TicketIndex::customer, ..="ann".to_string())?.map(|t| t.id), Some(9));
        Ok(())
    })
    .unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// The same table and version as `Ticket`, before its key was serial.
mod before {
    use serde::{Deserialize, Serialize};
    #[haplak_db::model(table_id = 7, version = 1, name = "Ticket")]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Ticket {
        #[primary_key]
        pub id: u64,
        #[index(unique)]
        pub subject: String,
        #[index]
        pub customer: String,
    }
}

#[test]
fn a_table_that_becomes_serial_counts_on_from_its_largest_key() {
    let dir = temp_dir("serial-becomes");
    let port = free_port();
    let db = open(&dir, port, Models::new().define::<before::Ticket>().unwrap());
    db.write(|tx| {
        for id in [5, 41] {
            tx.insert(before::Ticket { id, subject: format!("t{id}"), customer: "ann".into() })?;
        }
        Ok(())
    })
    .unwrap();
    db.shutdown().unwrap();
    // The same model, now serial: no new version is needed, and the counter starts at 42.
    let db = open(&dir, port, Models::new().define::<Ticket>().unwrap());
    assert_eq!(db.write(|tx| tx.insert_serial(|id| ticket(id, "new"))).unwrap().value.id, 42);
    assert_eq!(db.read(Freshness::Latest, |tx| tx.get::<Sequence, _>(&Ticket::TABLE_ID)).unwrap().map(|s| s.next), Some(43));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

fn cluster(name: &str) -> (std::path::PathBuf, Vec<Database>) {
    let dir = temp_dir(name);
    let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    let dbs = std::thread::scope(|s| {
        let handles: Vec<_> = (0..3u16)
            .map(|i| {
                let (dir, peers) = (dir.clone(), peers.clone());
                s.spawn(move || {
                    let node = haplak_consensus::spawn(haplak_consensus::NodeConfig { id: i, peers, data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..Default::default() }).unwrap();
                    let config = DbConfig { path: dir.join(format!("n{i}.redb")), max_retries: 10_000, write_timeout_ms: 120_000, ..DbConfig::default() };
                    Database::open(node, models(), config).unwrap()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
    });
    (dir, dbs)
}

/// Writers on every node numbering tickets at once: each id once, none missing. Returns
/// how long `per_node` inserts from each of the three nodes took.
fn number_at_once(dbs: &[Database], per_node: usize, serial: bool) -> std::time::Duration {
    let start = std::time::Instant::now();
    std::thread::scope(|s| {
        for (n, db) in dbs.iter().enumerate() {
            s.spawn(move || {
                for i in 0..per_node {
                    let subject = format!("n{n}-{i}-{serial}");
                    if serial {
                        db.write(|tx| tx.insert_serial(|id| ticket(id, &subject))).unwrap();
                    } else {
                        // A random key (as the shop's orders had): no counter to share.
                        let id = 1_000_000 + (n * per_node + i) as u64 * 7919 % 1_000_003;
                        db.write(|tx| tx.insert(ticket(id, &subject))).unwrap();
                    }
                }
            });
        }
    });
    start.elapsed()
}

#[test]
fn three_nodes_number_rows_at_once_without_gaps() {
    let (dir, dbs) = cluster("serial-cluster");
    number_at_once(&dbs, 15, true);
    let got = ids(&dbs[1]);
    assert_eq!(got, (1..=45).collect::<Vec<u64>>(), "every id once, in any node's order");
    for db in dbs {
        db.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Inserts a second into one table from three nodes at once, serial against random keys
/// (`cargo test -p haplak-db --test serial -- --ignored --nocapture`).
#[test]
#[ignore]
fn throughput() {
    let (dir, dbs) = cluster("serial-throughput");
    let n = 100;
    let random = number_at_once(&dbs, n, false);
    let serial = number_at_once(&dbs, n, true);
    let rate = |d: std::time::Duration| (3 * n) as f64 / d.as_secs_f64();
    println!("three nodes, {n} inserts each: random keys {:.0}/s, serial keys {:.0}/s", rate(random), rate(serial));
    for db in dbs {
        db.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}
