//! Bounds (`#[at_least(..)]`): a product's stock, which counts what baskets hold, may never be
//! less than its basket lines' total. A write that would break it is refused, whether it
//! raises a line or lowers the stock; deleting a basket deletes its lines and so frees what
//! they held; two writers reaching for the last one can't both have it; and a view
//! (`#[haplak_db::db_view]`) of a product and what baskets hold of it reads and watches as the
//! model does. (The applier's own check, for code that skips the transaction's, is tested in
//! `pure::apply`.)

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::{Database, DbConfig, Error, Freshness, Id, Models, Ref};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Product {
    #[primary_key]
    id: u64,
    /// How many the shop has, on its shelves or in baskets.
    #[at_least(BasketLineSum::quantity_by_product)]
    stock: u32,
}

#[haplak_db::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Basket {
    #[primary_key]
    id: String,
}

#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct BasketLine {
    #[primary_key]
    #[reference(on_delete = "cascade")]
    basket: Ref<Basket>,
    #[primary_key]
    product: Ref<Product>,
    #[sum(by = product)]
    quantity: u32,
}

fn models() -> Models {
    Models::new().define::<Product>().unwrap().define::<Basket>().unwrap().define::<BasketLine>().unwrap()
}

fn open(name: &str) -> (Arc<Database>, std::path::PathBuf) {
    let dir = temp_dir(name);
    let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    (Arc::new(db), dir)
}

/// One more of product `product` in basket `basket` (made if it's new).
fn add(db: &Database, basket: &str, product: u64) -> Result<(), Error> {
    db.write(|tx| {
        let product = tx.get::<Product, _>(&product)?.expect("the product");
        let held = match tx.get::<Basket, _>(basket)? {
            Some(b) => b,
            None => {
                let b = Basket { id: basket.to_string() };
                tx.insert(b.clone())?;
                b
            }
        };
        let key = (Id::of(&held), Id::of(&product));
        let line = match tx.get::<BasketLine, _>(&key)? {
            Some(line) => BasketLine { quantity: line.quantity + 1, ..line },
            None => BasketLine { basket: Ref::of(&held), product: Ref::of(&product), quantity: 1 },
        };
        tx.upsert(line)?;
        Ok(())
    })
    .map(drop)
}

/// Sets product `product`'s stock.
fn set_stock(db: &Database, product: u64, stock: u32) -> Result<(), Error> {
    db.write(|tx| {
        let p = tx.get::<Product, _>(&product)?.expect("the product");
        tx.update(Product { stock, ..p })
    })
    .map(drop)
}

/// What baskets hold of product `product`, and what's left to put in one.
fn held_and_available(db: &Database, product: u64) -> (u32, u32) {
    db.read(Freshness::Local, |tx| {
        let p = tx.get::<Product, _>(&product)?.expect("the product");
        let held: u128 = tx.sum_by(BasketLineSum::quantity_by_product, &Id::<Product>::new(product))?;
        let held = u32::try_from(held).unwrap();
        Ok((held, p.stock - held))
    })
    .unwrap()
}

