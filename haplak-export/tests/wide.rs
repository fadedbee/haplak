//! Integers of 128 bits in exports: digits in SQL's decimal columns, strings in JSON, and back
//! again from a JSON backup.

mod common;

use common::wide::{self, Meter, Packed};
use common::{free_port, open, temp_dir};
use haplak_db::{Database, Freshness};
use haplak_export::{ExportOptions, Format};
use serde_json::{Value, json};

const MOST: &str = "340282366920938463463374607431768211455"; // u128::MAX
const LEAST: &str = "-170141183460469231731687303715884105728"; // i128::MIN

fn text(f: impl FnOnce(&mut Vec<u8>) -> Result<haplak_export::Summary, haplak_export::Error>) -> (String, u64) {
    let mut out = Vec::new();
    let s = f(&mut out).unwrap();
    (String::from_utf8(out).unwrap(), s.next)
}

fn rows(db: &Database) -> (Vec<Meter>, Vec<Packed>) {
    db.read(Freshness::Local, |tx| Ok((tx.all::<Meter>()?, tx.all::<Packed>()?))).unwrap()
}

#[test]
fn json_has_them_as_strings_and_a_backup_restores_them() {
    let dir = temp_dir("wide-json");
    let db = open(&dir.join("a"), free_port(), wide::models());
    db.write(wide::fill).unwrap();
    let mut opts = ExportOptions::new(Format::Json);
    opts.backup = true;
    let (file, slot) = text(|w| haplak_export::snapshot(&db, &opts, w));
    let lines: Vec<Value> = file.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let row = |model: &str, id: &str| lines.iter().find(|l| l["model"] == model && l["value"]["id"] == id).unwrap_or_else(|| panic!("no {model} {id} in {file}"));
    assert_eq!(row("Meter", MOST)["key"], json!(MOST));
    assert_eq!(
        row("Meter", MOST)["value"],
        json!({"id": MOST, "owed": LEAST, "spare": MOST, "list": [LEAST, "0"], "map": {"most": MOST}, "reading": {"high": MOST, "low": LEAST}})
    );
    // A small one is a string too: its type doesn't depend on its size.
    assert_eq!(row("Meter", "1")["value"]["owed"], json!("-5"));
    assert_eq!(row("Packed", LEAST)["value"], json!({"id": LEAST, "size": MOST, "reading": {"high": MOST, "low": LEAST}}));

    let path = dir.join("backup.jsonl");
    std::fs::write(&path, &file).unwrap();
    let new = open(&dir.join("b"), free_port(), wide::models());
    assert_eq!(haplak_export::import_json(&new, &path).unwrap().rows, 7);
    assert_eq!(rows(&new), rows(&db));
    new.shutdown().unwrap();

    // Changes: a row put, and one deleted, which is named by its key alone.
    db.write(|tx| {
        tx.update(wide::meter(u128::MAX, i128::MAX))?;
        tx.delete::<Packed, _>(&i128::MIN).map(|_| ())
    })
    .unwrap();
    let (changes, _) = text(|w| haplak_export::changes(&db, slot, &ExportOptions::new(Format::Json), w));
    assert!(changes.contains(&format!("\"owed\":\"{}\"", i128::MAX)), "{changes}");
    assert!(changes.contains(&format!("\"key\":\"{LEAST}\"")), "{changes}");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sql_has_their_digits() {
    let dir = temp_dir("wide-sql");
    let db = open(&dir, free_port(), wide::models());
    db.write(wide::fill).unwrap();
    for (format, column, q) in [(Format::Mariadb, "DECIMAL(39,0)", '`'), (Format::Postgres, "NUMERIC(39,0)", '"')] {
        let opts = ExportOptions::new(format);
        let (sql, slot) = text(|w| haplak_export::snapshot(&db, &opts, w));
        assert!(sql.contains(&format!("{q}owed{q} {column} NOT NULL")), "{sql}");
        for digits in [MOST, LEAST, "18446744073709551616", "-9223372036854775809"] {
            assert!(sql.contains(digits) && !sql.contains(&format!("'{digits}'")), "{format:?} {digits}: {sql}");
        }
        db.write(|tx| tx.delete::<Meter, _>(&u128::MAX)).unwrap();
        let (changes, _) = text(|w| haplak_export::changes(&db, slot, &opts, w));
        assert!(changes.contains(&format!("DELETE FROM {q}meter{q}")) && changes.contains(MOST), "{changes}");
        db.write(|tx| tx.insert(wide::meter(u128::MAX, i128::MIN))).unwrap();
    }
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
