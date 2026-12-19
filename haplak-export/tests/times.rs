//! Times through an export: what an `AgreedTime` was filled in with is what every export
//! has, whether it read the row or the log; and a backup is restored with its times.

mod common;

use common::{free_port, open, temp_dir};
use haplak_db::{AgreedTime, ClusterTime, Database, Date, Freshness, Models};
use haplak_export::{ExportOptions, Format};
use serde::{Deserialize, Serialize};
use serde_json::Value as J;
use std::collections::BTreeMap;
use std::time::Duration;

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Order {
    #[primary_key(serial)]
    id: u64,
    #[index]
    placed_at: AgreedTime,
    shipped_at: Option<AgreedTime>,
    /// On which day it should arrive.
    arrives: Option<Date>,
    notes: Vec<(String, AgreedTime)>,
}

#[haplak_db::model(table_id = 2, version = 1, encoding = "postcard")]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Seen {
    #[primary_key]
    id: u64,
    at: AgreedTime,
    until: ClusterTime,
}

fn models() -> Models {
    Models::new().define::<Order>().unwrap().define::<Seen>().unwrap()
}

fn place(db: &Database, n: u64) {
    let until = db.now() + Duration::from_secs(60);
    let now = AgreedTime::on_commit;
    db.write(|tx| {
        let o = tx.insert_serial(|id| Order { id, placed_at: now(), shipped_at: None, arrives: Date::new(2026, 12, 24), notes: vec![("9999999999999".into(), now())] })?;
        tx.insert(Seen { id: o.id, at: now(), until })?;
        if n.is_multiple_of(2) {
            tx.update(Order { shipped_at: Some(now()), arrives: None, ..o })?;
        }
        Ok(())
    })
    .unwrap();
}

/// Each row an export has, by model and key.
fn rows(text: &str) -> BTreeMap<String, J> {
    let lines = text.lines().map(|l| serde_json::from_str::<J>(l).unwrap());
    lines.filter(|l| l.get("value").is_some()).map(|l| (format!("{} {}", l["model"], l["key"]), l["value"].clone())).collect()
}

fn text(f: impl FnOnce(&mut Vec<u8>) -> Result<haplak_export::Summary, haplak_export::Error>) -> String {
    let mut buf = Vec::new();
    f(&mut buf).unwrap();
    String::from_utf8(buf).unwrap()
}

#[test]
fn a_change_export_agrees_with_a_snapshot() {
    let dir = temp_dir("times-changes");
    let db = open(&dir, free_port(), models());
    let start = db.applied().0;
    (0..6).for_each(|n| place(&db, n));
    let json = ExportOptions::new(Format::Json);
    let snapshot = rows(&text(|w| haplak_export::snapshot(&db, &json, w)));
    let changes = rows(&text(|w| haplak_export::changes(&db, start, &json, w)));
    assert_eq!((snapshot.len(), &snapshot), (13, &changes), "six of each, and the orders' counter");
    let sql = text(|w| haplak_export::changes(&db, start, &ExportOptions::new(Format::Postgres), w));
    assert!(sql.contains("'2026-12-24'") && !sql.contains("2286-"), "no placeholder is left: {sql}");
    let ddl = text(|w| haplak_export::snapshot(&db, &ExportOptions::new(Format::Mariadb), w));
    assert!(ddl.contains("`placed_at` DATETIME(6) NOT NULL") && ddl.contains("`arrives` DATE"), "{ddl}");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

fn backup(db: &Database, file: &std::path::Path) {
    let opts = ExportOptions { backup: true, ..ExportOptions::new(Format::Json) };
    haplak_export::snapshot(db, &opts, &mut std::fs::File::create(file).unwrap()).unwrap();
}

#[test]
fn a_backup_is_restored_with_its_times() {
    let dir = temp_dir("times-backup");
    let db = open(&dir.join("a"), free_port(), models());
    (0..4).for_each(|n| place(&db, n));
    let all = |db: &Database| db.read(Freshness::Local, |tx| Ok((tx.all::<Order>()?, tx.all::<Seen>()?))).unwrap();
    let before = all(&db);
    let file = dir.join("backup.jsonl");
    backup(&db, &file);
    // A row from a clock that has not got there yet.
    let ahead = haplak_db::testing::agreed_time((db.now() + Duration::from_secs(3600)).unix_ms());
    db.write(|tx| tx.insert(Seen { id: 99, at: ahead, until: ClusterTime::from_unix_ms(0) })).unwrap();
    let early = dir.join("early.jsonl");
    backup(&db, &early);
    db.shutdown().unwrap();

    let db = open(&dir.join("b"), free_port(), models());
    haplak_export::import_json(&db, &file).unwrap();
    assert_eq!(all(&db), before);
    // What is written next is agreed later than everything restored.
    place(&db, 1);
    let (orders, _) = all(&db);
    assert!(orders.iter().all(|o| o.placed_at <= orders.last().unwrap().placed_at));
    assert_eq!(db.read(Freshness::Local, |tx| tx.range_by(OrderIndex::placed_at, ..)).unwrap(), orders, "in the index too");
    db.shutdown().unwrap();

    let db = open(&dir.join("c"), free_port(), models());
    let refused = haplak_export::import_json(&db, &early);
    assert!(matches!(&refused, Err(e) if e.to_string().contains("clocks")), "{refused:?}");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
