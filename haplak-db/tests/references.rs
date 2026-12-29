//! Checked references (`Ref<M>`, checked with no attribute): a write naming a row that doesn't
//! exist is refused, removing a row still referred to is refused (a `Ref`) or clears the
//! references (an `Option<Ref>`) in the same transaction, and a reference added on another
//! node meanwhile makes the clearing transaction run again. References nested in a `Vec` of
//! `#[haplak_db::embedded]` structs are checked too, and `belonging_to` finds the rows naming a row. (The
//! applier's rule is tested in `pure::apply`; the macro's refusals are `compile_fail`
//! doctests in `src/reference.rs`.)

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::{Database, DbConfig, Error, Freshness, Id, Model, Models, OnDelete, Ref, RefDef, Reference};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct User {
    #[primary_key]
    username: String,
    /// Who invited them: none once that user is removed (an `Option<Ref>` clears).
    invited_by: Option<Ref<User>>,
}

#[haplak_db::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Category {
    #[primary_key]
    name: String,
}

#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Product {
    #[primary_key]
    code: String,
    /// A category can't be removed while a product is in it.
    category: Ref<Category>,
}

#[haplak_db::model(table_id = 4, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Order {
    #[primary_key]
    id: u64,
    customer: Option<Ref<User>>,
    /// History: unchecked, so it may outlive the product.
    products: Vec<Id<Product>>,
}

/// A basket: checked references nested in a `Vec` of structs.
#[haplak_db::model(table_id = 6, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Basket {
    #[primary_key]
    id: u64,
    lines: Vec<Line>,
}

#[haplak_db::embedded]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Line {
    product: Ref<Product>,
    quantity: u32,
}

fn models() -> Models {
    Models::new().define::<User>().unwrap().define::<Category>().unwrap().define::<Product>().unwrap().define::<Order>().unwrap().define::<Basket>().unwrap()
}

/// A reference made from a key, as a stored row is read: these tests name rows that don't
/// exist yet, or ever. (There's no `Ref::new`: an app gets one from a row.)
fn reference<M: Model<Key = String>>(key: &str) -> Ref<M> {
    serde_json::from_value(serde_json::json!(key)).unwrap()
}

fn user(name: &str, invited_by: Option<&str>) -> User {
    User { username: name.into(), invited_by: invited_by.map(reference) }
}

fn order(id: u64, customer: &str) -> Order {
    Order { id, customer: Some(reference(customer)), products: vec![Id::new("teapot".to_string())] }
}

fn product(code: &str) -> Product {
    Product { code: code.into(), category: reference("tea") }
}

fn basket(id: u64, codes: &[&str]) -> Basket {
    Basket { id, lines: codes.iter().map(|c| Line { product: reference(c), quantity: 1 }).collect() }
}

fn open(name: &str) -> (std::path::PathBuf, Database) {
    let dir = temp_dir(name);
    let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    (dir, db)
}

#[test]
fn the_definition_records_each_check() {
    let schema = models().schema().clone();
    let index = |m: u32, i: &str| schema.index(m, i).unwrap().references;
    assert_eq!(index(4, "customer"), Some(Reference { model: 1, on_delete: OnDelete::SetNull }));
    assert_eq!(index(3, "category"), Some(Reference { model: 2, on_delete: OnDelete::Restrict }));
    assert_eq!(index(1, "invited_by"), Some(Reference { model: 1, on_delete: OnDelete::SetNull }));
    assert_eq!(index(6, "lines.product"), Some(Reference { model: 3, on_delete: OnDelete::Restrict }));
    assert_eq!(Basket::references(), [RefDef { index: "lines.product".into(), model: 3, name: "Product", on_delete: OnDelete::Restrict }]);
    // The unchecked `Id`s aren't indexed.
    assert!(schema.index(4, "products").is_none());
}

