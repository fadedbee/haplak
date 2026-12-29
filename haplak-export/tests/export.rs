//! Exports from a single-node cluster: snapshots in every format (against golden files),
//! change exports, stopping at a change of shape, the live stream, offline exports, and
//! restoring a JSON backup into a new cluster.
//!
//! Set `UPDATE_GOLDEN=1` to rewrite the golden files after a deliberate change of output.

mod common;

use haplak_db::{Database, Freshness};
use haplak_export::{ExportOptions, Format, StreamItem};
use common::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

fn export_to_string(f: impl FnOnce(&mut Vec<u8>) -> Result<haplak_export::Summary, haplak_export::Error>) -> (String, haplak_export::Summary) {
    let mut buf = Vec::new();
    let s = f(&mut buf).unwrap();
    (String::from_utf8(buf).unwrap(), s)
}

fn golden(name: &str, text: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name);
    let got = normalise(text);
    if std::env::var_os("UPDATE_GOLDEN").is_some() || !path.exists() {
        std::fs::write(&path, &got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap();
    assert_eq!(got, want, "{name} differs from its golden file (UPDATE_GOLDEN=1 to accept)");
}

fn seed(db: &Database) {
    db.write(|tx| {
        for id in 1..=4 {
            tx.insert(account(id))?;
        }
        for n in 0..3 {
            tx.insert(event(n))?;
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn snapshots_match_their_golden_files() {
    let dir = temp_dir("golden");
    let db = open(&dir, free_port(), models());
    seed(&db);
    for (format, name) in [(Format::Json, "snapshot.jsonl"), (Format::Mariadb, "snapshot.mariadb.sql"), (Format::Postgres, "snapshot.postgres.sql")] {
        let (text, s) = export_to_string(|w| haplak_export::snapshot(&db, &ExportOptions::new(format), w));
        assert_eq!(s.rows, 7);
        assert_eq!(s.next, db.applied().0);
        golden(name, &text);
    }
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_json_backup_restores_into_a_new_cluster() {
    let dir = temp_dir("restore");
    let db = open(&dir.join("a"), free_port(), models());
    seed(&db);
    db.write(|tx| {
        let mut a = tx.get::<Account, _>(&2)?.unwrap();
        a.phone = Some("+44 1225 000000".into());
        tx.update(a)
    })
    .unwrap();
    let with = dir.join("with.jsonl");
    let mut opts = ExportOptions::new(Format::Json);
    opts.backup = true;
    opts.blobs_dir = Some(dir.join("with.jsonl.blobs"));
    haplak_export::snapshot(&db, &opts, &mut std::fs::File::create(&with).unwrap()).unwrap();
    let without = dir.join("without.jsonl");
    haplak_export::snapshot(&db, &ExportOptions::new(Format::Json), &mut std::fs::File::create(&without).unwrap()).unwrap();
    assert!(std::fs::read_to_string(&with).unwrap().contains("+44 1225 000000"));
    assert!(!std::fs::read_to_string(&without).unwrap().contains("+44 1225 000000"), "a skipped field is left out");
    let before: Vec<Account> = db.read(Freshness::Local, |tx| tx.all::<Account>()).unwrap();
    db.shutdown().unwrap();

    let db = open(&dir.join("b"), free_port(), models());
    let done = haplak_export::import_json(&db, &with).unwrap();
    assert_eq!((done.rows, done.uploaded), (7, 0));
    let after: Vec<Account> = db.read(Freshness::Local, |tx| tx.all::<Account>()).unwrap();
    assert_eq!(before, after);
    assert_eq!(db.read(Freshness::Local, |tx| tx.all::<Event>()).unwrap(), (0..3).map(event).collect::<Vec<_>>());
    // Importing again into a database that has rows is refused.
    assert!(haplak_export::import_json(&db, &with).is_err());
    db.shutdown().unwrap();
    // An export that isn't a backup is refused.
    let db = open(&dir.join("c"), free_port(), models());
    assert!(matches!(haplak_export::import_json(&db, &without), Err(haplak_export::Error::Refused(m)) if m.contains("backup")));
    db.shutdown().unwrap();
    // A damaged backup is refused before anything is written.
    let mut text = std::fs::read_to_string(&with).unwrap();
    text = text.replacen("User O'1", "User O'9", 1);
    std::fs::write(dir.join("damaged.jsonl"), text).unwrap();
    let db = open(&dir.join("d"), free_port(), models());
    assert!(matches!(haplak_export::import_json(&db, &dir.join("damaged.jsonl")), Err(haplak_export::Error::Refused(m)) if m.contains("damaged")));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn changes_follow_the_writes() {
    let dir = temp_dir("changes");
    let db = open(&dir, free_port(), models());
    seed(&db);
    let (_, snap) = export_to_string(|w| haplak_export::snapshot(&db, &ExportOptions::new(Format::Json), w));
    db.write(|tx| {
        let mut a = tx.get::<Account, _>(&1)?.unwrap();
        a.balance_pence = 1;
        a.phone = Some("07000".into());
        tx.update(a)?;
        tx.delete::<Account, _>(&4)?;
        tx.insert(account(5))
    })
    .unwrap();
    // A transaction that aborts changes nothing (its insert's key is taken).
    assert!(db.write(|tx| tx.insert(account(5))).is_err());
    let (text, s) = export_to_string(|w| haplak_export::changes(&db, snap.next, &ExportOptions::new(Format::Json), w));
    assert_eq!(s.next, db.applied().0);
    let ops: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let kinds: Vec<(String, String)> = ops
        .iter()
        .filter_map(|o| o.get("op").map(|op| (op.as_str().unwrap().to_string(), o.get("key").map(|k| k.to_string()).unwrap_or_default())))
        .collect();
    assert_eq!(
        kinds,
        vec![("delete".into(), "4".into()), ("put".into(), "1".into()), ("put".into(), "5".into())]
    );
    assert_eq!(ops.last().unwrap()["next"], s.next);
    // Nothing since then: an empty export.
    let (_, again) = export_to_string(|w| haplak_export::changes(&db, s.next, &ExportOptions::new(Format::Json), w));
    assert_eq!(again.rows, 0);
    // SQL change files render too: deletes, then inserts, inside the guard.
    for f in [Format::Mariadb, Format::Postgres] {
        let (sql, _) = export_to_string(|w| haplak_export::changes(&db, snap.next, &ExportOptions::new(f), w));
        assert!(sql.contains("copy_must_be_at_slot_") && sql.contains("DELETE FROM") && sql.contains("INSERT INTO"), "{sql}");
    }
    // A slot not applied yet is refused.
    assert!(haplak_export::changes(&db, s.next + 10, &ExportOptions::new(Format::Json), &mut Vec::new()).is_err());
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_index_only_version_carries_on_and_a_new_shape_stops_changes() {
    let dir = temp_dir("versions");
    let port = free_port();
    let db = open(&dir, port, models());
    seed(&db);
    let (_, snap) = export_to_string(|w| haplak_export::snapshot(&db, &ExportOptions::new(Format::Json), w));
    // Version 2: an index on `name`, the same fields.
    let node = db.close().unwrap();
    let models2 = haplak_db::Models::new().define::<v2::Account>().unwrap().reads_older::<v2::Account>().define::<Event>().unwrap();
    let db = Database::open(node, models2, db_config(&dir)).unwrap();
    db.migrate::<v2::Account>().unwrap();
    let (text, _) = export_to_string(|w| haplak_export::changes(&db, snap.next, &ExportOptions::new(Format::Json), w));
    assert!(text.contains(r#""op":"index""#) && text.contains(r#""create":{"name":false}"#), "{text}");
    let (sql, _) = export_to_string(|w| haplak_export::changes(&db, snap.next, &ExportOptions::new(Format::Postgres), w));
    assert!(sql.contains(r#"CREATE INDEX IF NOT EXISTS "account__name""#), "{sql}");
    // Version 3: a new field. Changes across it are refused, naming the model and slot.
    let node = db.close().unwrap();
    let models3 = haplak_db::Models::new().define::<v3::Account>().unwrap().reads_older::<v3::Account>().define::<Event>().unwrap();
    let db = Database::open(node, models3, db_config(&dir)).unwrap();
    match haplak_export::changes(&db, snap.next, &ExportOptions::new(Format::Json), &mut Vec::new()) {
        Err(haplak_export::Error::SchemaChanged(s)) => assert_eq!((s.model.as_str(), s.from, s.to), ("Account", Some(2), 3)),
        other => panic!("expected SchemaChanged, got {other:?}"),
    }
    // A fresh snapshot in the new shape works (older rows read through serde's defaults), and
    // changes from it go on.
    let (text, snap3) = export_to_string(|w| haplak_export::snapshot(&db, &ExportOptions::new(Format::Json), w));
    assert!(text.contains(r#""vip":false"#));
    db.write(|tx| tx.insert(v3::Account { vip: true, ..serde_json::from_value(serde_json::to_value(account(9)).unwrap()).unwrap() })).unwrap();
    let (text, _) = export_to_string(|w| haplak_export::changes(&db, snap3.next, &ExportOptions::new(Format::Json), w));
    assert!(text.contains(r#""vip":true"#));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_stream_delivers_slots_as_they_are_applied() {
    let dir = temp_dir("stream");
    let db = Arc::new(open(&dir, free_port(), models()));
    seed(&db);
    let from = db.applied().0;
    let mut stream = haplak_export::stream(db.clone(), from, ExportOptions::new(Format::Postgres)).unwrap();
    assert!(matches!(stream.next(), Some(StreamItem::Start(s)) if s.contains("SET TIME ZONE")));
    db.write(|tx| tx.insert(account(10))).unwrap();
    match stream.next() {
        Some(StreamItem::Slot { slot, text, .. }) => {
            assert!(slot >= from);
            assert!(text.starts_with("BEGIN;") && text.contains("INSERT INTO \"account\"") && text.trim_end().ends_with("COMMIT;"), "{text}");
        }
        other => panic!("expected a slot, got {other:?}"),
    }
    drop(stream);
    // A stream from a slot not applied yet is refused.
    assert!(haplak_export::stream(db.clone(), from + 100, ExportOptions::new(Format::Json)).is_err());
    let db = Arc::try_unwrap(db).ok().unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_stopped_nodes_files_export_as_the_running_node_did() {
    let dir = temp_dir("offline");
    let port = free_port();
    let db = open(&dir, port, models());
    seed(&db);
    let (online, first) = export_to_string(|w| haplak_export::snapshot(&db, &ExportOptions::new(Format::Mariadb), w));
    db.write(|tx| tx.delete::<Account, _>(&1).map(|_| ())).unwrap();
    let (online_changes, _) = export_to_string(|w| haplak_export::changes(&db, first.next, &ExportOptions::new(Format::Json), w));
    let cluster = db.node().status().snapshot().cluster;
    db.shutdown().unwrap();
    let node = node_config(&dir, port).normalise().unwrap();
    let data_dir = node.data_dir.unwrap();
    // The changes, read from the files.
    let (offline_changes, _) =
        export_to_string(|w| haplak_export::export_offline(&models(), &dir.join("db.redb"), &data_dir, &cluster, Some(first.next), &ExportOptions::new(Format::Json), w));
    assert_eq!(normalise(&online_changes), normalise(&offline_changes));
    // A snapshot now has one account fewer than the first.
    let (offline, s) = export_to_string(|w| haplak_export::export_offline(&models(), &dir.join("db.redb"), &data_dir, &cluster, None, &ExportOptions::new(Format::Mariadb), w));
    assert_eq!(s.rows, 6);
    assert_ne!(normalise(&online), normalise(&offline));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn refusals_name_what_is_wrong() {
    let dir = temp_dir("refusals");
    let db = open(&dir, free_port(), models());
    seed(&db);
    let mut opts = ExportOptions::new(Format::Json);
    opts.models = vec!["Nope".into()];
    let e = haplak_export::snapshot(&db, &opts, &mut Vec::new()).unwrap_err().to_string();
    assert!(e.contains("no model \"Nope\"") && e.contains("Account"), "{e}");
    // By table name works too.
    opts.models = vec!["account".into()];
    let (text, s) = export_to_string(|w| haplak_export::snapshot(&db, &opts, w));
    assert_eq!(s.models, vec!["Account".to_string()]);
    assert!(!text.contains("\"Event\""));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[haplak_db::model(table_id = 5, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Member {
    #[primary_key]
    id: u64,
    name: String,
    #[secret]
    password_hash: String,
}

/// Its key is secret, so its rows can't be told apart without it.
#[haplak_db::model(table_id = 6, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Pass {
    #[secret]
    #[primary_key]
    code: String,
    member: u64,
}

#[test]
fn only_a_backup_holds_secrets() {
    let dir = temp_dir("secrets");
    let known = || haplak_db::Models::new().define::<Member>().unwrap().define::<Pass>().unwrap();
    let db = open(&dir.join("a"), free_port(), known());
    let from = db.snapshot().unwrap().next_slot();
    let ann = Member { id: 1, name: "Ann".into(), password_hash: "$argon2id$hash".into() };
    let pass = Pass { code: "open-sesame".into(), member: 1 };
    let (row, card) = (ann.clone(), pass.clone());
    db.write(move |tx| {
        tx.put(row.clone())?;
        tx.put(card.clone())
    })
    .unwrap();

    for format in [Format::Json, Format::Mariadb, Format::Postgres] {
        let opts = ExportOptions::new(format);
        let (whole, s) = export_to_string(|w| haplak_export::snapshot(&db, &opts, w));
        let (changes, c) = export_to_string(|w| haplak_export::changes(&db, from, &opts, w));
        for (text, s) in [(&whole, &s), (&changes, &c)] {
            assert!(text.contains("Ann") && !text.contains("argon2id") && !text.contains("open-sesame"), "{format:?}: {text}");
            assert_eq!((s.models.as_slice(), s.left_out.as_slice()), (["Member".to_string()].as_slice(), ["Pass".to_string()].as_slice()), "{format:?}");
        }
        assert!(format == Format::Json || !whole.contains("password_hash"), "nor is there a column for it: {whole}");
        let named = ExportOptions { models: vec!["Pass".into()], ..ExportOptions::new(format) };
        let e = haplak_export::snapshot(&db, &named, &mut Vec::new()).unwrap_err().to_string();
        assert!(e.contains("Pass") && e.contains("--backup"), "{e}");
    }

    let backup = dir.join("backup.jsonl");
    let opts = ExportOptions { backup: true, blobs_dir: Some(dir.join("backup.jsonl.blobs")), ..ExportOptions::new(Format::Json) };
    let s = haplak_export::snapshot(&db, &opts, &mut std::fs::File::create(&backup).unwrap()).unwrap();
    assert_eq!((s.models.len(), s.left_out.len()), (2, 0));
    db.shutdown().unwrap();
    let db = open(&dir.join("b"), free_port(), known());
    haplak_export::import_json(&db, &backup).unwrap();
    assert_eq!(db.read(Freshness::Local, |tx| tx.all::<Member>()).unwrap(), [ann]);
    assert_eq!(db.read(Freshness::Local, |tx| tx.all::<Pass>()).unwrap(), [pass]);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
