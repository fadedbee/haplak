//! Shared by the export tests: models, and single-node clusters.

#![allow(dead_code)]

use haplak_db::{ClusterTime, Database, DbConfig, ExternalTime, Models};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Account {
    #[primary_key]
    pub id: u64,
    #[index(unique)]
    pub email: String,
    pub name: String,
    pub balance_pence: i64,
    pub tags: Vec<String>,
    pub opened_at: ClusterTime,
    #[export(skip)]
    #[serde(default)]
    pub phone: Option<String>,
    pub note: Option<String>,
}

#[haplak_db::model(table_id = 2, version = 1, encoding = "postcard")]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Event {
    #[primary_key]
    pub id: (String, u32),
    pub kind: String,
    pub at: ExternalTime,
    pub data: Vec<u8>,
}

/// Version 2 of `Account` changes only an index (`name` becomes a secondary key).
pub mod v2 {
    use super::*;
    #[haplak_db::model(table_id = 1, version = 2, name = "Account")]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Account {
        #[primary_key]
        pub id: u64,
        #[index(unique)]
        pub email: String,
        #[index]
        pub name: String,
        pub balance_pence: i64,
        pub tags: Vec<String>,
        pub opened_at: ClusterTime,
        #[export(skip)]
        #[serde(default)]
        pub phone: Option<String>,
        pub note: Option<String>,
    }
}

/// Version 3 of `Account` adds a field: a change of shape.
pub mod v3 {
    use super::*;
    #[haplak_db::model(table_id = 1, version = 3, name = "Account")]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Account {
        #[primary_key]
        pub id: u64,
        #[index(unique)]
        pub email: String,
        #[index]
        pub name: String,
        pub balance_pence: i64,
        pub tags: Vec<String>,
        pub opened_at: ClusterTime,
        #[export(skip)]
        #[serde(default)]
        pub phone: Option<String>,
        pub note: Option<String>,
        #[serde(default)]
        pub vip: bool,
    }
}

pub fn models() -> Models {
    Models::new().define::<Account>().unwrap().define::<Event>().unwrap()
}

pub fn account(id: u64) -> Account {
    Account {
        id,
        email: format!("user{id}@example.org"),
        name: format!("User O'{id}"),
        balance_pence: id as i64 * 100 - 250,
        tags: vec!["a\tb".into(), format!("t{id}")],
        opened_at: ClusterTime::from_unix_ms(1_764_928_800_000 + id),
        phone: None,
        note: if id.is_multiple_of(2) { Some(format!("line one\nline two \\ {id}")) } else { None },
    }
}

pub fn event(n: u32) -> Event {
    Event { id: (format!("ev{}", n % 3), n), kind: "login".into(), at: ExternalTime::from_unix_ms(1_700_000_000_123 + n as u64), data: vec![0, n as u8, 255] }
}

