//! Checked references in exports: foreign keys in SQL, added after the rows; MariaDB change
//! files with their checks off; the JSON header recording them; and a backup imported in an
//! order every node's checks accept, cycles and all. (Loading into real databases is in
//! `databases.rs`.)

mod common;

use common::shop::{self, Purchase, User};
use common::{free_port, open, temp_dir};
use haplak_db::Freshness;
use haplak_export::{ExportOptions, Format};

fn export(db: &haplak_db::Database, opts: &ExportOptions) -> String {
    let mut out = Vec::new();
    haplak_export::snapshot(db, opts, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn sql_snapshots_add_foreign_keys_once_every_table_is_loaded() {
    let dir = temp_dir("fk-sql");
    let db = open(&dir, free_port(), shop::models());
    db.write(shop::fill).unwrap();

    let pg = export(&db, &ExportOptions::new(Format::Postgres));
    let fks: Vec<&str> = pg.lines().filter(|l| l.contains("FOREIGN KEY")).collect();
    assert_eq!(
        fks,
        [
            r#"ALTER TABLE "purchase" ADD CONSTRAINT "purchase__customer__fk" FOREIGN KEY ("customer") REFERENCES "user" ("username") DEFERRABLE INITIALLY DEFERRED;"#,
            r#"ALTER TABLE "user" ADD CONSTRAINT "user__invited_by__fk" FOREIGN KEY ("invited_by") REFERENCES "user" ("username") DEFERRABLE INITIALLY DEFERRED;"#,
            r#"ALTER TABLE "product" ADD CONSTRAINT "product__category__fk" FOREIGN KEY ("category") REFERENCES "category" ("name") DEFERRABLE INITIALLY DEFERRED;"#,
        ]
    );
    // After the last table's rows; unchecked references (a purchase's product) have none.
    let last_rows = pg.rfind("\\.\n").unwrap();
    assert!(pg.find("ALTER TABLE").unwrap() > last_rows);

    let mut maria = Vec::new();
    let next = haplak_export::snapshot(&db, &ExportOptions::new(Format::Mariadb), &mut maria).unwrap().next;
    let maria = String::from_utf8(maria).unwrap();
    assert!(maria.contains("ALTER TABLE `user` ADD CONSTRAINT `user__invited_by__fk` FOREIGN KEY (`invited_by`) REFERENCES `user` (`username`) ON DELETE SET NULL;"));
    assert!(maria.contains("FOREIGN KEY (`category`) REFERENCES `category` (`name`) ON DELETE RESTRICT;"));
    // A change file turns MariaDB's checks off while it applies, and on again.
    // (Forgetting Ann clears her purchases' customer and Bob's inviter in the same change.)
    db.write(|tx| tx.delete::<User, _>("ann")).unwrap();
    let mut changes = Vec::new();
    haplak_export::changes(&db, next, &ExportOptions::new(Format::Mariadb), &mut changes).unwrap();
    let changes = String::from_utf8(changes).unwrap();
    let (off, on) = (changes.find("FOREIGN_KEY_CHECKS = 0").unwrap(), changes.rfind("FOREIGN_KEY_CHECKS = 1").unwrap());
    assert!(off < changes.find("INSERT INTO `purchase`").unwrap() && on > changes.rfind("COMMIT").unwrap());

    // The JSON header records each check.
    let json = export(&db, &ExportOptions::new(Format::Json));
    let header: serde_json::Value = serde_json::from_str(json.lines().next().unwrap()).unwrap();
    assert_eq!(header["models"]["Purchase"]["references"], serde_json::json!({"customer": {"model": "User", "on_delete": "set_null"}}));
    assert_eq!(header["models"]["Product"]["references"], serde_json::json!({"category": {"model": "Category", "on_delete": "restrict"}}));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_backup_imports_in_an_order_the_checks_accept() {
    let dir = temp_dir("fk-import");
    let db = open(&dir.join("a"), free_port(), shop::models());
    db.write(shop::fill).unwrap();
    let backup = dir.join("backup.jsonl");
    let mut opts = ExportOptions::new(Format::Json);
    opts.backup = true;
    opts.blobs_dir = Some(dir.join("backup.jsonl.blobs"));
    haplak_export::snapshot(&db, &opts, &mut std::fs::File::create(&backup).unwrap()).unwrap();
    // Purchases come first in the file, before the users they name, and the users invite
    // each other round a cycle.
    let first_row: serde_json::Value = serde_json::from_str(std::fs::read_to_string(&backup).unwrap().lines().nth(1).unwrap()).unwrap();
    assert_eq!(first_row["model"], "Purchase");

    let fresh = open(&dir.join("b"), free_port(), shop::models());
    let done = haplak_export::import_json(&fresh, &backup).unwrap();
    assert_eq!(done.rows, 10, "nine rows, and the purchases' counter");
    let read = |db: &haplak_db::Database| db.read(Freshness::Local, |tx| Ok((tx.all::<User>()?, tx.all::<Purchase>()?))).unwrap();
    assert_eq!(read(&fresh), read(&db), "the same rows, invitations and all");
    // And the checks are in force in the new cluster.
    let e = fresh.write(|tx| tx.insert(Purchase { id: 9, customer: Some(shop::reference("dan")), product: haplak_db::Id::new("cosy".into()) })).unwrap_err();
    assert!(matches!(e, haplak_db::Error::ForeignKeyViolation { .. }), "{e}");
    db.shutdown().unwrap();
    fresh.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
