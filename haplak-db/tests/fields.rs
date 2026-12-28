//! Field descriptions: what `#[haplak_db::model]` generates, checked against what serde
//! actually writes, and the fingerprint recorded with each version.

mod common;

use haplak_db::pure::store::Snapshot;
use haplak_db::{Blob, Database, DbConfig, FieldsDef, Model, Models, Shape, TimeSource};
use common::{free_port, single_node, temp_dir};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// An app's own type, with no description: a JSON column.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Address {
    street: String,
    town: String,
}

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Customer {
    #[primary_key]
    customer_id: u64,
    #[index(unique)]
    email_address: String,
    #[serde(rename = "nick")]
    nickname: Option<String>,
    joined_at: haplak_db::AgreedTime,
    #[sql(postgres_type = "SMALLINT")]
    stars: u8,
    tags: Vec<String>,
    scores: BTreeMap<String, f64>,
    address: Address,
    #[blob]
    #[serde(default)]
    photo: Option<Blob>,
    #[serde(skip)]
    cache: u32,
    when: Option<haplak_db::ExternalTime>,
    birthday: haplak_db::Date,
}

#[haplak_db::model(table_id = 2, version = 1, encoding = "postcard")]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Pair {
    #[primary_key]
    id: (String, u32),
    n: i32,
}

#[test]
fn the_macro_describes_each_field_by_its_serde_name() {
    let f = Customer::fields();
    let names: Vec<&str> = f.fields.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["customerId", "emailAddress", "nick", "joinedAt", "stars", "tags", "scores", "address", "photo", "when", "birthday"], "skipped fields are left out");
    let shape = |n: &str| f.fields.iter().find(|d| d.name == n).unwrap().clone();
    assert!(shape("customerId").primary);
    assert_eq!(shape("customerId").shape, Shape::U64);
    assert_eq!(shape("emailAddress").index.as_deref(), Some("email_address"), "an index keeps its Rust name");
    assert_eq!(shape("nick").shape, Shape::Option(Box::new(Shape::String)));
    // Queries use Rust's names, which are kept where serde's differ.
    assert_eq!((shape("nick").query_name(), shape("customerId").query_name(), shape("stars").rust_name.as_deref()), ("nickname", "customer_id", None));
    assert_eq!(shape("joinedAt").shape, Shape::Time(TimeSource::Agreed));
    assert_eq!(shape("stars").postgres_type.as_deref(), Some("SMALLINT"));
    assert_eq!(shape("tags").shape, Shape::Seq(Box::new(Shape::String)));
    assert_eq!(shape("scores").shape, Shape::Map(Box::new(Shape::String), Box::new(Shape::F64)));
    assert_eq!(shape("address").shape, Shape::Json, "an undescribed type is JSON");
    assert_eq!(shape("photo").shape, Shape::Option(Box::new(Shape::Blob)));
    assert_eq!(shape("when").shape, Shape::Option(Box::new(Shape::Time(TimeSource::External))));
    assert_eq!(shape("birthday").shape, Shape::Date);
    assert_eq!(Pair::fields().fields[0].shape, Shape::Tuple(vec![Shape::String, Shape::U32]));
}

/// Every described field is a key in the value serde writes, and nothing else is.
fn keys_match(fields: &FieldsDef, json: &serde_json::Value) {
    let obj = json.as_object().expect("a model serialises as an object");
    let described: Vec<&str> = fields.fields.iter().map(|f| f.name.as_str()).collect();
    let written: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
    let mut a = described.clone();
    let mut b = written.clone();
    a.sort();
    b.sort();
    assert_eq!(a, b);
}

#[test]
fn descriptions_match_what_serde_writes() {
    let c = Customer {
        customer_id: 7,
        email_address: "ann@example.org".into(),
        nickname: None,
        joined_at: haplak_db::AgreedTime::on_commit(),
        stars: 4,
        tags: vec!["a".into()],
        scores: BTreeMap::from([("x".into(), 1.5)]),
        address: Address { street: "1 High St".into(), town: "Bath".into() },
        photo: None,
        cache: 99,
        when: None,
        birthday: haplak_db::Date::new(1990, 2, 28).unwrap(),
    };
    keys_match(&Customer::fields(), &serde_json::to_value(&c).unwrap());
}

#[test]
fn the_fingerprint_is_recorded_and_a_missing_one_filled_in() {
    let dir = temp_dir("fields-fingerprint");
    let port = free_port();
    // A database whose definition was recorded without a fingerprint (byte-level, as code
    // from before fingerprints recorded it).
    let byte_level = haplak_db::Schema::new().model(Customer::TABLE_ID, Customer::NAME, 1, &[("email_address", true)]);
    let db = Database::open(single_node(&dir, port), byte_level, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    assert_eq!(db.snapshot().unwrap().schema().models[&Customer::TABLE_ID].fields_hash, None);
    let node = db.close().unwrap();
    // Opening it with the typed model records the fingerprint.
    let db = Database::open(node, Models::new().define::<Customer>().unwrap(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    let recorded = db.snapshot().unwrap().schema().models[&Customer::TABLE_ID].fields_hash.clone();
    assert_eq!(recorded, Customer::fields().fingerprint());
    assert!(recorded.is_some());
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
