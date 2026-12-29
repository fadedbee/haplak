//! Real MariaDB 10.11 and PostgreSQL 14 servers, in throwaway Docker containers: a snapshot
//! loads, a change file applied to it (twice) gives exactly what a later snapshot does, a
//! change file meant for another slot is refused by its guard, and checked references are
//! foreign keys that hold.
//!
//! Ignored by default (they need Docker, and the `mariadb` and `psql` clients):
//! `cargo test -p haplak-export --all-features --test databases -- --ignored`.

mod common;

use haplak_db::Database;
use haplak_export::{ExportOptions, Format};
use common::*;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// A container, removed when dropped, with the volume its image keeps the database in (which
/// `docker rm` leaves behind unless told, even for a container run with `--rm`).
struct Container {
    id: String,
    port: u16,
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", "--volumes", &self.id]).output();
    }
}

fn docker_run(image: &str, inner: u16, env: &[&str]) -> Container {
    let port = free_port();
    let mut args = vec!["run".to_string(), "-d".into(), "--rm".into(), "-p".into(), format!("127.0.0.1:{port}:{inner}")];
    for e in env {
        args.extend(["-e".to_string(), e.to_string()]);
    }
    args.push(image.into());
    let out = Command::new("docker").args(&args).output().expect("docker runs");
    assert!(out.status.success(), "docker run {image}: {}", String::from_utf8_lossy(&out.stderr));
    Container { id: String::from_utf8(out.stdout).unwrap().trim().to_string(), port }
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !ready() {
        assert!(Instant::now() < deadline, "{what} didn't start");
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn ok(out: Output, what: &str) -> String {
    assert!(out.status.success(), "{what}: {}", String::from_utf8_lossy(&out.stderr));
    // Bytes columns print as raw bytes in MariaDB's batch output.
    String::from_utf8_lossy(&out.stdout).into_owned()
}

trait Server {
    /// Creates an empty database.
    fn create(&self, db: &str);
    /// Runs a file against a database: its output, or its error.
    fn run_file(&self, db: &str, file: &std::path::Path) -> Output;
    /// A table's rows, in key order (`key`: its columns, separated by commas), as text.
    fn rows(&self, db: &str, table: &str, key: &str) -> String;
    fn format(&self) -> Format;
}

/// `a,b` as `"a", "b"`, quoted with `q`.
fn order_by(key: &str, q: char) -> String {
    key.split(',').map(|k| format!("{q}{}{q}", k.trim())).collect::<Vec<_>>().join(", ")
}

struct MariaDb(Container);

impl MariaDb {
    fn client(&self) -> Command {
        let mut c = Command::new("mariadb");
        c.args(["--protocol=tcp", "-h", "127.0.0.1", "-P", &self.0.port.to_string(), "-uroot", "-ppw", "--skip-ssl"]);
        c
    }
}

impl Server for MariaDb {
    fn create(&self, db: &str) {
        ok(self.client().args(["-e", &format!("CREATE DATABASE {db}")]).output().unwrap(), "create");
    }
    fn run_file(&self, db: &str, file: &std::path::Path) -> Output {
        self.client().arg(db).stdin(std::fs::File::open(file).unwrap()).output().unwrap()
    }
    fn rows(&self, db: &str, table: &str, key: &str) -> String {
        ok(self.client().args(["-N", "-B", db, "-e", &format!("SELECT * FROM `{table}` ORDER BY {}", order_by(key, '`'))]).output().unwrap(), "select")
    }
    fn format(&self) -> Format {
        Format::Mariadb
    }
}

struct Postgres(Container);

impl Postgres {
    fn url(&self, db: &str) -> String {
        format!("postgresql://postgres:pw@127.0.0.1:{}/{db}", self.0.port)
    }
}

impl Server for Postgres {
    fn create(&self, db: &str) {
        ok(Command::new("psql").args([&self.url("postgres"), "-c", &format!("CREATE DATABASE {db}")]).output().unwrap(), "create");
    }
    fn run_file(&self, db: &str, file: &std::path::Path) -> Output {
        Command::new("psql").args([&self.url(db), "-q", "-f", file.to_str().unwrap()]).output().unwrap()
    }
    fn rows(&self, db: &str, table: &str, key: &str) -> String {
        ok(Command::new("psql").args([&self.url(db), "-At", "-c", &format!("SELECT * FROM \"{table}\" ORDER BY {}", order_by(key, '"'))]).output().unwrap(), "select")
    }
    fn format(&self) -> Format {
        Format::Postgres
    }
}

fn mariadb() -> MariaDb {
    let s = MariaDb(docker_run("mariadb:10.11", 3306, &["MARIADB_ROOT_PASSWORD=pw"]));
    wait_for("MariaDB", || s.client().args(["-e", "SELECT 1"]).output().is_ok_and(|o| o.status.success()));
    s
}

fn postgres() -> Postgres {
    let s = Postgres(docker_run("postgres:14", 5432, &["POSTGRES_PASSWORD=pw"]));
    wait_for("PostgreSQL", || Command::new("psql").args([&s.url("postgres"), "-c", "SELECT 1"]).output().is_ok_and(|o| o.status.success()));
    s
}

fn export(dir: &std::path::Path, name: &str, f: impl FnOnce(&mut std::fs::File) -> Result<haplak_export::Summary, haplak_export::Error>) -> (std::path::PathBuf, u64) {
    let path = dir.join(name);
    let s = f(&mut std::fs::File::create(&path).unwrap()).unwrap();
    (path, s.next)
}

fn changes_equal_snapshots(server: &dyn Server) {
    let dir = temp_dir(&format!("db-{:?}", server.format()));
    let db: Database = open(&dir, free_port(), models());
    let opts = ExportOptions::new(server.format());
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
    let (first, a) = export(&dir, "a.sql", |w| haplak_export::snapshot(&db, &opts, w));

    db.write(|tx| {
        let mut one = tx.get::<Account, _>(&1)?.unwrap();
        one.balance_pence = 1_000_000;
        one.note = Some("it's changed".into());
        tx.update(one)?;
        tx.delete::<Account, _>(&4)?;
        tx.insert(account(5))?;
        tx.insert(event(7))?;
        tx.delete::<Event, _>(&("ev1".to_string(), 1u32)).map(|_| ())
    })
    .unwrap();
    // Two rows swap a unique key in one transaction.
    db.write(|tx| {
        let mut two = tx.get::<Account, _>(&2)?.unwrap();
        let mut three = tx.get::<Account, _>(&3)?.unwrap();
        std::mem::swap(&mut two.email, &mut three.email);
        tx.update(two)?;
        tx.update(three).map(|_| ())
    })
    .unwrap();
    // A field left out of exports, set (an update all the same), then blanked.
    db.write(|tx| {
        let mut five = tx.get::<Account, _>(&5)?.unwrap();
        five.phone = Some("07000 000000".into());
        tx.update(five).map(|_| ())
    })
    .unwrap();
    let (earlier, b0) = export(&dir, "earlier.sql", |w| haplak_export::changes(&db, a, &opts, w));
    db.write(|tx| {
        let mut five = tx.get::<Account, _>(&5)?.unwrap();
        five.phone = None;
        tx.update(five).map(|_| ())
    })
    .unwrap();
    db.write(|tx| tx.insert(account(6))).unwrap();
    let (changes, b) = export(&dir, "changes.sql", |w| haplak_export::changes(&db, a, &opts, w));
    let (later, _) = export(&dir, "b.sql", |w| haplak_export::snapshot(&db, &opts, w));
    let (empty, _) = export(&dir, "empty.sql", |w| haplak_export::changes(&db, b, &opts, w));
    assert!(b0 < b);

    // The copy: the first snapshot, then the changes (twice: the same result).
    server.create("copy");
    ok(server.run_file("copy", &first), "load the first snapshot");
    ok(server.run_file("copy", &changes), "apply the changes");
    ok(server.run_file("copy", &changes), "apply the changes again");
    // A fresh load of the later snapshot.
    server.create("fresh");
    ok(server.run_file("fresh", &later), "load the later snapshot");
    for (table, key) in [("account", "id"), ("event", "id"), ("haplak_export", "k")] {
        let (c, f) = (server.rows("copy", table, key), server.rows("fresh", table, key));
        if table == "haplak_export" {
            // The same cluster, slot and versions (the time each export saw may differ).
            let strip = |s: &str| s.lines().filter(|l| !l.starts_with("time")).collect::<Vec<_>>().join("\n");
            assert_eq!(strip(&c), strip(&f));
        } else {
            assert_eq!(c, f, "{table}: the copy differs from a fresh snapshot");
        }
    }
    // The swap held, 4 is gone and 6 arrived.
    let accounts = server.rows("fresh", "account", "id");
    assert!(accounts.contains("user3@example.org") && !accounts.contains("user4@example.org") && accounts.contains("user6@example.org"), "{accounts}");

    // A change file for another slot is refused by its guard, and changes nothing.
    server.create("old");
    ok(server.run_file("old", &first), "load the first snapshot");
    let before = server.rows("old", "account", "id");
    let refused = server.run_file("old", &empty);
    assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("copy_must_be_at_slot"), "{}", String::from_utf8_lossy(&refused.stderr));
    assert_eq!(server.rows("old", "account", "id"), before);
    // A change file starting where the copy is applies (one that ends earlier, here).
    ok(server.run_file("old", &earlier), "apply the earlier changes");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore]
fn mariadb_changes_equal_snapshots() {
    changes_equal_snapshots(&mariadb());
}

#[test]
#[ignore]
fn postgres_changes_equal_snapshots() {
    changes_equal_snapshots(&postgres());
}

/// Checked references load as foreign keys (after every table, whatever order the tables
/// come in), a change that forgets a user (clearing what refers to her, round a cycle of
/// invitations) applies with them in force, and they refuse what haplak-db would.
fn foreign_keys_hold(server: &dyn Server) {
    use common::shop::{self, User};
    let dir = temp_dir(&format!("fk-{:?}", server.format()));
    let db: Database = open(&dir, free_port(), shop::models());
    let opts = ExportOptions::new(server.format());
    db.write(shop::fill).unwrap();
    let (first, a) = export(&dir, "a.sql", |w| haplak_export::snapshot(&db, &opts, w));
    db.write(|tx| tx.delete::<User, _>("ann")).unwrap();
    let (changes, _) = export(&dir, "changes.sql", |w| haplak_export::changes(&db, a, &opts, w));
    let (later, _) = export(&dir, "b.sql", |w| haplak_export::snapshot(&db, &opts, w));

    server.create("copy");
    ok(server.run_file("copy", &first), "load the first snapshot");
    ok(server.run_file("copy", &changes), "apply the changes");
    ok(server.run_file("copy", &changes), "apply the changes again");
    server.create("fresh");
    ok(server.run_file("fresh", &later), "load the later snapshot");
    for (table, key) in [("user", "username"), ("purchase", "id"), ("product", "code"), ("category", "name")] {
        assert_eq!(server.rows("copy", table, key), server.rows("fresh", table, key), "{table}");
    }
    assert!(!server.rows("copy", "user", "username").contains("ann"));

    // A serial key is an identity column whose counter followed haplak-db's: a row inserted
    // there without an id gets the next one, 4.
    let new_row = dir.join("new.sql");
    std::fs::write(&new_row, "INSERT INTO purchase (customer, product) VALUES ('bob', 'teapot');\n").unwrap();
    ok(server.run_file("copy", &new_row), "insert without an id");
    let purchases = server.rows("copy", "purchase", "id");
    assert!(purchases.lines().last().is_some_and(|l| l.starts_with('4')), "{purchases}");

    // The keys are in force: a category with products can't go, nor a purchase name nobody.
    let bad = dir.join("bad.sql");
    for statement in ["DELETE FROM category WHERE name = 'tea';", "UPDATE purchase SET customer = 'nobody' WHERE id = 2;"] {
        // psql carries on past an error, and succeeds, unless told to stop.
        let stop = if server.format() == Format::Postgres { "\\set ON_ERROR_STOP on\n" } else { "" };
        std::fs::write(&bad, format!("{stop}{statement}\n")).unwrap();
        let out = server.run_file("copy", &bad);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.to_lowercase().contains("foreign key"), "{statement}: {err}");
    }
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore]
fn mariadb_foreign_keys_hold() {
    foreign_keys_hold(&mariadb());
}

