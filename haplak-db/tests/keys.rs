//! Primary keys of several fields, `Ref`s included: a basket line keyed by its basket and its
//! product. The key is the fields' tuple, looked up with `Id`s; each `Ref` in it is checked,
//! restricts or cascades as any other; and `belonging_to` and `watch_belonging_to` find a
//! basket's lines from the basket's `Id` alone.

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::{Database, DbConfig, Error, Event, Freshness, Id, Model, Models, Ref};
use serde::{Deserialize, Serialize};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Product {
    #[primary_key]
    id: u64,
    name: String,
}

#[haplak_db::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Basket {
    #[primary_key]
    id: String,
}

/// So many of one product, in one basket: keyed by both.
#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct BasketLine {
    #[primary_key]
    #[reference(on_delete = "cascade")]
    basket: Ref<Basket>,
    #[primary_key]
    product: Ref<Product>,
    quantity: u32,
}

fn models() -> Models {
    Models::new().define::<Product>().unwrap().define::<Basket>().unwrap().define::<BasketLine>().unwrap()
}

fn open(name: &str) -> (Database, std::path::PathBuf) {
    let dir = temp_dir(name);
    let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    (db, dir)
}

/// Two products, two baskets: ann's holds two teapots and a towel, bob's one towel.
fn stocked(db: &Database) {
    db.write(|tx| {
        let teapot = Product { id: 1, name: "teapot".into() };
        let towel = Product { id: 2, name: "towel".into() };
        let (ann, bob) = (Basket { id: "ann".into() }, Basket { id: "bob".into() });
        let line = |b: &Basket, p: &Product, quantity| BasketLine { basket: Ref::of(b), product: Ref::of(p), quantity };
        let lines = [line(&ann, &teapot, 2), line(&ann, &towel, 1), line(&bob, &towel, 1)];
        for row in [teapot.clone(), towel.clone()] {
            tx.insert(row)?;
        }
        tx.insert(ann.clone())?;
        tx.insert(bob.clone())?;
        for l in lines {
            tx.insert(l)?;
        }
        Ok(())
    })
    .unwrap();
}

/// What a line's key is made of: a basket's id and a product's, unchecked.
fn key(basket: &str, product: u64) -> (Id<Basket>, Id<Product>) {
    (Id::new(basket.to_string()), Id::new(product))
}