#[test]
fn a_reference_to_a_row_that_does_not_exist_is_refused() {
    let (dir, db) = open("refs-dangling");
    let e = db.write(|tx| tx.insert(order(1, "nobody"))).unwrap_err();
    assert_eq!(e, Error::ForeignKeyViolation { model: "Order".into(), index: "customer".into(), references: "User".into() });
    assert_eq!(e.message().unwrap().key, "haplak-db-foreign-key-violation");
    // Written in the same transaction, in any order, it's there; so are rows that refer to
    // each other.
    db.write(|tx| {
        tx.insert(order(1, "ann"))?;
        tx.insert(user("ann", Some("bob")))?;
        tx.insert(user("bob", Some("ann")))
    })
    .unwrap();
    // Unchecked references (the order's products) may name anything.
    assert_eq!(db.read(Freshness::Local, |tx| tx.follow(&Id::<Product>::new("teapot".into()))).unwrap(), None);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn removing_a_row_still_referred_to_is_refused_with_a_count() {
    let (dir, db) = open("refs-refuse");
    db.write(|tx| {
        tx.insert(Category { name: "tea".into() })?;
        for code in ["teapot", "cosy"] {
            tx.insert(product(code))?;
        }
        Ok(())
    })
    .unwrap();
    let e = db.write(|tx| tx.delete::<Category, _>("tea")).unwrap_err();
    assert_eq!(e, Error::Referenced { model: "Category".into(), by: "Product".into(), count: 2 });
    assert_eq!(e.message().unwrap().key, "haplak-db-referenced");
    assert_eq!(e.to_string(), "Category: 2 Product rows refer to it");
    // Its products removed first, in the same transaction, it can go.
    db.write(|tx| {
        tx.delete::<Product, _>("teapot")?;
        tx.delete::<Product, _>("cosy")?;
        tx.delete::<Category, _>("tea")
    })
    .unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn removing_a_row_clears_every_reference_to_it() {
    let (dir, db) = open("refs-clear");
    db.write(|tx| {
        tx.insert(user("ann", None))?;
        tx.insert(user("bob", Some("ann")))?;
        tx.insert(user("cy", Some("bob")))?;
        tx.insert(order(1, "ann"))?;
        tx.insert(order(2, "ann"))?;
        tx.insert(order(3, "bob"))
    })
    .unwrap();
    let removed = db.write(|tx| tx.delete::<User, _>("ann")).unwrap().value;
    assert_eq!(removed.username, "ann");
    let (orders, users) = db.read(Freshness::Local, |tx| Ok((tx.all::<Order>()?, tx.all::<User>()?))).unwrap();
    let customers: Vec<Option<&str>> = orders.iter().map(|o| o.customer.as_ref().map(|c| c.key().as_str())).collect();
    assert_eq!(customers, [None, None, Some("bob")], "her orders stay, without her");
    assert_eq!(users, [user("bob", None), user("cy", Some("bob"))], "who she invited, too");
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_reference_added_meanwhile_makes_clearing_run_again() {
    let dir = temp_dir("refs-race");
    let peers: Vec<haplak_consensus::Peer> = (0..3).map(|i| haplak_consensus::Peer::new(i, ([127, 0, 0, 1], free_port()).into())).collect();
    let config = |i: u16| DbConfig { path: dir.join(format!("n{i}.redb")), max_retries: 1_000, write_timeout_ms: 60_000, ..DbConfig::default() };
    let node = |i: u16| {
        haplak_consensus::spawn(haplak_consensus::NodeConfig { id: i, peers: peers.clone(), data_dir: Some(dir.join(format!("n{i}"))), quiet: true, secret: Some(haplak_consensus::TEST_SECRET.into()), ..haplak_consensus::NodeConfig::default() }).unwrap()
    };
    let dbs: Vec<Database> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..3u16).map(|i| s.spawn(move || Database::open(node(i), models(), config(i)).unwrap())).collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let c = dbs[0].write(|tx| tx.insert(user("ann", None))).unwrap();
    dbs[1].catch_up(Freshness::AtLeast(c.slot)).unwrap();

    // Node 0 removes ann, but its first attempt waits, after looking for her orders (none),
    // until node 1 has placed one.
    let attempts = AtomicUsize::new(0);
    let (placed_tx, placed_rx) = std::sync::mpsc::channel::<()>();
    let placed_rx = std::sync::Mutex::new(placed_rx);
    std::thread::scope(|s| {
        s.spawn(|| {
            dbs[0]
                .write(|tx| {
                    let removed = tx.delete::<User, _>("ann");
                    if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                        placed_rx.lock().unwrap().recv().unwrap();
                    }
                    removed
                })
                .unwrap();
        });
        while attempts.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        dbs[1].write(|tx| tx.insert(order(1, "ann"))).unwrap();
        placed_tx.send(()).unwrap();
    });
    assert!(attempts.load(Ordering::SeqCst) >= 2, "the first attempt conflicted");
    let last = dbs.iter().map(|d| d.last_committed()).max().unwrap();
    for db in &dbs {
        let o = db.read(Freshness::AtLeast(last), |tx| tx.get::<Order, _>(&1u64)).unwrap().unwrap();
        assert_eq!(o.customer, None, "the order placed meanwhile lost its customer too");
    }
    for db in dbs {
        db.shutdown().unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A comment goes with the user who wrote it, and with the comment it answers.
#[haplak_db::model(table_id = 7, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Comment {
    #[primary_key]
    id: u64,
    #[reference(on_delete = "cascade")]
    author: Ref<User>,
    #[reference(on_delete = "cascade")]
    answers: Option<Ref<Comment>>,
}

/// A report keeps its comment; a pin loses it.
#[haplak_db::model(table_id = 8, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Report {
    #[primary_key]
    id: u64,
    comment: Ref<Comment>,
    /// Who is looking into it: their reports go with them.
    #[reference(on_delete = "cascade")]
    moderator: Option<Ref<User>>,
}

#[haplak_db::model(table_id = 9, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Pin {
    #[primary_key]
    place: u64,
    comment: Option<Ref<Comment>>,
}