pub fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("haplak-export-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn free_port() -> u16 {
    loop {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = udp.local_addr().unwrap().port();
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

pub fn node_config(dir: &Path, port: u16) -> haplak_consensus::NodeConfig {
    haplak_consensus::NodeConfig {
        id: 0,
        peers: vec![haplak_consensus::Peer::new(0, ([127, 0, 0, 1], port).into())],
        data_dir: Some(dir.join("node")),
        quiet: true,
        secret: Some(haplak_consensus::TEST_SECRET.into()),
        ..haplak_consensus::NodeConfig::default()
    }
}

/// With timeouts long enough for a machine busy with every crate's tests at once.
pub fn db_config(dir: &Path) -> DbConfig {
    DbConfig { path: dir.join("db.redb"), max_retries: 1_000, write_timeout_ms: 60_000, ..DbConfig::default() }
}

/// A single-node cluster in `dir`, opened with `models`.
pub fn open(dir: &Path, port: u16, models: Models) -> Database {
    Database::open(haplak_consensus::spawn(node_config(dir, port)).unwrap(), models, db_config(dir)).unwrap()
}

/// The lines of an export, with what varies between runs (times, the cluster's name and the
/// trailer's hash) replaced, for comparing with golden files.
pub fn normalise(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let mut l = line.to_string();
        // RFC 3339 times of the export (not the rows').
        for (i, _) in line.match_indices("Z\"").collect::<Vec<_>>().into_iter().rev() {
            if let Some(start) = line[..i].rfind('"') {
                let t = &line[start + 1..i + 1];
                if t.len() >= 20 && t.as_bytes()[4] == b'-' && t.contains('T') && !line.contains("\"model\"") {
                    l = l.replace(t, "TIME");
                }
            }
        }
        if l.starts_with("-- ") {
            l = "-- (comment)".into();
        }
        if let Some(i) = l.find("\"sha256\":\"") {
            l = format!("{}\"sha256\":\"SHA\"}}", &l[..i]);
        }
        if l.contains("('time', '") {
            let start = l.find("('time', '").unwrap() + 10;
            let end = start + l[start..].find('\'').unwrap();
            l.replace_range(start..end, "TIME");
        }
        out.push_str(&l);
        out.push('\n');
    }
    out
}

/// Models with checked references (`Ref<M>`), for the tests of foreign keys and
/// import order. Table ids are their own: a database opens with these or with [`models`].
pub mod shop {
    use haplak_db::{Id, Model, Models, Ref};
    use serde::{Deserialize, Serialize};

    /// Users invite users: `invited_by` is cleared when the inviter goes.
    #[haplak_db::model(table_id = 11, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct User {
        #[primary_key]
        pub username: String,
        pub invited_by: Option<Ref<User>>,
    }

    #[haplak_db::model(table_id = 12, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Category {
        #[primary_key]
        pub name: String,
    }

    #[haplak_db::model(table_id = 13, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Product {
        #[primary_key]
        pub code: String,
        pub category: Ref<Category>,
    }

    /// Written before `User` in an export (a lower table id), so a load must wait for it.
    /// Numbered by the database (a serial key): the fixtures' explicit ids move its counter.
    #[haplak_db::model(table_id = 10, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Purchase {
        #[primary_key(serial)]
        pub id: u64,
        pub customer: Option<Ref<User>>,
        pub product: Id<Product>,
    }

    pub fn models() -> Models {
        Models::new().define::<User>().unwrap().define::<Category>().unwrap().define::<Product>().unwrap().define::<Purchase>().unwrap()
    }

    /// A reference made from a key, as a stored row is read: the rows refer to each other
    /// round a cycle, so not every one can be read first. (Writing it is still checked.)
    pub fn reference<M: Model>(key: &str) -> Ref<M>
    where
        M::Key: serde::de::DeserializeOwned,
    {
        serde_json::from_value(serde_json::json!(key)).expect("a key")
    }

    pub fn user(name: &str, invited_by: Option<&str>) -> User {
        User { username: name.into(), invited_by: invited_by.map(reference) }
    }

    /// Ann invites Bob, who invites Cy, and Cy invites Ann (a cycle); tea has two products;
    /// Ann and Bob have bought them.
    pub fn fill(tx: &mut haplak_db::Tx<'_>) -> Result<(), haplak_db::Error> {
        tx.insert(user("ann", Some("cy")))?;
        tx.insert(user("bob", Some("ann")))?;
        tx.insert(user("cy", Some("bob")))?;
        tx.insert(Category { name: "tea".into() })?;
        for code in ["teapot", "cosy"] {
            tx.insert(Product { code: code.into(), category: reference("tea") })?;
        }
        for (id, who, what) in [(1, "ann", "teapot"), (2, "bob", "cosy"), (3, "ann", "cosy")] {
            tx.insert(Purchase { id, customer: Some(reference(who)), product: Id::new(what.into()) })?;
        }
        Ok(())
    }
}

/// A ticket, numbered by the database, and replies that refer to it, with a table keyed by
/// a reply, and one that refers to that.
pub mod tickets {
    use haplak_db::{Models, Ref};
    use serde::{Deserialize, Serialize};

    #[haplak_db::model(table_id = 20, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Ticket {
        #[primary_key(serial)]
        pub id: u64,
        pub subject: String,
    }

    /// Gone with its ticket, and indexed by several fields, and by what a function makes.
    #[haplak_db::model(
        table_id = 21,
        version = 1,
        index(fields(ticket, text), unique),
        index(fields(id, ticket), unique),
        index(name = "size", by = Reply::size, key = u64)
    )]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Reply {
        #[primary_key(serial)]
        pub id: u64,
        #[reference(on_delete = "cascade")]
        pub ticket: Ref<Ticket>,
        pub text: String,
    }

    /// A reply's draft: its key is a reference to a serial key.
    #[haplak_db::model(table_id = 22, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Draft {
        #[primary_key]
        #[reference(on_delete = "cascade")]
        pub reply: Ref<Reply>,
    }

    /// A draft's edits: part of the key is a reference to such a key.
    #[haplak_db::model(table_id = 23, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Edit {
        #[primary_key]
        #[reference(on_delete = "cascade")]
        pub draft: Ref<Draft>,
        #[primary_key]
        pub number: u32,
    }

    impl Reply {
        fn size(&self) -> u64 {
            self.text.len() as u64
        }
    }

    pub fn models() -> Models {
        let models = Models::new().define::<Ticket>().unwrap().define::<Reply>().unwrap();
        models.define::<Draft>().unwrap().define::<Edit>().unwrap()
    }

    pub fn fill(tx: &mut haplak_db::Tx<'_>) -> Result<(), haplak_db::Error> {
        let t = tx.insert_serial(|id| Ticket { id, subject: "kettle".into() })?;
        let reply = tx.insert_serial(|id| Reply { id, ticket: Ref::of(&t), text: "on its way".into() })?;
        let draft = Draft { reply: Ref::of(&reply) };
        tx.insert(draft.clone())?;
        tx.insert(Edit { draft: Ref::of(&draft), number: 1 })?;
        Ok(())
    }
}