#[test]
fn a_key_of_two_refs_is_looked_up_by_ids_and_taken_once() {
    let (db, dir) = open("keys-lookup");
    stocked(&db);
    db.read(Freshness::Local, |tx| {
        let line = tx.get::<BasketLine, _>(&key("ann", 1))?.unwrap();
        assert_eq!(line.quantity, 2);
        // The key a row gives is the one it's looked up by.
        assert_eq!(line.primary_key(), key("ann", 1));
        assert!(tx.get::<BasketLine, _>(&key("bob", 1))?.is_none());
        Ok(())
    })
    .unwrap();
    // One line for each basket and product: a second is refused, and an upsert replaces it.
    let again = db.write(|tx| {
        let line = tx.get::<BasketLine, _>(&key("ann", 1))?.unwrap();
        tx.insert(BasketLine { quantity: 5, ..line })
    });
    assert!(matches!(again, Err(Error::AlreadyExists { .. })), "{again:?}");
    db.write(|tx| {
        let line = tx.get::<BasketLine, _>(&key("ann", 1))?.unwrap();
        tx.upsert(BasketLine { quantity: 3, ..line })?;
        Ok(())
    })
    .unwrap();
    let quantity = db.read(Freshness::Local, |tx| Ok(tx.get::<BasketLine, _>(&key("ann", 1))?.unwrap().quantity)).unwrap();
    assert_eq!(quantity, 3);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_baskets_lines_are_found_and_watched_from_its_id() {
    let (db, dir) = open("keys-belonging");
    let mut watched = db.watch_belonging_to::<BasketLine>(&Id::<Basket>::new("bob".to_string())).unwrap();
    stocked(&db);
    db.read(Freshness::Local, |tx| {
        let ann: Vec<u32> = tx.belonging_to::<BasketLine>(&Id::<Basket>::new("ann".to_string()))?.iter().map(|l| l.quantity).collect();
        assert_eq!(ann, [2, 1]);
        // From the row, or a reference to it, the same.
        let bob = tx.get::<Basket, _>("bob")?.unwrap();
        assert_eq!(tx.belonging_to::<BasketLine>(&bob)?.len(), 1);
        assert_eq!(tx.belonging_to::<BasketLine>(&Ref::of(&bob))?.len(), 1);
        // A basket that doesn't exist has nothing in it.
        assert!(tx.belonging_to::<BasketLine>(&Id::<Basket>::new("cy".to_string()))?.is_empty());
        Ok(())
    })
    .unwrap();
    // Only bob's line reached his watch: ann's two didn't.
    match watched.blocking_next() {
        Some(Ok(Event::Inserted { new, .. })) => assert_eq!((new.basket.key().as_str(), *new.product.key()), ("bob", 2)),
        other => panic!("expected bob's line, got {other:?}"),
    }
    assert!(watched.try_next().is_none());
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn each_ref_in_a_key_is_checked_and_deleting_a_basket_deletes_its_lines() {
    let (db, dir) = open("keys-checked");
    stocked(&db);
    // A product in a basket can't be deleted: the key's product restricts.
    let refused = db.write(|tx| tx.delete::<Product, _>(&2u64));
    assert!(matches!(&refused, Err(Error::Referenced { model, by, count: 2 }) if model == "Product" && by == "BasketLine"), "{refused:?}");
    // A line naming a basket that was never written is refused.
    let dangling = db.write(|tx| {
        let towel = tx.get::<Product, _>(&2u64)?.unwrap();
        let ghost = Basket { id: "ghost".into() };
        tx.insert(BasketLine { basket: Ref::of(&ghost), product: Ref::of(&towel), quantity: 1 })
    });
    assert!(matches!(dangling, Err(Error::ForeignKeyViolation { .. })), "{dangling:?}");
    // Deleting ann's basket deletes her two lines, and leaves bob's.
    db.write(|tx| tx.delete::<Basket, _>("ann").map(drop)).unwrap();
    db.read(Freshness::Local, |tx| {
        assert_eq!(tx.count::<BasketLine>()?, 1);
        assert!(tx.get::<BasketLine, _>(&key("bob", 2))?.is_some());
        Ok(())
    })
    .unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn two_key_fields_are_described_as_one_key_of_both() {
    // (The macro's refusals, a serial key beside another and an optional key field, are
    // tested in haplak-db-macros.)
    let fields = BasketLine::fields();
    let names: Vec<&str> = fields.primaries().iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["basket", "product"]);
    assert!(fields.primary().is_none());
    assert!(matches!(fields.key_shape(), Some(haplak_db::Shape::Tuple(parts)) if parts.len() == 2));
}

type Change<'a> = &'a dyn Fn(&mut haplak_db::Tx<'_>) -> Result<(), Error>;

/// On a shop of its own: how often a write doing `f` runs if `other` commits after it has
/// first run, and the lines left.
fn runs_with(f: Change, other: Change) -> (u32, Vec<BasketLine>) {
    let (db, dir) = open("keys-conflicts");
    stocked(&db);
    let mut runs = 0;
    db.write(|tx| {
        runs += 1;
        f(tx)?;
        if runs == 1 {
            db.write(|tx| other(tx))?;
        }
        Ok(())
    })
    .unwrap();
    let left = db.read(Freshness::Latest, |tx| tx.all::<BasketLine>()).unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
    (runs, left)
}

/// A basket's lines are read and deleted by its key alone, so changes to other baskets
/// don't make the transaction run again, though every line is in one table; a change to its
/// own lines does.
#[test]
fn a_baskets_lines_conflict_only_with_changes_to_that_basket() {
    let set = |basket: &'static str, product: u64| {
        move |tx: &mut haplak_db::Tx<'_>| {
            let line = tx.get::<BasketLine, _>(&key(basket, product))?.expect("the line");
            tx.update(BasketLine { quantity: 5, ..line }).map(drop)
        }
    };
    let delete = |tx: &mut haplak_db::Tx<'_>| tx.delete::<Basket, _>("ann").map(drop);
    // As a checkout might: read the basket's lines, and write a row of another table.
    let check_out = |tx: &mut haplak_db::Tx<'_>| {
        let lines = tx.belonging_to::<BasketLine>(&Id::<Basket>::new("ann".into()))?;
        tx.put(Product { id: 9, name: format!("{} lines", lines.len()) })
    };
    for f in [&delete as Change, &check_out] {
        assert_eq!(runs_with(f, &set("bob", 2)).0, 1, "another basket's line changed");
        assert_eq!(runs_with(f, &set("ann", 1)).0, 2, "its own line changed");
    }
    // A line added to the basket meanwhile is found, and goes with it.
    let add = |tx: &mut haplak_db::Tx<'_>| {
        let kettle = Product { id: 3, name: "kettle".into() };
        tx.insert(kettle.clone())?;
        let ann = tx.get::<Basket, _>("ann")?.expect("ann's basket");
        tx.insert(BasketLine { basket: Ref::of(&ann), product: Ref::of(&kettle), quantity: 1 })
    };
    let (runs, left) = runs_with(&delete, &add);
    assert_eq!((runs, left.len()), (2, 1), "bob's line alone is left: {left:?}");
}