#[test]
fn deleting_a_row_deletes_the_rows_that_cascade_from_it() {
    let dir = temp_dir("refs-cascade");
    let models = Models::new().define::<User>().unwrap().define::<Comment>().unwrap().define::<Report>().unwrap().define::<Pin>().unwrap();
    assert_eq!(models.schema().index(7, "answers").unwrap().references, Some(Reference { model: 7, on_delete: OnDelete::Cascade }));
    let db = Database::open(single_node(&dir, free_port()), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    let to = |id: u64| -> Ref<Comment> { serde_json::from_value(id.into()).unwrap() };
    let comment = |id: u64, author: &str, answers: Option<u64>| Comment { id, author: reference(author), answers: answers.map(to) };
    db.write(|tx| {
        for name in ["ann", "bob", "mod"] {
            tx.insert(user(name, None))?;
        }
        // 1 (ann) <- 2 (bob) <- 3 (bob) <- 4 (ann), and 5 (bob) apart. 6 and 7 answer each other.
        for (id, author, answers) in [(1, "ann", None), (2, "bob", Some(1)), (3, "bob", Some(2)), (4, "ann", Some(3)), (5, "bob", None), (6, "bob", Some(7)), (7, "bob", Some(6))] {
            tx.insert(comment(id, author, answers))?;
        }
        tx.insert(Report { id: 1, comment: to(3), moderator: Some(reference("mod")) })?;
        tx.insert(Pin { place: 1, comment: Some(to(4)) })?;
        tx.insert(Pin { place: 2, comment: Some(to(5)) })
    })
    .unwrap();
    let left = |db: &Database| db.read(Freshness::Latest, |tx| Ok(tx.all::<Comment>()?.iter().map(|c| c.id).collect::<Vec<_>>())).unwrap();

    // The report restricts: nothing at all is deleted.
    let e = db.write(|tx| tx.delete::<Comment, _>(&1u64)).unwrap_err();
    assert_eq!(e, Error::Referenced { model: "Comment".into(), by: "Report".into(), count: 1 });
    assert_eq!(left(&db), [1, 2, 3, 4, 5, 6, 7]);
    // A cycle ends.
    db.write(|tx| tx.delete::<Comment, _>(&6u64)).unwrap();
    assert_eq!(left(&db), [1, 2, 3, 4, 5]);
    // The report goes first, in the same transaction; then the whole thread does, and the pin
    // to its last comment is cleared.
    let gone = db
        .write(|tx| {
            tx.delete::<User, _>("mod")?;
            tx.delete::<Comment, _>(&1u64)
        })
        .unwrap()
        .value;
    assert_eq!(gone.id, 1);
    assert_eq!(left(&db), [5]);
    db.read(Freshness::Latest, |tx| {
        assert_eq!((tx.count::<Report>()?, tx.count::<User>()?), (0, 2));
        assert_eq!(tx.all::<Pin>()?, [Pin { place: 1, comment: None }, Pin { place: 2, comment: Some(to(5)) }]);
        Ok(())
    })
    .unwrap();
    // A report of a comment that goes too doesn't stop it, if it goes as well: bob moderates
    // the report of his own comment.
    db.write(|tx| tx.insert(Report { id: 2, comment: to(5), moderator: Some(reference("bob")) })).unwrap();
    db.write(|tx| tx.delete::<User, _>("bob")).unwrap();
    assert_eq!(left(&db), [] as [u64; 0]);
    assert!(db.read(Freshness::Latest, |tx| tx.is_empty::<Report>()).unwrap());
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// During a rolling upgrade, older code doesn't define the models a newer release added. It
/// still finds their rows that refer to a row it deletes, from the recorded models, and names
/// them: a `"restrict"` refuses as usual, and a `"cascade"` or `"set_null"` it can't carry out
/// is refused, saying why, rather than left for the applier (whose refusal named neither).
#[test]
fn older_code_deleting_what_a_newer_models_rows_name_is_refused_by_name() {
    let dir = temp_dir("refs-older");
    let port = free_port();
    let open = |models: Models| Database::open(single_node(&dir, port), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    // The newer release: products restrict their category; a report goes with its moderator;
    // a pin is cleared when its comment goes.
    let newer = Models::new().define::<User>().unwrap().define::<Category>().unwrap().define::<Product>().unwrap().define::<Comment>().unwrap().define::<Report>().unwrap().define::<Pin>().unwrap();
    let db = open(newer);
    let to = |id: u64| -> Ref<Comment> { serde_json::from_value(id.into()).unwrap() };
    db.write(|tx| {
        for name in ["ann", "mod"] {
            tx.insert(user(name, None))?;
        }
        tx.insert(Category { name: "pots".into() })?;
        tx.insert(Product { code: "teapot".into(), category: reference("pots") })?;
        for id in [1, 2, 3] {
            tx.insert(Comment { id, author: reference("ann"), answers: None })?;
        }
        tx.insert(Pin { place: 1, comment: Some(to(1)) })?;
        tx.insert(Report { id: 1, comment: to(3), moderator: Some(reference("mod")) })
    })
    .unwrap();
    db.shutdown().unwrap();

    // The older release defines users, categories and comments, but not products, reports or pins.
    let db = open(Models::new().define::<User>().unwrap().define::<Category>().unwrap().define::<Comment>().unwrap());
    let e = db.write(|tx| tx.delete::<Category, _>("pots")).unwrap_err();
    assert_eq!(e, Error::Referenced { model: "Category".into(), by: "Product".into(), count: 1 });
    assert_eq!(e.to_string(), "Category: 1 Product rows refer to it");

    let e = db.write(|tx| tx.delete::<User, _>("mod")).unwrap_err().to_string();
    assert_eq!(
        e,
        "invalid transaction: User can't be deleted: deleting it would delete 1 Report row (through Report's moderator), \
         but this code doesn't define Report. Deploy code that defines Report to every node first"
    );
    let e = db.write(|tx| tx.delete::<Comment, _>(&1u64)).unwrap_err().to_string();
    assert!(e.contains("deleting it would clear the reference of 1 Pin row (through Pin's comment)"), "{e}");
    // With no rows of them referring, the delete goes ahead.
    db.write(|tx| tx.delete::<Comment, _>(&2u64)).unwrap();
    db.read(Freshness::Latest, |tx| {
        assert_eq!(tx.all::<Comment>()?.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(tx.count::<User>()?, 2);
        Ok(())
    })
    .unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// Version 1 of a note: its author unchecked, and not a secondary key.
mod v1 {
    use haplak_db::Id;
    use serde::{Deserialize, Serialize};

    #[haplak_db::model(table_id = 5, version = 1, name = "Note")]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Note {
        #[primary_key]
        pub id: u64,
        pub author: Option<Id<super::User>>,
    }
}

/// Version 2: checked (a `Ref`), cleared when the author goes.
#[haplak_db::model(table_id = 5, version = 2)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Note {
    #[primary_key]
    id: u64,
    author: Option<Ref<User>>,
}

#[test]
fn a_migration_clears_references_to_rows_already_gone() {
    let dir = temp_dir("refs-migrate");
    let port = free_port();
    let config = || DbConfig { path: dir.join("db.redb"), ..DbConfig::default() };
    let note = |id: u64, author: &str| v1::Note { id, author: Some(Id::new(author.to_string())) };
    let db = Database::open(single_node(&dir, port), Models::new().define::<User>().unwrap().define::<v1::Note>().unwrap(), config()).unwrap();
    db.write(|tx| {
        tx.insert(user("ann", None))?;
        tx.insert(note(1, "ann"))?;
        // Bob's account went before notes' authors were checked.
        tx.insert(note(2, "bob"))
    })
    .unwrap();
    db.shutdown().unwrap();

    let db = Database::open(single_node(&dir, port), Models::new().define::<User>().unwrap().define::<Note>().unwrap().reads_older::<Note>(), config()).unwrap();
    db.migrate::<Note>().unwrap();
    let notes = db.read(Freshness::Latest, |tx| tx.all::<Note>()).unwrap();
    assert_eq!(notes, [Note { id: 1, author: Some(reference("ann")) }, Note { id: 2, author: None }]);
    // In force from now on.
    db.write(|tx| tx.delete::<User, _>("ann")).unwrap();
    assert_eq!(db.read(Freshness::Local, |tx| tx.get::<Note, _>(&1u64)).unwrap().unwrap().author, None);
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn references_in_a_vec_of_structs_are_checked() {
    let (dir, db) = open("refs-embedded");
    db.write(|tx| {
        tx.insert(Category { name: "tea".into() })?;
        tx.insert(product("teapot"))?;
        tx.insert(product("cosy"))
    })
    .unwrap();
    // A line naming a product that doesn't exist is refused, wherever it is in the row.
    let e = db.write(|tx| tx.insert(basket(1, &["teapot", "no-such-thing"]))).unwrap_err();
    assert_eq!(e, Error::ForeignKeyViolation { model: "Basket".into(), index: "lines.product".into(), references: "Product".into() });
    db.write(|tx| {
        tx.insert(basket(1, &["teapot", "cosy"]))?;
        tx.insert(basket(2, &["teapot", "teapot"]))
    })
    .unwrap();
    // Removing a product in a basket is refused, counting the baskets (not the lines).
    let e = db.write(|tx| tx.delete::<Product, _>("teapot")).unwrap_err();
    assert_eq!(e, Error::Referenced { model: "Product".into(), by: "Basket".into(), count: 2 });
    // Once no line names it, it can go: the index follows each line.
    db.write(|tx| {
        tx.update(basket(1, &["cosy"]))?;
        tx.delete::<Basket, _>(&2u64)?;
        tx.delete::<Product, _>("teapot")
    })
    .unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn follow_gives_a_refs_row_and_belonging_to_finds_the_rows_naming_one() {
    let (dir, db) = open("refs-follow");
    db.write(|tx| {
        tx.insert(Category { name: "tea".into() })?;
        tx.insert(product("teapot"))?;
        tx.insert(product("cosy"))?;
        tx.insert(basket(1, &["teapot", "cosy"]))?;
        tx.insert(basket(2, &["cosy"]))?;
        tx.insert(basket(3, &["teapot", "teapot"]))
    })
    .unwrap();
    db.read(Freshness::Local, |tx| {
        let b = tx.get::<Basket, _>(&1u64)?.unwrap();
        // A `Ref` follows to the row itself: no `None` to handle.
        let first: Product = tx.follow(&b.lines[0].product)?;
        assert_eq!(first.code, "teapot");
        // An `Id` follows to an `Option`.
        assert_eq!(tx.follow(first.category.id())?.map(|c: Category| c.name), Some("tea".to_string()));
        // Through `lines.product`, found from the types; each basket once.
        let ids = |bs: Vec<Basket>| bs.iter().map(|b| b.id).collect::<Vec<_>>();
        assert_eq!(ids(tx.belonging_to::<Basket>(&first)?), [1, 3]);
        let tea = tx.get::<Category, _>("tea")?.unwrap();
        assert_eq!(tx.belonging_to::<Product>(&tea)?.len(), 2);
        // A `Ref` compares with an `Id` from outside.
        assert!(b.lines[0].product == Id::new("teapot".to_string()));
        // No link, or no single one, is an error naming what it found.
        assert_eq!(tx.belonging_to::<Basket>(&tea), Err(Error::AmbiguousReference { model: "Basket".into(), to: "Category".into(), fields: vec![] }));
        Ok(())
    })
    .unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// Two fields naming the same model: `belonging_to` can't choose.
#[haplak_db::model(table_id = 7, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Gift {
    #[primary_key]
    id: u64,
    from: Ref<User>,
    to: Ref<User>,
}

#[test]
fn belonging_to_through_two_fields_names_both() {
    let dir = temp_dir("refs-two");
    let db = Database::open(single_node(&dir, free_port()), Models::new().define::<User>().unwrap().define::<Gift>().unwrap(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    db.write(|tx| {
        tx.insert(user("ann", None))?;
        tx.insert(user("bob", None))?;
        tx.insert(Gift { id: 1, from: reference("ann"), to: reference("bob") })
    })
    .unwrap();
    db.read(Freshness::Local, |tx| {
        let ann = tx.get::<User, _>("ann")?.unwrap();
        let e = tx.belonging_to::<Gift>(&ann).unwrap_err();
        assert_eq!(e.to_string(), "Gift refers to User through from and to: use all_by with the one you mean");
        // The explicit form: each top-level reference has a key constant.
        assert_eq!(tx.all_by(GiftIndex::from, Ref::of(&ann).id())?.len(), 1);
        assert_eq!(tx.all_by(GiftIndex::to, Ref::of(&ann).id())?.len(), 0);
        Ok(())
    })
    .unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// A `Ref` inside a struct that isn't `#[haplak_db::embedded]`: haplak-db can't see it.
#[haplak_db::model(table_id = 8, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Hidden {
    #[primary_key]
    id: u64,
    lines: Vec<Unmarked>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Unmarked {
    product: Ref<Product>,
}

#[test]
fn a_ref_haplak_db_cannot_see_is_refused() {
    let dir = temp_dir("refs-hidden");
    let models = models().define::<Hidden>().unwrap();
    let db = Database::open(single_node(&dir, free_port()), models, DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
    let e = db.write(|tx| tx.insert(Hidden { id: 1, lines: vec![Unmarked { product: reference("teapot") }] })).unwrap_err();
    assert!(e.to_string().contains("add #[haplak_db::embedded]"), "{e}");
    // With no Ref in it, it's written.
    db.write(|tx| tx.insert(Hidden { id: 2, lines: vec![] })).unwrap();
    db.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