#[test]
#[ignore]
fn postgres_foreign_keys_hold() {
    foreign_keys_hold(&postgres());
}

/// Serial keys load as identity columns, with references to them of the same type, and
/// take rows inserted without an id.
fn serial_keys_load(server: &dyn Server) {
    let dir = temp_dir(&format!("serial-{:?}", server.format()));
    let db: Database = open(&dir, free_port(), common::tickets::models());
    db.write(common::tickets::fill).unwrap();
    let (file, _) = export(&dir, "a.sql", |w| haplak_export::snapshot(&db, &ExportOptions::new(server.format()), w));
    server.create("tickets");
    ok(server.run_file("tickets", &file), "load the snapshot");
    let more = dir.join("more.sql");
    std::fs::write(&more, "INSERT INTO ticket (subject) VALUES ('teapot');\nINSERT INTO reply (ticket, text) VALUES (2, 'yes');\n").unwrap();
    ok(server.run_file("tickets", &more), "insert without ids");
    let replies = server.rows("tickets", "reply", "id");
    assert!(replies.lines().nth(1).is_some_and(|l| l.starts_with('2')), "{replies}");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore]
fn mariadb_serial_keys_load() {
    serial_keys_load(&mariadb());
}

#[test]
#[ignore]
fn postgres_serial_keys_load() {
    serial_keys_load(&postgres());
}