/// First normal form's lists: a basket's lines are rows keyed by the basket and the item (a
/// key of two references), and notes refer to a line, so a reference to a key of two fields
/// is two columns, with a foreign key over both.
pub mod baskets {
    use haplak_db::{Models, Ref};
    use serde::{Deserialize, Serialize};

    #[haplak_db::model(table_id = 30, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Basket {
        #[primary_key]
        pub id: String,
    }

    #[haplak_db::model(table_id = 31, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Item {
        #[primary_key]
        pub code: String,
    }

    /// Gone with its basket.
    #[haplak_db::model(table_id = 32, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Line {
        #[primary_key]
        #[reference(on_delete = "cascade")]
        pub basket: Ref<Basket>,
        #[primary_key]
        pub item: Ref<Item>,
        pub quantity: u32,
    }

    /// Gone with the line it is on; a gift from another line forgets it when that goes.
    #[haplak_db::model(table_id = 33, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Note {
        #[primary_key(serial)]
        pub id: u64,
        #[reference(on_delete = "cascade")]
        pub on: Ref<Line>,
        pub gift_from: Option<Ref<Line>>,
        pub text: String,
    }

    pub fn models() -> Models {
        Models::new().define::<Basket>().unwrap().define::<Item>().unwrap().define::<Line>().unwrap().define::<Note>().unwrap()
    }

    /// Ann has a teapot and a cosy, Bob a teapot; Ann's teapot has a note, a gift from Bob's.
    pub fn fill(tx: &mut haplak_db::Tx<'_>) -> Result<(), haplak_db::Error> {
        let (ann, bob) = (Basket { id: "ann".into() }, Basket { id: "bob".into() });
        let (teapot, cosy) = (Item { code: "teapot".into() }, Item { code: "cosy".into() });
        let line = |b: &Basket, i: &Item, quantity| Line { basket: Ref::of(b), item: Ref::of(i), quantity };
        let lines = [line(&ann, &teapot, 2), line(&ann, &cosy, 1), line(&bob, &teapot, 1)];
        for row in [ann.clone(), bob.clone()] {
            tx.insert(row)?;
        }
        for row in [teapot.clone(), cosy.clone()] {
            tx.insert(row)?;
        }
        for row in lines.clone() {
            tx.insert(row)?;
        }
        tx.insert_serial(|id| Note { id, on: Ref::of(&lines[0]), gift_from: Some(Ref::of(&lines[2])), text: "wrap it".into() })?;
        Ok(())
    }
}

/// Integers of 128 bits: as keys, in options, lists, maps and an app's own struct, in rows
/// stored as JSON and as postcard.
pub mod wide {
    use haplak_db::Models;
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;

    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Reading {
        pub high: u128,
        pub low: i128,
    }

    #[haplak_db::model(table_id = 1, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Meter {
        #[primary_key]
        pub id: u128,
        #[index]
        pub owed: i128,
        pub spare: Option<u128>,
        pub list: Vec<i128>,
        pub map: BTreeMap<String, u128>,
        pub reading: Reading,
    }

    #[haplak_db::model(table_id = 2, version = 1, encoding = "postcard")]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Packed {
        #[primary_key]
        pub id: i128,
        pub size: u128,
        pub reading: Reading,
    }

    pub fn models() -> Models {
        Models::new().define::<Meter>().unwrap().define::<Packed>().unwrap()
    }

    pub fn meter(id: u128, owed: i128) -> Meter {
        Meter { id, owed, spare: (id > 1).then_some(id), list: vec![owed, 0], map: [("most".into(), id)].into(), reading: Reading { high: id, low: owed } }
    }

    pub fn packed(id: i128, size: u128) -> Packed {
        Packed { id, size, reading: Reading { high: size, low: id } }
    }

    /// The least and the greatest of each type, and small ones.
    pub fn fill(tx: &mut haplak_db::Tx<'_>) -> Result<(), haplak_db::Error> {
        for (id, owed) in [(1, -5), (u128::from(u64::MAX) + 1, i128::from(i64::MIN) - 1), (u128::MAX - 1, i128::MAX), (u128::MAX, i128::MIN)] {
            tx.insert(meter(id, owed))?;
        }
        for (id, size) in [(i128::MIN, u128::MAX), (7, 7), (i128::MAX, 0)] {
            tx.insert(packed(id, size))?;
        }
        Ok(())
    }
}
