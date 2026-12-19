//! Indexes over several fields, and over what a pure function makes of a field or a row: kept
//! by every write, narrowed by their first fields (`starting`), unique, optional, and never
//! changed under the same name by a new version.

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::{AgreedTime, ClusterTime, Database, DbConfig, Error, Freshness, Model, Models, Ref, Shape};
use serde::{Deserialize, Serialize};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Customer {
    #[primary_key]
    id: u64,
    /// Found, and unique, whatever the case it was typed in.
    #[index(unique, by = lower)]
    email: String,
    /// The length isn't a `String`, so its type is said.
    #[index(optional, by = length, key = u32)]
    nickname: Option<String>,
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

fn length(s: &str) -> u32 {
    s.len() as u32
}

#[haplak_db::model(
    table_id = 2,
    version = 1,
    index(fields(customer, placed_at)),
    index(fields(shop, number), unique),
    index(name = "by_agent", fields(agent, total), optional),
    index(name = "large", by = Order::if_large, key = i64, optional)
)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Order {
    #[primary_key]
    id: u64,
    customer: Ref<Customer>,
    placed_at: AgreedTime,
    shop: String,
    number: u32,
    agent: Option<String>,
    #[serde(rename = "pence")]
    total: i64,
}

impl Order {
    fn if_large(&self) -> Option<i64> {
        (self.total >= 100).then_some(self.total)
    }
}

fn customer(id: u64, email: &str, nickname: Option<&str>) -> Customer {
    Customer { id, email: email.into(), nickname: nickname.map(String::from) }
}

fn order(id: u64, customer: &Customer, shop: &str, number: u32, agent: Option<&str>, total: i64) -> Order {
    Order { id, customer: Ref::of(customer), placed_at: AgreedTime::on_commit(), shop: shop.into(), number, agent: agent.map(String::from), total }
}

fn open<M: Model>(dir: &std::path::Path, port: u16) -> Result<Database, Error> {
    let models = Models::new().define::<Customer>()?.define::<M>()?.reads_older::<M>();
    Database::open(single_node(dir, port), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() })
}

fn ids(rows: Vec<Order>) -> Vec<u64> {
    rows.iter().map(|o| o.id).collect()
}

