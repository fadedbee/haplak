//! Typed references (`Id<M>`): stored as the key, followed to their own table, found by as
//! secondary keys, described, and refused when they name a model the database lacks. (The
//! compiler's refusals are `compile_fail` doctests in `src/id.rs`.)

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::{Database, DbConfig, Error, Freshness, Id, Model, Models, Shape, ToKey};
use serde::{Deserialize, Serialize};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct User {
    #[primary_key]
    username: String,
    /// Who invited them, if anyone: a reference to the same table.
    #[index(optional)]
    invited_by: Option<Id<User>>,
}

#[haplak_db::model(table_id = 2, version = 1, encoding = "postcard")]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Product {
    #[primary_key]
    id: u64,
    name: String,
}

#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Order {
    #[primary_key]
    id: u64,
    #[index]
    customer: Id<User>,
    products: Vec<Id<Product>>,
}

fn user(name: &str, invited_by: Option<&str>) -> User {
    User { username: name.into(), invited_by: invited_by.map(|n| Id::new(n.to_string())) }
}

fn models() -> Models {
    Models::new().define::<Order>().unwrap().define::<User>().unwrap().define::<Product>().unwrap()
}

fn open(dir: &std::path::Path, port: u16, models: Models) -> Result<Database, Error> {
    Database::open(single_node(dir, port), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() })
}

#[test]
fn an_id_is_stored_and_indexed_exactly_as_its_key() {
    let ann = Id::<User>::new("ann".to_string());
    assert_eq!(serde_json::to_string(&ann).unwrap(), serde_json::to_string("ann").unwrap());
    assert_eq!(serde_json::from_str::<Id<User>>(r#""ann""#).unwrap(), ann);
    let p = Id::<Product>::new(7);
    assert_eq!(postcard::to_allocvec(&p).unwrap(), postcard::to_allocvec(&7u64).unwrap());
    assert_eq!(postcard::from_bytes::<Id<Product>>(&postcard::to_allocvec(&7u64).unwrap()).unwrap(), p);
    assert_eq!(ann.to_key(), "ann".to_key());
    assert_eq!(p.to_key(), 7u64.to_key());
    // A model with references reads rows written before it had them.
    let old = r#"{"id":1,"customer":"ann","products":[7,8]}"#;
    let order: Order = serde_json::from_str(old).unwrap();
    assert_eq!(order.products, [Id::new(7), Id::new(8)]);
    assert_eq!(serde_json::to_string(&order).unwrap(), old);
}

#[test]
fn ids_compare_print_and_come_from_rows() {
    let (a, b) = (Id::<Product>::new(1), Id::<Product>::new(2));
    assert!(a < b);
    let copied = a; // `Copy`, as `u64` is
    assert_eq!(copied, a);
    assert_eq!(format!("{a:?}"), "Id<Product>(1)");
    assert_eq!(format!("{}", Id::<User>::new("ann".into())), "ann");
    assert_eq!(Id::of(&user("ann", None)).key(), "ann");
    assert_eq!(Id::<User>::new("bob".into()).into_key(), "bob");
}

#[test]
fn a_reference_is_described_with_the_model_it_names() {
    let fields = Order::fields();
    let customer = fields.fields.iter().find(|f| f.name == "customer").unwrap();
    assert_eq!(customer.shape, Shape::Id { model: "User".into(), key: Box::new(Shape::String) });
    assert_eq!(customer.index.as_deref(), Some("customer"));
    let products = fields.fields.iter().find(|f| f.name == "products").unwrap();
    assert_eq!(products.shape, Shape::Seq(Box::new(Shape::Id { model: "Product".into(), key: Box::new(Shape::U64) })));
    assert_eq!(fields.references(), ["User", "Product"]);
    assert_eq!(User::fields().references(), ["User"], "a model may refer to itself");
}

#[test]
fn follow_finds_the_row_and_all_by_finds_the_rows_naming_it() {
    let dir = temp_dir("id-follow");
    let db = open(&dir, free_port(), models()).unwrap();
    let c = db
        .write(|tx| {
            tx.insert(user("ann", None))?;
            tx.insert(user("bob", Some("ann")))?;
            tx.insert(Product { id: 7, name: "teapot".into() })?;
            tx.insert(Order { id: 1, customer: Id::new("ann".into()), products: vec![Id::new(7), Id::new(8)] })?;
            tx.insert(Order { id: 2, customer: Id::new("bob".into()), products: vec![] })?;
            tx.insert(Order { id: 3, customer: Id::new("ann".into()), products: vec![] })?;
            Ok(())
        })
        .unwrap();
    db.read(Freshness::AtLeast(c.slot), |tx| {
        let order = tx.get::<Order, _>(&1)?.unwrap();
        assert_eq!(tx.follow(&order.customer)?.map(|u| u.username), Some("ann".into()));
        assert_eq!(tx.follow(&order.products[0])?.map(|p| p.name), Some("teapot".into()));
        assert_eq!(tx.follow(&order.products[1])?, None, "nothing checks that a reference resolves");
        let ann = tx.get::<User, _>("ann")?.unwrap();
        assert_eq!(tx.all_by(OrderIndex::customer, &Id::of(&ann))?.iter().map(|o| o.id).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(tx.all_by(UserIndex::invited_by, &Id::of(&ann))?.iter().map(|u| u.username.as_str()).collect::<Vec<_>>(), ["bob"]);
        // Looking it up by its key on purpose takes `key()`, which a reviewer can see.
        assert!(tx.get::<User, _>(order.customer.key())?.is_some());
        Ok(())
    })
    .unwrap();
    let c = db.write(|tx| tx.delete::<Product, _>(&7).map(drop)).unwrap();
    db.read(Freshness::AtLeast(c.slot), |tx| {
        let order = tx.get::<Order, _>(&1)?.unwrap();
        assert_eq!(tx.follow(&order.products[0])?, None, "once it's removed");
        Ok(())
    })
    .unwrap();
    db.shutdown().unwrap();
}

#[test]
fn a_reference_to_a_model_the_database_lacks_is_refused_as_it_opens() {
    let dir = temp_dir("id-undefined");
    let without_product = Models::new().define::<Order>().unwrap().define::<User>().unwrap();
    match open(&dir, free_port(), without_product) {
        Err(Error::UndefinedReference { model, references }) => assert_eq!((model.as_str(), references.as_str()), ("Order", "Product")),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("opened"),
    }
    assert_eq!(
        Error::UndefinedReference { model: "Order".into(), references: "Product".into() }.to_string(),
        "Order refers to Product, which isn't one of this database's models"
    );
    assert_eq!(models().check_references(), Ok(()), "in any order of definition");
}