/// A key of two references, and references to it, load as columns with foreign keys over
/// them: a change deleting a basket (its lines going with it, a note on one of them too, and
/// another note's gift forgotten) applies, twice, to give what a later snapshot does, and the
/// keys refuse a note on a line that isn't there.
fn keys_of_several_fields_hold(server: &dyn Server) {
    use common::baskets::{self, Basket};
    let dir = temp_dir(&format!("lines-{:?}", server.format()));
    let db: Database = open(&dir, free_port(), baskets::models());
    let opts = ExportOptions::new(server.format());
    db.write(baskets::fill).unwrap();
    let (first, a) = export(&dir, "a.sql", |w| haplak_export::snapshot(&db, &opts, w));
    db.write(|tx| tx.delete::<Basket, _>("bob")).unwrap();
    let (changes, _) = export(&dir, "changes.sql", |w| haplak_export::changes(&db, a, &opts, w));
    let (later, _) = export(&dir, "b.sql", |w| haplak_export::snapshot(&db, &opts, w));

    server.create("shop_lines");
    ok(server.run_file("shop_lines", &first), "load the first snapshot");
    assert_eq!(server.rows("shop_lines", "note", "id").split(|c: char| c.is_whitespace() || c == '|').filter(|s| !s.is_empty()).collect::<Vec<_>>(), ["1", "ann", "teapot", "bob", "teapot", "wrap", "it"]);
    ok(server.run_file("shop_lines", &changes), "apply the changes");
    ok(server.run_file("shop_lines", &changes), "apply the changes again");
    server.create("fresh");
    ok(server.run_file("fresh", &later), "load the later snapshot");
    for (table, key) in [("basket", "id"), ("item", "code"), ("line", "basket,item"), ("note", "id")] {
        assert_eq!(server.rows("shop_lines", table, key), server.rows("fresh", table, key), "{table}");
    }
    assert!(!server.rows("shop_lines", "line", "basket,item").contains("bob"));
    let notes = server.rows("shop_lines", "note", "id");
    assert!(!notes.contains("bob") && notes.contains("wrap it"), "the gift is forgotten, the note kept: {notes}");

    let bad = dir.join("bad.sql");
    let stop = if server.format() == Format::Postgres { "\\set ON_ERROR_STOP on\n" } else { "" };
    std::fs::write(&bad, format!("{stop}INSERT INTO note (id, on_basket, on_item, text) VALUES (9, 'ann', 'kettle', 'x');\n")).unwrap();
    let out = server.run_file("shop_lines", &bad);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && err.to_lowercase().contains("foreign key"), "{err}");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore]
