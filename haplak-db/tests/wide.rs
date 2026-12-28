//! The data console with integers of 128 bits: keys, fields, and a view's total past 64 bits.

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::console::Console;
use haplak_db::pure::console::parse;
use haplak_db::{Database, DbConfig, Models, Ref};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Meter {
    #[primary_key]
    id: u128,
    #[index]
    owed: i128,
}

#[haplak_db::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Reading {
    #[primary_key]
    id: u32,
    meter: Ref<Meter>,
    #[sum(by = meter)]
    units: u64,
}

#[haplak_db::db_view(of = Meter)]
#[derive(Clone, Debug)]
struct Usage {
    #[row]
    meter: Meter,
    #[sum(ReadingSum::units_by_meter)]
    units: u128,
}

fn models() -> Models {
    Models::new().define::<Meter>().unwrap().define::<Reading>().unwrap().view::<Usage>().unwrap()
}

#[test]
fn the_console_reads_shows_and_compares_them() {
    let dir = temp_dir("wide-console");
    let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    let most = u128::MAX;
    db.write(|tx| {
        let big = Meter { id: most, owed: i128::MIN };
        tx.insert(Meter { id: 1, owed: -5 })?;
        tx.insert(big.clone())?;
        for id in [1, 2] {
            tx.insert(Reading { id, meter: Ref::of(&big), units: u64::MAX })?;
        }
        Ok(())
    })
    .unwrap();
    let (models, snapshot) = (models(), db.snapshot().unwrap());
    let console = Console::new(&models, &snapshot);
    let ask = |line: &str| console.answer(&parse(line).unwrap().unwrap()).unwrap_or_else(|e| panic!("{line}: {e}"));

    let shown = ask(&format!("get Meter {most}"));
    assert!(shown.contains(&most.to_string()) && shown.contains(&i128::MIN.to_string()) && !shown.contains('"'), "{shown}");
    assert_eq!(ask(&format!("count Meter owed {}", i128::MIN)), "1 row");
    let total = (2 * u128::from(u64::MAX)).to_string();
    let usage = ask(&format!("get Usage {most}"));
    assert!(usage.contains(&total), "{usage}");

    let rows = |q: &str| console.select_rows(q).unwrap_or_else(|e| panic!("{q}: {e}"));
    assert_eq!(rows("SELECT id FROM Meter WHERE owed < -9223372036854775809"), [[json!(most.to_string())]]);
    assert_eq!(rows("SELECT id FROM Meter WHERE owed = -5"), [[json!("1")]]);
    assert_eq!(rows("SELECT id FROM Usage WHERE units > 18446744073709551615"), [[json!(most.to_string())]]);
    drop(snapshot);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