#[test]
fn rows_are_found_by_several_fields_and_by_a_function() {
    let dir = temp_dir("indexes");
    let db = open::<Order>(&dir, free_port()).unwrap();
    let (ann, bob) = (customer(1, "Ann@Example.com", Some("annie")), customer(2, "bob@example.com", None));
    db.write(|tx| {
        tx.insert(ann.clone())?;
        tx.insert(bob.clone())
    })
    .unwrap();
    for (id, who, shop, number, agent, total) in
        [(1, &ann, "leeds", 1, Some("zoe"), 50), (2, &bob, "leeds", 2, Some("zoe"), 20), (3, &ann, "york", 1, None, 500), (4, &ann, "leeds", 3, Some("yan"), 100)]
    {
        db.write(|tx| tx.insert(order(id, who, shop, number, agent, total))).unwrap();
    }
    db.read(Freshness::Latest, |tx| {
        // A customer's orders, newest first, then those after a time.
        let hers = OrderIndex::customer_placed_at.starting(&Ref::of(&ann));
        assert_eq!(ids(tx.last_n_by(hers.clone(), .., 2)?), [4, 3]);
        let second: ClusterTime = tx.get::<Order, _>(&3u64)?.unwrap().placed_at.time().unwrap();
        assert!(ids(tx.range_by(hers.clone(), second..)?).ends_with(&[3, 4]));
        assert!(tx.last_n_by(hers, ..second, 9)?.iter().all(|o| o.id == 1));
        // One shop's numbers, and one order of them.
        assert_eq!(ids(tx.range_by(OrderIndex::shop_number.starting("leeds"), 2..)?), [2, 4]);
        assert_eq!(tx.get_by(OrderIndex::shop_number.starting("york"), &1u32)?.map(|o| o.id), Some(3));
        assert_eq!(tx.count_by(OrderIndex::shop_number, &("leeds".to_string(), 3u32))?, 1);
        // An agent's smallest order; orders without one aren't there.
        assert_eq!(tx.first_by(OrderIndex::by_agent.starting("zoe"), ..)?.map(|o| o.id), Some(2));
        assert_eq!(tx.range_by(OrderIndex::by_agent, ..)?.len(), 3);
        // What a function makes of the row.
        assert_eq!(ids(tx.last_n_by(OrderIndex::large, .., 9)?), [3, 4]);
        // And of a field.
        assert_eq!(tx.get_by(CustomerIndex::email, "ann@example.com")?.map(|c| c.email), Some("Ann@Example.com".to_string()));
        assert_eq!(tx.get_by(CustomerIndex::email, "Ann@Example.com")?, None, "look it up by what the function makes");
        assert_eq!(tx.count_by(CustomerIndex::nickname, &5u32)?, 1);
        Ok(())
    })
    .unwrap();
    // Unique, together.
    let e = db.write(|tx| tx.insert(order(9, &bob, "york", 1, None, 1))).unwrap_err();
    assert_eq!(e, Error::UniqueViolation { model: "Order".into(), index: "shop_number".into() });
    let e = db.write(|tx| tx.insert(customer(3, "ANN@example.com", None))).unwrap_err();
    assert_eq!(e, Error::UniqueViolation { model: "Customer".into(), index: "email".into() });
    // An update moves the row in each of them.
    db.write(|tx| tx.update(order(3, &bob, "york", 1, Some("zoe"), 5))).unwrap();
    db.read(Freshness::Latest, |tx| {
        assert_eq!(ids(tx.last_n_by(OrderIndex::customer_placed_at.starting(&Ref::of(&bob)), .., 1)?), [3], "written last");
        assert_eq!(tx.first_by(OrderIndex::by_agent.starting("zoe"), ..)?.map(|o| o.id), Some(3));
        assert_eq!(ids(tx.range_by(OrderIndex::large, ..)?), [4]);
        Ok(())
    })
    .unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn each_index_is_described_and_recorded() {
    let infos = Order::index_infos();
    let of = |n: &str| infos.iter().find(|i| i.name == n).unwrap();
    assert_eq!((of("by_agent").fields.join(","), of("by_agent").unique), ("agent,pence".into(), false), "as serde names them");
    assert_eq!(of("shop_number").key, Shape::Tuple(vec![Shape::String, Shape::U32]));
    assert_eq!(of("large").by.as_deref(), Some("Order::if_large"));
    assert_eq!(of("customer").fields, ["customer"]);
    let over = |m: &haplak_db::core::schema::ModelDef, i: &str| m.indexes[i].over.clone();
    assert_eq!(over(&Order::definition(), "by_agent").as_deref(), Some("agent, pence"));
    assert_eq!(over(&Order::definition(), "large").as_deref(), Some("by(row)"));
    assert_eq!(over(&Order::definition(), "customer"), None);
    assert_eq!(over(&Customer::definition(), "email").as_deref(), Some("by(email)"));
}

/// Versions of one model whose index changes what it is over.
mod versions {
    use serde::{Deserialize, Serialize};

    #[haplak_db::model(table_id = 2, version = 1, name = "Page", index(name = "place", fields(site, path)))]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct V1 {
        #[primary_key]
        pub id: u64,
        pub site: u32,
        pub path: String,
    }

    #[haplak_db::model(table_id = 2, version = 2, name = "Page", index(name = "place", fields(path, site)))]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Swapped {
        #[primary_key]
        pub id: u64,
        pub site: u32,
        pub path: String,
    }

    #[haplak_db::model(table_id = 2, version = 2, name = "Page", index(fields(path, site)))]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Renamed {
        #[primary_key]
        pub id: u64,
        pub site: u32,
        pub path: String,
    }
}

#[test]
fn a_new_version_renames_an_index_to_change_what_it_is_over() {
    let dir = temp_dir("indexes-over");
    let port = free_port();
    let db = open::<versions::V1>(&dir, port).unwrap();
    db.write(|tx| tx.insert(versions::V1 { id: 1, site: 7, path: "/tea".into() })).unwrap();
    db.shutdown().unwrap();
    let Err(e) = open::<versions::Swapped>(&dir, port) else { panic!("the old entries would be wrong") };
    assert!(e.to_string().contains("\"place\" cannot change what it is over: give it another name"), "{e}");
    let db = open::<versions::Renamed>(&dir, port).unwrap();
    db.migrate::<versions::Renamed>().unwrap();
    let found = db.read(Freshness::Latest, |tx| tx.get_by(versions::RenamedIndex::path_site.starting("/tea"), &7u32)).unwrap();
    assert_eq!(found.map(|p| p.id), Some(1));
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