fn mariadb_keys_of_several_fields_hold() {
    keys_of_several_fields_hold(&mariadb());
}

#[test]
#[ignore]
fn postgres_keys_of_several_fields_hold() {
    keys_of_several_fields_hold(&postgres());
}

/// The least and the greatest integers of 128 bits load exactly.
fn wide_integers_load(server: &dyn Server) {
    let dir = temp_dir(&format!("wide-{:?}", server.format()));
    let db: Database = open(&dir, free_port(), common::wide::models());
    db.write(common::wide::fill).unwrap();
    let (file, _) = export(&dir, "a.sql", |w| haplak_export::snapshot(&db, &ExportOptions::new(server.format()), w));
    server.create("wide");
    ok(server.run_file("wide", &file), "load the snapshot");
    let meters = server.rows("wide", "meter", "id");
    let last = meters.lines().last().unwrap_or_default();
    assert!(last.contains(&u128::MAX.to_string()) && last.contains(&i128::MIN.to_string()), "{meters}");
    let packed = server.rows("wide", "packed", "id");
    assert!(packed.lines().next().is_some_and(|l| l.contains(&i128::MIN.to_string())), "{packed}");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore]
fn mariadb_wide_integers_load() {
    wide_integers_load(&mariadb());
}

#[test]
#[ignore]
fn postgres_wide_integers_load() {
    wide_integers_load(&postgres());
}