#[test]
fn a_line_can_hold_no_more_than_the_stock_and_the_stock_no_less_than_the_lines() {
    let (db, dir) = open("bounds-both-ways");
    db.write(|tx| tx.insert(Product { id: 1, stock: 2 })).unwrap();
    add(&db, "ann", 1).unwrap();
    add(&db, "bob", 1).unwrap();
    assert_eq!(held_and_available(&db, 1), (2, 0));
    // A third is refused: the transaction itself sees it, before anything is sent.
    let e = add(&db, "ann", 1).unwrap_err();
    assert_eq!(e, Error::BelowSum { model: "Product".into(), field: "stock".into(), by: "BasketLine".into(), sum: "quantity_by_product".into(), short_by: "1".into() });
    assert_eq!(e.to_string(), "Product's stock would be 1 below BasketLine's quantity_by_product");
    assert_eq!(e.message().unwrap().key, "haplak-db-below-sum");
    // Taking stock: none can go while baskets hold both.
    assert!(matches!(set_stock(&db, 1, 1), Err(Error::BelowSum { short_by, .. }) if short_by == "1"));
    // More can come in, and then go again.
    set_stock(&db, 1, 5).unwrap();
    set_stock(&db, 1, 2).unwrap();
    // Deleting a basket deletes its lines (cascade), so what it held is available again,
    // with nothing to put back.
    db.write(|tx| tx.delete::<Basket, _>("ann").map(drop)).unwrap();
    assert_eq!(held_and_available(&db, 1), (1, 1));
    set_stock(&db, 1, 1).unwrap();
    Arc::into_inner(db).expect("one owner").shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn two_writers_reaching_for_the_last_one_cannot_both_have_it() {
    let (db, dir) = open("bounds-race");
    for round in 0..20u64 {
        db.write(|tx| tx.insert(Product { id: round, stock: 1 })).unwrap();
        let racers: Vec<_> = ["ann", "bob"]
            .into_iter()
            .map(|who| {
                let db = db.clone();
                std::thread::spawn(move || add(&db, &format!("{who}-{round}"), round))
            })
            .collect();
        let results: Vec<Result<(), Error>> = racers.into_iter().map(|t| t.join().unwrap()).collect();
        let won = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(won, 1, "round {round}: {results:?}");
        assert!(results.iter().any(|r| matches!(r, Err(Error::BelowSum { .. }))), "round {round}: {results:?}");
        assert_eq!(held_and_available(&db, round), (1, 0));
    }
    Arc::into_inner(db).expect("the racers are done").shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// Taking a product changes its total, but checking the bound doesn't read the total as the
/// transaction's: every node checks again as it applies it. So twenty customers taking one
/// product at once never conflict (with no retries allowed, a conflict would be an error):
/// the log's order decides, the first ten have one each, and the rest are refused.
#[test]
fn customers_taking_one_product_at_once_never_conflict() {
    let dir = temp_dir("bounds-crowd");
    let config = DbConfig { path: dir.join("db.redb"), max_retries: 0, ..DbConfig::default() };
    let db = Arc::new(Database::open(single_node(&dir, free_port()), models(), config).unwrap());
    let customers: Vec<String> = (0..20).map(|n| format!("customer-{n}")).collect();
    db.write(|tx| {
        tx.insert(Product { id: 1, stock: 10 })?;
        customers.iter().try_for_each(|c| tx.insert(Basket { id: c.clone() }))
    })
    .unwrap();
    let start = Arc::new(std::sync::Barrier::new(customers.len()));
    let crowd: Vec<_> = customers
        .into_iter()
        .map(|who| {
            let (db, start) = (db.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                add(&db, &who, 1)
            })
        })
        .collect();
    let results: Vec<Result<(), Error>> = crowd.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(!results.iter().any(|r| matches!(r, Err(Error::Conflict { .. }))), "{results:?}");
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 10, "{results:?}");
    assert!(results.iter().all(|r| matches!(r, Ok(()) | Err(Error::BelowSum { .. }))), "{results:?}");
    assert_eq!(held_and_available(&db, 1), (10, 0));
    Arc::into_inner(db).expect("the crowd has gone").shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_bound_on_a_sum_the_database_does_not_have_is_refused_when_it_opens() {
    // Product's bound names BasketLine's sum: without BasketLine, there's nothing to compare.
    let models = Models::new().define::<Product>().unwrap().define::<Basket>().unwrap();
    let dir = temp_dir("bounds-undefined");
    let e = Database::open(single_node(&dir, free_port()), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).err().expect("refused");
    assert!(e.to_string().contains("the bound on its stock"), "{e}");
    let _ = std::fs::remove_dir_all(dir);
}

/// A product with how many baskets hold: a view.
#[haplak_db::db_view(of = Product)]
#[derive(Clone, Debug, PartialEq)]
struct Stocked {
    #[row]
    product: Product,
    #[sum(BasketLineSum::quantity_by_product)]
    held: u32,
    #[value(product.stock - held)]
    available: u32,
}

#[test]
fn a_view_reads_and_watches_like_its_model() {
    let (db, dir) = open("bounds-view");
    db.write(|tx| {
        tx.insert(Product { id: 1, stock: 3 })?;
        tx.insert(Product { id: 2, stock: 5 })
    })
    .unwrap();
    let mut teapot = db.watch::<Stocked>(1u64..=1).unwrap();
    add(&db, "ann", 1).unwrap();
    add(&db, "bob", 2).unwrap();
    db.read(Freshness::Local, |tx| {
        let one = tx.get::<Stocked, _>(&1u64)?.expect("product 1");
        assert_eq!((one.product.stock, one.held, one.available), (3, 1, 2));
        assert!(tx.get::<Stocked, _>(&9u64)?.is_none());
        let all: Vec<u32> = tx.range::<Stocked>(..)?.iter().map(|s| s.available).collect();
        assert_eq!(all, [2, 4]);
        // Rows read any other way become views with `views`.
        let rows = tx.range::<Product>(2u64..)?;
        assert_eq!(tx.views::<Stocked>(rows)?[0].held, 1);
        Ok(())
    })
    .unwrap();
    // The watch saw ann's line (product 1's total), not bob's (product 2's).
    assert!(matches!(teapot.blocking_next(), Some(Ok(haplak_db::ViewEvent::Changed { .. }))));
    assert!(teapot.try_next().is_none(), "bob's line was another product's");
    // A change to the row itself is seen too, and so is a line leaving (its basket deleted).
    set_stock(&db, 1, 4).unwrap();
    assert!(matches!(teapot.blocking_next(), Some(Ok(haplak_db::ViewEvent::Changed { .. }))));
    db.write(|tx| tx.delete::<Basket, _>("ann").map(drop)).unwrap();
    assert!(matches!(teapot.blocking_next(), Some(Ok(haplak_db::ViewEvent::Changed { .. }))));
    let available = db.read(Freshness::Local, |tx| Ok(tx.get::<Stocked, _>(&1u64)?.unwrap().available)).unwrap();
    assert_eq!(available, 4);
    drop(teapot);
    Arc::into_inner(db).expect("one owner").shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
