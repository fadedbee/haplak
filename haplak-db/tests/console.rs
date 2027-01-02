//! The data console: what it answers about a stopped node's file, without the app's types
//! being named.

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::console::{Console, File};
use haplak_db::pure::console::parse;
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
    /// A secret's sum is never shown either.
    #[secret]
    #[sum]
    balance_pence: i64,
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
    #[sum]
    #[sum(by = customer)]
    total_pence: i64,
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
    let user = |id, name: &str| User { id, name: name.into(), email: format!("{name}@example.com"), password_hash: "argon2id$x".into(), balance_pence: 5 };
    db.write(|tx| {
        let ann = tx.insert_serial(|id| user(id, "ann"))?;
        let bob = tx.insert_serial(|id| user(id, "bob"))?;
        let teapot = Product { code: "teapot".into(), price_pence: 2400 };
        let cosy = Product { code: "a cosy, red".into(), price_pence: 900 };
        tx.insert(Link { token: "guessable".into(), purpose: "reset".into() })?;
        tx.insert(teapot.clone())?;
        tx.insert(cosy.clone())?;
        for (who, what) in [(&ann, &teapot), (&bob, &cosy), (&ann, &cosy)] {
            let total_pence = 2 * what.price_pence as i64;
            tx.insert_serial(|id| Order { id, customer: Ref::of(who), placed_at: AgreedTime::on_commit(), lines: vec![Line { product: Ref::of(what), quantity: 2 }], referrer: Some(Id::new(99)), total_pence })?;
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
    assert!(order.contains("customer     1  -> User 1") && order.contains(r#"lines.product  -> Product "a cosy, red""#), "{order}");
    assert!(order.contains("placed_at    20"), "a time is shown as one: {order}");
    assert!(said("follow Order 3 customer").starts_with("User 1\n"));
    assert!(said("follow Order 3 lines.product").contains("900"));
    assert_eq!(said("follow Order 3 referrer"), "User 99\n\nno User 99", "an Id may outlive its row");
    assert!(refused("follow Order 3 placed_at").contains("names no row"));
    let theirs = said("belonging_to User 1 Order");
    assert!(theirs.starts_with("through customer:") && theirs.ends_with("2 rows"), "{theirs}");
    assert!(said("belonging_to Product teapot Order").contains("through lines.product:"));
    assert!(refused("belonging_to Order 1 User").contains("no checked reference"));

    // Queries: as query! reads them, naming no field that isn't shown.
    let ids = said("SELECT id, total_pence FROM Order WHERE customer = 1 ORDER BY id DESC");
    assert_eq!(first_column(ids.clone()), ["3", "1"], "{ids}");
    assert!(refused(r#"select FROM User WHERE email = "ann@example.com""#).contains("User's email isn't shown, so a query can't name it"));
    assert_eq!(ask(r#"SELECT COUNT(*) FROM User WHERE email = "ann@example.com""#, true).unwrap(), "1 row");
    assert!(ask("SELECT password_hash FROM User", true).unwrap_err().contains("isn't shown"), "a secret, even with hidden fields shown");
    assert!(refused(r#"select FROM Link WHERE token LIKE "g%""#).contains("isn't shown"));
    let links = said("select FROM Link");
    assert!(links.contains("(secret)") && !links.contains("guessable"), "{links}");
    let joined = said("select FROM Order JOIN User WHERE Order.id = 3");
    assert!(joined.contains("User.email") && joined.contains("(hidden)") && !joined.contains("argon2id"), "{joined}");
    let timed = said(r#"SELECT id FROM Order WHERE placed_at > "2020-01-01T00:00:00Z""#);
    assert!(timed.contains("3 rows") && timed.contains("note: "), "{timed}");
    assert!(refused("select FROM Order JOIN Product").contains("no reference links Product with Order"), "only top-level references link models");
    let inside = refused("select FROM Order JOIN Product ON Order.lines = Product.code");
    assert!(inside.contains("lines"), "a reference inside a list can't be joined: {inside}");
    let rust = said("rust FROM Order WHERE customer = {who} LIMIT 5");
    assert!(rust.contains("pub fn query(tx: &mut Tx<'_>, who: &Ref<User>) -> Result<Vec<Order>, Error>") && rust.contains("tx.first_n_by(OrderIndex::customer_placed_at.starting(who), .., 5)?"), "{rust}");

    let described = said("describe Order");
    for part in ["version 1", "names a User, on_delete restrict", "customer, placed_at", "AgreedTime", "primary key, serial"] {
        assert!(described.contains(part), "{part}: {described}");
    }
    // Sums: the whole table's, a customer's (or a range of customers'), and each customer's.
    assert_eq!((said("sum Order total_pence"), said("sum_by Order total_pence_by_customer 1"), said("sum_by Order total_pence_by_customer 1..=2")), ("8400".into(), "6600".into(), "8400".into()));
    let each = said("sum_each Order total_pence_by_customer");
    assert!(each.lines().any(|l| l.split_whitespace().eq(["1", "6600"])) && each.ends_with("2 groups"), "{each}");
    assert!(refused("sum Order total_pence_by_customer").contains("sum_by Order total_pence_by_customer KEY"));
    assert!(refused("sum_by Order total_pence 1").contains("isn't grouped"));
    assert!(refused("sum Order spent").contains("no sum spent: it has total_pence, total_pence_by_customer"));
    // The same, in the query language; a field that isn't shown can't be grouped, summed or have
    // its ends shown.
    assert_eq!(said("SELECT SUM(total_pence) FROM Order"), "8400");
    let groups = said("SELECT customer, SUM(total_pence) FROM Order GROUP BY customer");
    assert!(groups.lines().any(|l| l.split_whitespace().eq(["1", "6600"])) && groups.ends_with("2 groups"), "{groups}");
    assert_eq!(said("explain SELECT customer, SUM(total_pence) FROM Order GROUP BY customer"), "groups of index customer (all), with sum total_pence_by_customer");
    for hidden in ["SELECT email, COUNT(*) FROM User GROUP BY email", "SELECT MIN(email) FROM User", "SELECT COUNT(*) FROM User GROUP BY email"] {
        assert!(refused(hidden).contains("User's email isn't shown, so a query can't name it"), "{hidden}");
    }
    assert_eq!(ask("SELECT MIN(email) FROM User", true).unwrap(), "ann@example.com");
    let rust = said("rust SELECT customer, SUM(total_pence) FROM Order GROUP BY customer");
    assert!(rust.contains("tx.sum_each(OrderSum::total_pence_by_customer, .., usize::MAX)?"), "{rust}");
    assert!(refused("sum User balance_pence").contains("isn't shown"));
    assert!(ask("sum User balance_pence", true).is_err(), "a secret's sum, even with hidden fields shown");
    assert!(described.contains("total_pence_by_customer  total_pence  customer"), "{described}");
    let sums = Console::new(&models, file.snapshot()).sums("Order", 1).unwrap();
    assert_eq!((sums[0].total, sums[1].groups.clone(), sums[1].more), (Some(8400.into()), vec![("1".to_string(), 6600.into())], true));
    assert!(Console::new(&models, file.snapshot()).sums("User", 9).unwrap()[0].withheld.is_some());
    assert_eq!(said("get User 77"), "no User 77");
    assert!(refused("get Nothing 1").contains("no table Nothing: there are"));
    assert!(refused("first 1 User name a").contains("no index name"));
    assert!(refused("get User ann").contains("isn't a u64"));
    // The log: its transactions decoded, withholding what the console withholds.
    let logged = |line: &str, hidden: bool| Console::new(&models, file.snapshot()).show_hidden(hidden).log_dir(&dir.join("node")).answer(&parse(line).unwrap().unwrap());
    let latest = logged("log", false).unwrap();
    assert!(latest.contains("define User, Order, Product, Link, Sequence") && latest.contains("writes User (2), Order (3), Product (2), Link, Sequence (2)"), "{latest}");
    let all = logged("log ..", false).unwrap();
    for part in [
        "put User 1 (model version 1)\n      {\"id\":1,\"name\":\"ann\",\"email\":\"(hidden)\",\"password_hash\":\"(secret)\",\"balance_pence\":\"(secret)\"}",
        "index email (hidden)",
        "sum balance_pence (secret)",
        "put Link (hidden)",
        r#"put Product "a cosy, red" (model version 1)"#,
        "index price_pence 900",
        "get Product teapot: absent",
        // A postcard row, read by this code, its agreed time filled in.
        "put Order 3 (model version 1)\n      {\"id\":3,\"customer\":1,\"placed_at\":17",
        r#"index lines.product "a cosy, red""#,
        "index customer_placed_at 1,20",
        "sum total_pence 1800, sum total_pence_by_customer 1800",
    ] {
        assert!(all.contains(part), "{part}\n\n{all}");
    }
    for secret in ["argon2id", "guessable", "ann@example.com"] {
        assert!(!all.contains(secret), "{secret}: {all}");
    }
    let shown = logged("log ..", true).unwrap();
    assert!(shown.contains("ann@example.com") && shown.contains("index email ann@example.com") && !shown.contains("argon2id"), "{shown}");
    let json = logged("log .. --json", false).unwrap();
    for line in json.lines() {
        let slot: serde_json::Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert!(slot["slot"].is_u64() && slot["commands"].is_array(), "{line}");
    }
    assert!(json.contains(r#"{"put":{"indexes":{"price_pence":900},"key":"a cosy, red","model":"Product","model_version":1,"value":{"code":"a cosy, red","price_pence":900}}}"#), "{json}");
    assert!(!json.contains("argon2id") && !json.contains("guessable"), "{json}");
    assert!(logged("log 999", false).unwrap_err().starts_with("the log holds slots 0 to "));
    assert!(refused("log").contains("there's no log to read here"));
    drop(file);
    assert_eq!(std::fs::read(&path).unwrap(), before, "looking changes nothing");
    let _ = std::fs::remove_dir_all(dir);
}

/// Views of what may not be shown: each shows no more than its model does.
mod views {
    use super::*;
    use haplak_db::Ref;

    #[haplak_db::model(table_id = 1, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Shop {
        #[primary_key]
        id: u64,
        #[secret]
        safe: u32,
        #[export(skip)]
        rent: u32,
        shelves: u32,
    }

    #[haplak_db::model(table_id = 2, version = 1)]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    struct Wage {
        #[primary_key]
        id: u64,
        shop: Ref<Shop>,
        #[export(skip)]
        #[sum(by = shop)]
        pence: u32,
        #[sum(by = shop)]
        hours: u32,
    }

    #[haplak_db::db_view(of = Shop)]
    #[derive(Clone, Debug)]
    struct Costs {
        #[row]
        shop: Shop,
        #[sum(WageSum::pence_by_shop)]
        wages: u64,
        #[sum(WageSum::hours_by_shop)]
        hours: u64,
        #[value(shop.safe + 1)]
        safe_and_one: u32,
        #[value(shop.rent as u64 + wages)]
        all: u64,
        #[value(shop.shelves * 2)]
        sides: u32,
        #[value(hours / 2)]
        #[secret]
        half: u64,
    }

    #[haplak_db::db_view(of = Shop)]
    #[derive(Clone, Debug)]
    struct Clash {
        #[row]
        shop: Shop,
        #[value(1)]
        sides: u32,
    }

    fn models() -> Models {
        Models::new().define::<Shop>().unwrap().define::<Wage>().unwrap().view::<Costs>().unwrap()
    }

    #[test]
    fn a_views_field_is_hidden_if_what_it_is_made_from_is() {
        let dir = temp_dir("console-views");
        let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
        db.write(|tx| {
            let shop = Shop { id: 1, safe: 1234, rent: 700, shelves: 4 };
            tx.insert(shop.clone())?;
            tx.insert(Wage { id: 1, shop: Ref::of(&shop), pence: 5000, hours: 6 })
        })
        .unwrap();
        let (models, snapshot) = (models(), db.snapshot().unwrap());
        let shown = |hidden: bool| Console::new(&models, &snapshot).show_hidden(hidden).answer(&parse("get Costs 1").unwrap().unwrap()).unwrap();
        let line = |text: &str, field: &str| text.lines().find(|l| l.split_whitespace().next() == Some(field)).unwrap_or_else(|| panic!("{field} in {text}")).to_string();
        let plain = shown(false);
        for field in ["wages", "all", "rent"] {
            assert!(line(&plain, field).ends_with("(hidden)"), "{plain}");
        }
        for field in ["safe_and_one", "half", "safe"] {
            assert!(line(&plain, field).ends_with("(secret)"), "{plain}");
            assert!(line(&shown(true), field).ends_with("(secret)"), "a secret is never shown");
        }
        assert!(line(&plain, "hours").ends_with('6') && line(&plain, "sides").ends_with('8'), "{plain}");
        assert!(line(&shown(true), "all").ends_with("5700"), "{}", shown(true));
        let refused = Console::new(&models, &snapshot).answer(&parse("SELECT id FROM Costs WHERE wages > 4000").unwrap().unwrap()).unwrap_err();
        assert!(refused.contains("Costs's wages isn't shown"), "{refused}");
        db.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_view_is_named_once_and_only_with_its_models() {
        assert!(models().view::<Costs>().unwrap_err().to_string().contains("two models or views are called Costs"));
        assert!(models().view::<Clash>().is_ok());
        // Without Wage, there's nothing for its totals to add up.
        let e = Models::new().define::<Shop>().unwrap().view::<Costs>().unwrap().check_references().unwrap_err();
        assert!(e.to_string().contains("Costs") && e.to_string().contains("Wage"), "{e}");
    }
}
