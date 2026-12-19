//! The data console: what it answers about a stopped node's file, without the app's types
//! being named.

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::console::{Console, File};
use haplak_db::core::console::parse;
use haplak_db::{AgreedTime, Database, DbConfig, Id, Models, Ref};
use serde::{Deserialize, Serialize};

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug)]
struct User {
    #[primary_key(serial)]
    id: u64,
    name: String,
    #[index(unique)]
    #[export(skip)]
    email: String,
    #[secret]
    password_hash: String,
}

/// Postcard, so nothing in the file is readable without its types.
#[haplak_db::model(table_id = 2, version = 1, encoding = "postcard", index(fields(customer, placed_at)))]
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Order {
    #[primary_key(serial)]
    id: u64,
    customer: Ref<User>,
    placed_at: AgreedTime,
    lines: Vec<Line>,
    referrer: Option<Id<User>>,
}

#[haplak_db::embedded]
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Line {
    product: Ref<Product>,
    quantity: u32,
}

#[haplak_db::model(table_id = 3, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Product {
    #[primary_key]
    code: String,
    #[index]
    price_pence: u64,
}

/// Found by a key that isn't for showing: what a link in an email carries.
#[haplak_db::model(table_id = 4, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Link {
    #[primary_key]
    #[secret]
    token: String,
    purpose: String,
}

fn models() -> Models {
    Models::new().define::<User>().unwrap().define::<Order>().unwrap().define::<Product>().unwrap().define::<Link>().unwrap()
}

#[test]
fn it_answers_about_a_stopped_nodes_file() {
    let dir = temp_dir("console");
    let path = dir.join("db.redb");
    let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: path.clone(), ..DbConfig::default() }).unwrap();
    let user = |id, name: &str| User { id, name: name.into(), email: format!("{name}@example.com"), password_hash: "argon2id$x".into() };
    db.write(|tx| {
        let ann = tx.insert_serial(|id| user(id, "ann"))?;
        let bob = tx.insert_serial(|id| user(id, "bob"))?;
        let teapot = Product { code: "teapot".into(), price_pence: 2400 };
        let cosy = Product { code: "a cosy, red".into(), price_pence: 900 };
        tx.insert(Link { token: "guessable".into(), purpose: "reset".into() })?;
        tx.insert(teapot.clone())?;
        tx.insert(cosy.clone())?;
        for (who, what) in [(&ann, &teapot), (&bob, &cosy), (&ann, &cosy)] {
            tx.insert_serial(|id| Order { id, customer: Ref::of(who), placed_at: AgreedTime::on_commit(), lines: vec![Line { product: Ref::of(what), quantity: 2 }], referrer: Some(Id::new(99)) })?;
        }
        Ok(())
    })
    .unwrap();
    let busy = File::open(&path).err().expect("the node has it open");
    assert!(busy.contains("is its node still running?"), "{busy}");
    db.shutdown().unwrap();

    let before = std::fs::read(&path).unwrap();
    let (models, file) = (models(), File::open(&path).unwrap());
    let ask = |line: &str, hidden: bool| Console::new(&models, file.snapshot()).show_hidden(hidden).answer(&parse(line).unwrap().unwrap());
    let said = |line: &str| ask(line, false).unwrap_or_else(|e| panic!("{line}: {e}"));
    let refused = |line: &str| ask(line, false).expect_err(line);

    let tables = said("tables");
    assert!(tables.contains("Order") && tables.lines().any(|l| l.split_whitespace().eq(["User", "1", "2"])), "{tables}");
    assert_eq!((said("count Order"), said("count order customer 1"), said("count Order customer_placed_at 2")), ("3 rows".into(), "2 rows".into(), "1 row".into()));

    // Personal fields only if asked for, and secrets never, nor found by guessing.
    let ann = said("get User 1");
    assert!(ann.contains("email          (hidden)") && ann.contains("password_hash  (secret)"), "{ann}");
    let ann = ask("get User 1", true).unwrap();
    assert!(ann.contains("ann@example.com") && ann.contains("(secret)") && !ann.contains("argon2id"), "{ann}");
    assert!(refused("count User email ann@example.com").contains("isn't shown"));
    assert_eq!(ask("count User email ann@example.com", true).unwrap(), "1 row");

    let links = said("all Link");
    assert!(links.contains("(secret)") && links.contains("reset") && !links.contains("guessable"), "{links}");
    for guess in ["get Link guessable", "first 1 Link guessable.."] {
        assert!(refused(guess).contains("isn't shown"), "{guess}");
    }

    // The newest first, by primary key and by an index over several fields.
    let first_column = |text: String| text.lines().skip(2).map_while(|l| l.split_whitespace().next().map(String::from)).collect::<Vec<_>>();
    assert_eq!(first_column(said("last 2 Order")), ["3", "2"]);
    assert!(said("last 2 Order").ends_with("2 rows, and more"));
    assert_eq!(first_column(said("last 9 Order customer_placed_at 1")), ["3", "1"]);
    assert_eq!(first_column(said("first 9 Product price_pence 1000..")), ["teapot"]);
    assert_eq!(said("first 9 Product price_pence 5000.."), "no rows");
    // A key is typed as it's shown: this one in quotes.
    assert!(said(r#"get Product "a cosy, red""#).contains("900"));

    // References: in a field, inside one, and back again.
    let order = said("get Order 3");
    assert!(order.contains("customer   1  -> User 1") && order.contains(r#"lines.product  -> Product "a cosy, red""#), "{order}");
    assert!(order.contains("placed_at  20"), "a time is shown as one: {order}");
    assert!(said("follow Order 3 customer").starts_with("User 1\n"));
    assert!(said("follow Order 3 lines.product").contains("900"));
    assert_eq!(said("follow Order 3 referrer"), "User 99\n\nno User 99", "an Id may outlive its row");
    assert!(refused("follow Order 3 placed_at").contains("names no row"));
    let theirs = said("belonging_to User 1 Order");
    assert!(theirs.starts_with("through customer:") && theirs.ends_with("2 rows"), "{theirs}");
    assert!(said("belonging_to Product teapot Order").contains("through lines.product:"));
    assert!(refused("belonging_to Order 1 User").contains("no checked reference"));

    let described = said("describe Order");
    for part in ["version 1", "names a User, on_delete restrict", "customer, placed_at", "AgreedTime", "primary key, serial"] {
        assert!(described.contains(part), "{part}: {described}");
    }
    assert_eq!(said("get User 77"), "no User 77");
    assert!(refused("get Nothing 1").contains("no table Nothing: there are"));
    assert!(refused("first 1 User name a").contains("no index name"));
    assert!(refused("get User ann").contains("isn't a u64"));
    drop(file);
    assert_eq!(std::fs::read(&path).unwrap(), before, "looking changes nothing");
    let _ = std::fs::remove_dir_all(dir);
}
