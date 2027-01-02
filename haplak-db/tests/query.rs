//! `query!`: each query gives the rows, and records the reads, of the `Tx` calls it stands
//! for; random queries give what a plain filter and sort over every row give.

mod common;

use common::{free_port, single_node, temp_dir};
use haplak_db::console::Console;
use haplak_db::pure::console::parse;
use haplak_db::{query, Database, DbConfig, Error, Freshness, Id, Models, Query, Read, Ref, Tx};
use proptest::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// The console's `rust` for each query of [`GENERATED`], written by
/// [`the_consoles_rust_is_the_generated_file`].
#[path = "query/generated.rs"]
mod generated;

#[haplak_db::model(table_id = 1, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Customer {
    #[primary_key]
    pub id: u64,
    pub name: String,
}

#[haplak_db::model(table_id = 2, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Product {
    #[primary_key]
    pub id: u64,
    #[index(unique)]
    pub code: String,
    pub name: String,
    #[index]
    pub price_pence: u64,
    #[index]
    pub stock: u32,
    pub discontinued: bool,
    /// Which shelf it's on, if it's out.
    #[index(optional)]
    pub shelf: Option<u32>,
}

mod shop {
    use super::Customer;
    use haplak_db::Ref;
    use serde::{Deserialize, Serialize};

    #[haplak_db::model(table_id = 3, version = 1, index(fields(day, total_pence)))]
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    pub struct Order {
        #[primary_key]
        pub id: u64,
        pub customer: Ref<Customer>,
        pub day: u32,
        #[sum]
        #[sum(by = customer)]
        pub total_pence: i64,
        pub note: Option<String>,
    }
}

use shop::{Order, OrderIndex, OrderSum};

/// Two references to Customer (one of them optional), and one to Order.
#[haplak_db::model(table_id = 4, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Delivery {
    #[primary_key]
    pub id: u64,
    pub order: Ref<Order>,
    pub packed_by: Ref<Customer>,
    pub signed_by: Option<Ref<Customer>>,
}

/// Unchecked references: a review may outlive its product.
#[haplak_db::model(table_id = 5, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Review {
    #[primary_key]
    pub id: u64,
    #[index]
    pub product: Id<Product>,
    pub by: Option<Id<Customer>>,
    pub stars: u8,
}

#[haplak_db::model(table_id = 6, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Basket {
    #[primary_key]
    pub id: String,
}

/// Keyed by two references.
#[haplak_db::model(table_id = 7, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct BasketLine {
    #[primary_key]
    pub basket: Ref<Basket>,
    #[primary_key]
    pub product: Ref<Product>,
    #[sum(by = product)]
    pub quantity: u32,
}

/// Keyed by a reference: an order has one, or none.
#[haplak_db::model(table_id = 8, version = 1)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Address {
    #[primary_key]
    pub order: Ref<Order>,
    pub town: String,
}

/// A view: a product, how many baskets hold, and how many that leaves.
#[haplak_db::db_view(of = Product)]
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Stocked {
    #[row]
    pub product: Product,
    #[sum(BasketLineSum::quantity_by_product)]
    pub held: u32,
    #[value(product.stock - held)]
    pub available: u32,
}

/// A view declared where neither its model nor the sum's is in scope for the query below it.
mod elsewhere {
    #[haplak_db::db_view(of = super::Product)]
    #[derive(Clone, Debug, PartialEq)]
    pub struct Wanted {
        #[sum(super::BasketLineSum::quantity_by_product)]
        pub held: u64,
        #[value(held > 0)]
        pub wanted: bool,
        #[row]
        pub row: super::Product,
    }
}

fn product(id: u64, price_pence: u64, stock: u32, discontinued: bool, shelf: Option<u32>) -> Product {
    Product { id, code: format!("c{id}"), name: format!("Product {}", 10 - id), price_pence, stock, discontinued, shelf }
}

fn ann() -> Customer {
    Customer { id: 1, name: "Ann".into() }
}

fn bob() -> Customer {
    Customer { id: 2, name: "Bob".into() }
}

/// One database for every exact test here (each opening its own would be slow), with the
/// products, orders and deliveries they expect.
fn db() -> &'static Database {
    static DB: OnceLock<Database> = OnceLock::new();
    DB.get_or_init(|| opened("query"))
}

/// The property test's, as the exact tests' but its own, since it adds and removes products
/// (ids from 100) while they run.
fn prop_db() -> &'static Database {
    static DB: OnceLock<Database> = OnceLock::new();
    DB.get_or_init(|| opened("query-prop"))
}

fn models() -> Models {
    Models::new().define::<Customer>().unwrap().define::<Product>().unwrap().define::<Order>().unwrap().define::<Delivery>().unwrap().define::<Review>().unwrap().define::<Basket>().unwrap().define::<BasketLine>().unwrap().define::<Address>().unwrap().view::<Stocked>().unwrap()
}

fn opened(name: &str) -> Database {
    {
        let dir = temp_dir(name);
        let db = Database::open(single_node(&dir, free_port()), models(), DbConfig { path: dir.join("db.redb"), ..DbConfig::default() }).unwrap();
        db.write(|tx| {
            tx.insert(ann())?;
            tx.insert(bob())?;
            for p in [product(1, 300, 5, false, Some(2)), product(2, 120, 0, true, None), product(3, 450, 12, false, Some(1)), product(4, 120, 5, false, None), product(5, 999, 1, false, Some(3)), product(6, 80, 40, true, Some(2))] {
                tx.insert(p)?;
            }
            for (id, who, day, total, note) in [(1, ann(), 1, 500, None), (2, bob(), 1, 1200, Some("gift")), (3, ann(), 2, 300, None), (4, ann(), 2, 900, Some("rush")), (5, bob(), 3, 50, None)] {
                tx.insert(Order { id, customer: Ref::of(&who), day, total_pence: total, note: note.map(String::from) })?;
            }
            for (id, order, packed_by, signed_by) in [(1, 1, ann(), Some(bob())), (2, 2, bob(), None), (3, 4, ann(), Some(ann()))] {
                let order = tx.get::<Order, _>(&order)?.unwrap();
                tx.insert(Delivery { id, order: Ref::of(&order), packed_by: Ref::of(&packed_by), signed_by: signed_by.map(|c| Ref::of(&c)) })?;
            }
            for (basket, lines) in [("ann", vec![(1, 2), (5, 1)]), ("bob", vec![(4, 5)])] {
                let basket = Basket { id: basket.into() };
                tx.insert(basket.clone())?;
                for (id, quantity) in lines {
                    let product = tx.get::<Product, _>(&id)?.unwrap();
                    tx.insert(BasketLine { basket: Ref::of(&basket), product: Ref::of(&product), quantity })?;
                }
            }
            for (id, town) in [(1u64, "York"), (4, "Leeds")] {
                let order = tx.get::<Order, _>(&id)?.unwrap();
                tx.insert(Address { order: Ref::of(&order), town: town.into() })?;
            }
            for (id, product, by, stars) in [(1, 3, Some(1), 5), (2, 3, None, 2), (3, 99, Some(2), 4), (4, 1, Some(2), 3)] {
                tx.insert(Review { id, product: Id::new(product), by: by.map(Id::new), stars })?;
            }
            Ok(())
        })
        .unwrap();
        db
    }
}

/// What `f` gives, and the reads it records, in a transaction of its own.
fn reading<T>(f: impl FnOnce(&mut Tx) -> Result<T, Error>) -> (T, Vec<Read>) {
    db().read(Freshness::Local, |tx| {
        let got = f(tx)?;
        Ok((got, tx.__recorded_reads()))
    })
    .unwrap()
}

/// The query's rows and reads are those of the calls it stands for.
fn same<T: PartialEq + std::fmt::Debug>(query: impl FnOnce(&mut Tx) -> Result<T, Error>, calls: impl FnOnce(&mut Tx) -> Result<T, Error>) -> T {
    let (got, reads) = reading(query);
    let (want, want_reads) = reading(calls);
    assert_eq!(got, want);
    assert_eq!(reads, want_reads);
    got
}

fn ids(ps: &[Product]) -> Vec<u64> {
    ps.iter().map(|p| p.id).collect()
}

#[test]
fn a_range_of_an_index_reads_as_range_by_does() {
    let low = 5;
    let got = same(|tx| tx.select(&query!(FROM Product WHERE stock <= {low})), |tx| tx.range_by(ProductIndex::stock, ..=5));
    assert_eq!(ids(&got), [2, 5, 1, 4], "in the index's order, and by primary key among equal keys");
    // Holes may be literals, values or references.
    same(|tx| tx.select(&query!(FROM Product WHERE stock > {&low} AND stock < 40)), |tx| tx.range_by(ProductIndex::stock, (std::ops::Bound::Excluded(5), std::ops::Bound::Excluded(40))));
    same(|tx| tx.select(&query!(FROM Product WHERE price_pence BETWEEN 100 AND {&300})), |tx| tx.range_by(ProductIndex::price_pence, 100..=300));
}

#[test]
fn the_primary_key_is_read_by_get_and_by_range() {
    let one = same(|tx| tx.select_one(&query!(FROM Product WHERE id = 3)), |tx| tx.get::<Product, _>(&3));
    assert_eq!(one.map(|p| p.stock), Some(12));
    same(|tx| tx.select(&query!(FROM Product WHERE id >= 2 AND id < 5)), |tx| tx.range::<Product>(2..5));
    // `IN`: one look-up for each distinct value, in key order.
    let got = same(
        |tx| tx.select(&query!(FROM Product WHERE id IN (4, 2, 4, 9))),
        |tx| Ok([tx.get::<Product, _>(&2)?, tx.get::<Product, _>(&4)?, tx.get::<Product, _>(&9)?].into_iter().flatten().collect()),
    );
    assert_eq!(ids(&got), [2, 4]);
    let wanted = vec![5, 1];
    same(|tx| tx.select(&query!(FROM Product WHERE id IN {wanted})), |tx| Ok([tx.get::<Product, _>(&1)?, tx.get::<Product, _>(&5)?].into_iter().flatten().collect()));
}

#[test]
fn a_unique_index_gives_one_row_and_strings_may_be_borrowed() {
    let code: &str = "c3";
    let owned = String::from("c3");
    for got in [
        same(|tx| tx.select_one(&query!(FROM Product WHERE code = {code})), |tx| Ok(tx.first_n_by(ProductIndex::code, "c3".to_string()..="c3".to_string(), 2)?.pop())),
        same(|tx| tx.select_one(&query!(FROM Product WHERE code = {owned})), |tx| Ok(tx.first_n_by(ProductIndex::code, "c3".to_string()..="c3".to_string(), 2)?.pop())),
        reading(|tx| tx.select_one(&query!(FROM Product WHERE code = "c3"))).0,
    ] {
        assert_eq!(got.map(|p| p.id), Some(3));
    }
    // More than one is an error.
    let many = db().read(Freshness::Local, |tx| tx.select_one(&query!(FROM Product WHERE stock = 5)));
    assert!(matches!(many, Err(Error::Invalid(ref m)) if m.contains("more than one Product")), "{many:?}");
}

#[test]
fn like_reads_the_range_of_its_prefix() {
    let got = same(|tx| tx.select(&query!(FROM Product WHERE code LIKE "c%")), |tx| tx.range_by(ProductIndex::code, "c".to_string().."d".to_string()));
    assert_eq!(got.len(), 6);
}

#[test]
fn an_order_by_a_key_streams_and_a_limit_stops_it() {
    let got = same(|tx| tx.select(&query!(FROM Product ORDER BY price_pence DESC LIMIT 2)), |tx| tx.last_n_by(ProductIndex::price_pence, .., 2));
    assert_eq!(ids(&got), [5, 3]);
    let ann = Ref::of(&ann());
    // Under one key of an index, rows are in primary-key order, so `ORDER BY id DESC` streams.
    let got = same(|tx| tx.select(&query!(FROM Order WHERE customer = {ann} ORDER BY id DESC LIMIT 2)), |tx| tx.last_n_by(OrderIndex::customer.only(&ann), .., 2));
    assert_eq!(got.iter().map(|o| o.id).collect::<Vec<_>>(), [4, 3]);
}

#[test]
fn an_index_over_several_fields_is_read_by_its_first_fields_then_a_range() {
    let got = same(|tx| tx.select(&query!(FROM Order WHERE day = 2 AND total_pence >= 400)), |tx| tx.range_by(OrderIndex::day_total_pence.starting(&2), 400..));
    assert_eq!(got.iter().map(|o| o.id).collect::<Vec<_>>(), [4]);
    same(|tx| tx.select(&query!(FROM Order WHERE day = 1 AND total_pence = 1200)), |tx| tx.all_by(OrderIndex::day_total_pence, &(1, 1200)));
    same(|tx| tx.select(&query!(FROM Order WHERE day = 2)), |tx| tx.range_by(OrderIndex::day_total_pence.starting(&2), ..));
}

#[test]
fn an_optional_index_serves_only_where_none_is_not_wanted() {
    let got = same(|tx| tx.select(&query!(FROM Product WHERE shelf >= 2)), |tx| tx.range_by(ProductIndex::shelf, 2..));
    assert_eq!(ids(&got), [1, 6, 5]);
    // `<` wants `None` rows too (as Rust orders them), which the index doesn't hold.
    #[allow(deprecated)]
    let q = query!(FROM Product WHERE shelf < 2);
    assert_eq!(q.explain(), "every row; filter shelf < 2");
    let got = same(|tx| tx.select(&q), |tx| Ok(tx.all::<Product>()?.into_iter().filter(|p| p.shelf < Some(2)).collect()));
    assert_eq!(ids(&got), [2, 3, 4]);
    #[allow(deprecated)]
    let got = reading(|tx| tx.select(&query!(FROM Product WHERE shelf IS NULL OR discontinued))).0;
    assert_eq!(ids(&got), [2, 4, 6]);
}

#[test]
fn a_filter_with_a_limit_reads_pages_until_enough_pass() {
    let got = same(
        |tx| tx.select(&query!(FROM Product WHERE stock >= 1 AND NOT discontinued LIMIT 2)),
        |tx| Ok(tx.first_n_by(ProductIndex::stock, 1.., 100)?.into_iter().filter(|p| !p.discontinued).take(2).collect()),
    );
    assert_eq!(ids(&got), [5, 1]);
}

#[test]
fn a_sort_reads_then_orders() {
    let got = same(|tx| tx.select(&query!(FROM Product ORDER BY name)), |tx| {
        let mut all = tx.all::<Product>()?;
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    });
    assert_eq!(ids(&got), [6, 5, 4, 3, 2, 1]);
    let got = reading(|tx| tx.select(&query!(FROM Product WHERE stock IN (5, 12) ORDER BY price_pence DESC, id))).0;
    assert_eq!(ids(&got), [3, 1, 4]);
}

#[test]
fn a_projection_gives_values_tuples_or_a_struct_of_your_own() {
    #[derive(Debug, PartialEq)]
    struct PriceRow {
        name: String,
        price_pence: u64,
    }
    let (names, rows, priced) = reading(|tx| {
        Ok((
            tx.select(&query!(SELECT code FROM Product WHERE id <= 2))?,
            tx.select(&query!(SELECT id, stock FROM Product WHERE stock = 5))?,
            tx.select_one(&query!(SELECT name, price_pence INTO PriceRow FROM Product WHERE id = 5))?,
        ))
    })
    .0;
    assert_eq!(names, ["c1", "c2"]);
    assert_eq!(rows, [(1, 5), (4, 5)]);
    assert_eq!(priced, Some(PriceRow { name: "Product 5".into(), price_pence: 999 }));
}

#[test]
fn a_count_by_a_key_reads_no_rows() {
    let ann = Ref::of(&ann());
    assert_eq!(same(|tx| tx.select_count(&query!(FROM Order WHERE customer = {ann})), |tx| tx.count_by(OrderIndex::customer, &ann)), 3);
    assert_eq!(same(|tx| tx.select_count(&query!(FROM Product)), |tx| tx.count::<Product>()), 6);
    assert_eq!(same(|tx| tx.select_count(&query!(FROM Order WHERE day = 2 AND total_pence = 300)), |tx| tx.count_by(OrderIndex::day_total_pence, &(2, 300))), 1);
    // With a filter, the rows are read and counted.
    assert_eq!(reading(|tx| tx.select_count(&query!(FROM Product WHERE stock = 5).filter(|p| p.shelf.is_some()))).0, 1);
}

#[test]
fn a_query_is_kept_and_refined() {
    let q = query!(FROM Product WHERE stock <= 12 ORDER BY stock);
    assert_eq!(q.explain(), "index stock <= 12");
    let some = q.clone().filter(|p| !p.discontinued).limit(2);
    let (all, first_two) = reading(|tx| Ok((tx.select(&q)?, tx.select(&some)?))).0;
    assert_eq!(ids(&all), [2, 5, 1, 4, 3]);
    assert_eq!(ids(&first_two), [5, 1]);
    // An option of a reference, and a note that may be missing.
    #[allow(deprecated)]
    let noted = reading(|tx| tx.select(&query!(SELECT id FROM Order WHERE note IS NOT NULL AND note != "rush"))).0;
    assert_eq!(noted, [2]);
}

#[test]
fn after_pages_from_the_last_row_as_the_calls_it_stands_for_do() {
    let by_price = query!(FROM Product ORDER BY price_pence LIMIT 2);
    let first = reading(|tx| tx.select(&by_price)).0;
    assert_eq!(ids(&first), [6, 2]);
    let last = first[1].clone();
    let second = same(|tx| tx.select(&by_price.clone().after(&last)), |tx| tx.first_n_by(ProductIndex::price_pence.after(&last.price_pence, &last.id), .., 2));
    assert_eq!(ids(&second), [4, 1], "past the other product of the same price");
    // From the end, under one key of an index, by primary key.
    let ann = Ref::of(&ann());
    let newest = query!(FROM Order WHERE customer = {ann} ORDER BY id DESC LIMIT 1);
    let page = reading(|tx| tx.select(&newest)).0;
    let next = same(|tx| tx.select(&newest.clone().after(&page[0])), |tx| tx.last_n_by(OrderIndex::customer.only(&ann), ..4, 1));
    assert_eq!(next.iter().map(|o| o.id).collect::<Vec<_>>(), [3]);
    // The primary key, and the look-ups of an `IN`: those before the row are dropped.
    let two = reading(|tx| tx.get::<Product, _>(&2)).0.unwrap();
    #[allow(deprecated)]
    let got = same(|tx| tx.select(&query!(FROM Product LIMIT 2).after(&two)), |tx| tx.first_n::<Product>((std::ops::Bound::Excluded(2), std::ops::Bound::Unbounded), 2));
    assert_eq!(ids(&got), [3, 4]);
    let three = reading(|tx| tx.get::<Product, _>(&3)).0.unwrap();
    let got = same(|tx| tx.select(&query!(FROM Product WHERE id IN (5, 1, 3)).after(&three)), |tx| Ok(tx.get::<Product, _>(&5)?.into_iter().collect()));
    assert_eq!(ids(&got), [5]);
    // Sorted in memory: rows that sort alike are in primary-key order.
    #[allow(deprecated)]
    let by_flag = query!(FROM Product ORDER BY discontinued LIMIT 3);
    let first = reading(|tx| tx.select(&by_flag)).0;
    assert_eq!(ids(&first), [1, 3, 4]);
    let rest = reading(|tx| tx.select(&by_flag.clone().after(&first[2]))).0;
    assert_eq!(ids(&rest), [5, 2, 6]);
}

/// Every row of `q`, read `n` at a time with [`Query::after`].
fn paged(tx: &mut Tx, q: &Query<Product>, n: usize) -> Result<Vec<Product>, Error> {
    let mut out: Vec<Product> = Vec::new();
    loop {
        let next = match out.last() {
            Some(last) => q.clone().limit(n).after(last),
            None => q.clone().limit(n),
        };
        let page = tx.select(&next)?;
        if page.is_empty() {
            return Ok(out);
        }
        out.extend(page);
    }
}

fn names(rows: &[(Order, Customer)]) -> Vec<(u64, &str)> {
    rows.iter().map(|(o, c)| (o.id, c.name.as_str())).collect()
}

#[test]
fn a_join_along_a_reference_gets_the_row_it_names_as_follow_does() {
    let follow = |tx: &mut Tx, orders: Vec<Order>| -> Result<Vec<(Order, Customer)>, Error> {
        orders.into_iter().map(|o| {
            let c = tx.follow(&o.customer)?;
            Ok((o, c))
        }).collect()
    };
    let got = same(|tx| tx.select(&query!(FROM Order JOIN Customer WHERE Order.day = 2)), |tx| {
        let orders = tx.range_by(OrderIndex::day_total_pence.starting(&2), ..)?;
        follow(tx, orders)
    });
    assert_eq!(names(&got), [(3, "Ann"), (4, "Ann")]);
    // With `ON`, the same.
    let on = reading(|tx| tx.select(&query!(FROM Order JOIN Customer ON Order.customer = Customer.id WHERE Order.day = 2))).0;
    assert_eq!(on, got);
    let q = query!(FROM Order JOIN Customer WHERE Order.id >= 4);
    assert_eq!(q.explain(), "primary key >= 4; join Customer by its primary key on Order.customer = Customer.id");
}

#[test]
fn a_join_the_other_way_reads_the_index_of_references_as_all_by_does() {
    let got = same(|tx| tx.select(&query!(FROM Customer JOIN Order WHERE Customer.id = 1)), |tx| {
        let ann = tx.get::<Customer, _>(&1)?.unwrap();
        Ok(tx.all_by(OrderIndex::customer, &Ref::of(&ann))?.into_iter().map(|o| (ann.clone(), o)).collect::<Vec<_>>())
    });
    assert_eq!(got.iter().map(|(c, o)| (c.id, o.id)).collect::<Vec<_>>(), [(1, 1), (1, 3), (1, 4)]);
    // An optional reference: a `None` joins nothing.
    let got = same(|tx| tx.select(&query!(FROM Customer JOIN Delivery ON Customer.id = Delivery.signed_by WHERE Customer.id = 2)), |tx| {
        let bob = tx.get::<Customer, _>(&2)?.unwrap();
        Ok(tx.all_by(DeliveryIndex::signed_by, &Ref::of(&bob))?.into_iter().map(|d| (bob.clone(), d)).collect::<Vec<_>>())
    });
    assert_eq!(got.iter().map(|(_, d)| d.id).collect::<Vec<_>>(), [1]);
    let signed = reading(|tx| tx.select(&query!(SELECT Delivery.id, Customer.name FROM Delivery JOIN Customer ON Delivery.signed_by = Customer.id))).0;
    assert_eq!(signed, [(1, "Bob".to_string()), (3, "Ann".to_string())]);
}

#[test]
fn terms_on_joined_models_filter_joined_rows_and_three_models_make_triples() {
    #[derive(Debug, PartialEq)]
    struct Line {
        id: u64,
        name: String,
    }
    #[allow(deprecated)]
    let (bobs, lines, deliveries, counted) = reading(|tx| {
        Ok((
            tx.select(&query!(SELECT Order.id, Customer.name FROM Order JOIN Customer WHERE Customer.name = "Bob" ORDER BY Order.total_pence DESC))?,
            tx.select(&query!(SELECT Order.id, Customer.name INTO Line FROM Order JOIN Customer WHERE Order.total_pence > 400 AND Customer.id = 1))?,
            tx.select(&query!(FROM Delivery JOIN Order JOIN Customer ON Order.customer = Customer.id WHERE Delivery.id <= 2))?,
            tx.select_count(&query!(FROM Customer JOIN Order))?,
        ))
    })
    .0;
    assert_eq!(bobs, [(2, "Bob".to_string()), (5, "Bob".to_string())]);
    assert_eq!(lines, [Line { id: 1, name: "Ann".into() }, Line { id: 4, name: "Ann".into() }]);
    assert_eq!(deliveries.iter().map(|(d, o, c)| (d.id, o.id, c.id)).collect::<Vec<_>>(), [(1, 1, 1), (2, 2, 2)]);
    assert_eq!(counted, 5);
}

/// Every row of `q`, read `n` at a time with [`Query::after`], page by page.
fn pages<R: Clone + Send + Sync + 'static>(q: &Query<Customer, R>, n: usize) -> Vec<Vec<R>> {
    reading(|tx| {
        let mut out: Vec<Vec<R>> = Vec::new();
        loop {
            let next = match out.last().and_then(|p| p.last()) {
                Some(last) => q.clone().limit(n).after(last),
                None => q.clone().limit(n),
            };
            let page = tx.select(&next)?;
            if page.is_empty() {
                return Ok(out);
            }
            out.push(page);
        }
    })
    .0
}

#[test]
fn a_join_that_gives_several_rows_for_one_pages_through_them() {
    let ids = |pages: Vec<Vec<(Customer, Order)>>| pages.into_iter().map(|p| p.into_iter().map(|(c, o)| (c.id, o.id)).collect::<Vec<_>>()).collect::<Vec<_>>();
    assert_eq!(ids(pages(&query!(FROM Customer JOIN Order ORDER BY Customer.id), 2)), [vec![(1, 1), (1, 3)], vec![(1, 4), (2, 2)], vec![(2, 5)]]);
    assert_eq!(ids(pages(&query!(FROM Customer JOIN Order ORDER BY Customer.id DESC), 2)), [vec![(2, 2), (2, 5)], vec![(1, 1), (1, 3)], vec![(1, 4)]]);
    assert_eq!(ids(pages(&query!(FROM Customer JOIN Order ORDER BY Order.total_pence), 2)), [vec![(2, 5), (1, 3)], vec![(1, 1), (1, 4)], vec![(2, 2)]]);
    // A limit stops reading once enough joined rows pass.
    let two = reading(|tx| tx.select(&query!(FROM Customer JOIN Order WHERE Customer.id >= 1 LIMIT 2))).0;
    assert_eq!(two.iter().map(|(c, o)| (c.id, o.id)).collect::<Vec<_>>(), [(1, 1), (1, 3)]);
}

#[test]
fn a_watch_of_a_query_shows_rows_as_the_query_sees_them() {
    use haplak_db::{Event, Watch};
    fn drain(w: &mut Watch<Product>) -> Vec<(&'static str, u64)> {
        std::iter::from_fn(|| w.try_next())
            .map(|e| match e.unwrap() {
                Event::Inserted { new, .. } => ("insert", new.id),
                Event::Updated { new, .. } => ("update", new.id),
                Event::Deleted { old, .. } => ("delete", old.id),
                Event::Lagged => ("lagged", 0),
            })
            .collect()
    }
    let db = opened("query-watch");
    let mut low = db.watch_query(&query!(FROM Product WHERE stock <= 5 AND NOT discontinued)).unwrap();
    let mut picked = db.watch_query(&query!(FROM Product WHERE id IN (3, 7))).unwrap();
    db.write(|tx| {
        let mut change = |id: u64, f: fn(&mut Product)| -> Result<(), Error> {
            let mut p = tx.get::<Product, _>(&id)?.unwrap();
            f(&mut p);
            tx.update(p).map(|_| ())
        };
        change(1, |p| p.discontinued = true)?; // leaves `low`
        change(2, |p| p.stock = 1)?; // in its range, but discontinued before and after
        change(3, |p| p.stock = 2)?; // comes into `low`; stays in `picked`
        change(4, |p| p.price_pence = 1)?; // stays in `low`
        change(6, |p| p.stock = 41)?; // never in `low`'s range
        tx.insert(product(7, 100, 3, false, None)) // comes into both
    })
    .unwrap();
    assert_eq!(drain(&mut low), [("delete", 1), ("insert", 3), ("update", 4), ("insert", 7)]);
    assert_eq!(drain(&mut picked), [("update", 3), ("insert", 7)]);
    db.shutdown().unwrap();
}

/// A product with id from 100, for the property test.
fn arb_product(id: u64) -> impl Strategy<Value = Product> {
    (0..6u64, 0..5u32, any::<bool>(), prop::option::of(0..4u32)).prop_map(move |(price, stock, discontinued, shelf)| Product {
        id,
        code: format!("p{id}"),
        name: format!("n{}", (id * 7) % 5),
        price_pence: price * 100,
        stock,
        discontinued,
        shelf,
    })
}

fn arb_products() -> impl Strategy<Value = Vec<Product>> {
    (0..12usize).prop_flat_map(|n| (0..n as u64).map(|i| arb_product(100 + i)).collect::<Vec<_>>())
}

/// The property test's products only.
fn mine(tx: &mut Tx) -> Result<Vec<Product>, Error> {
    tx.range::<Product>(100..)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    #[test]
    fn random_queries_give_what_a_filter_and_sort_of_every_row_give(products in arb_products(), a in 0..5u32, b in 0..6u64, c in 0..6u64, n in 0..5usize, list in prop::collection::vec(0..5u32, 0..4)) {
        prop_db().write(|tx| {
            for p in mine(tx)? {
                tx.delete::<Product, _>(&p.id)?;
            }
            for p in &products {
                tx.insert(p.clone())?;
            }
            Ok(())
        }).unwrap();
        let (lo, hi) = (b.min(c) * 100, b.max(c) * 100);
        let sorted = |mut v: Vec<Product>, key: fn(&Product, &Product) -> std::cmp::Ordering| { v.sort_by(key); v };
        let all = sorted(products.clone(), |x, y| x.id.cmp(&y.id));
        let only = |keep: &dyn Fn(&Product) -> bool| all.iter().filter(|p| p.id >= 100 && keep(p)).cloned().collect::<Vec<_>>();
        let got = prop_db().read(Freshness::Local, |tx| {
            let mine = |v: Vec<Product>| v.into_iter().filter(|p| p.id >= 100).collect::<Vec<_>>();
            #[allow(deprecated)]
            Ok((
                mine(tx.select(&query!(FROM Product WHERE stock <= {a} AND NOT discontinued))?),
                mine(tx.select(&query!(FROM Product WHERE id >= 100 AND price_pence BETWEEN {lo} AND {hi} ORDER BY id DESC LIMIT {n}))?),
                mine(tx.select(&query!(FROM Product WHERE shelf >= {a} OR stock = {a}))?),
                mine(tx.select(&query!(FROM Product WHERE id >= 100 AND shelf < {a} LIMIT {n}))?),
                mine(tx.select(&query!(FROM Product WHERE stock IN {list} AND price_pence > {lo} ORDER BY price_pence DESC, id))?),
                tx.select(&query!(SELECT id FROM Product WHERE code LIKE "p10%" ORDER BY code))?,
                tx.select(&query!(SELECT id FROM Product WHERE id >= 100 AND stock > {a} ORDER BY id DESC LIMIT {n}))?,
                tx.select_count(&query!(FROM Product WHERE stock = {a}))? - tx.select_count(&query!(FROM Product WHERE stock = {a} AND id < 100))?,
                (
                    mine(paged(tx, &query!(FROM Product WHERE stock <= {a} AND NOT discontinued), n + 1)?),
                    paged(tx, &query!(FROM Product WHERE id >= 100 AND stock > {a} ORDER BY id DESC), n + 1)?,
                    mine(paged(tx, &query!(FROM Product WHERE stock IN {list} AND price_pence > {lo} ORDER BY price_pence DESC), n + 1)?),
                ),
            ))
        }).unwrap();
        let by_stock = sorted(only(&|p| p.stock <= a && !p.discontinued), |x, y| (x.stock, x.id).cmp(&(y.stock, y.id)));
        prop_assert_eq!(&got.0, &by_stock);
        let mut priced = only(&|p| (lo..=hi).contains(&p.price_pence));
        priced.reverse();
        priced.truncate(n);
        prop_assert_eq!(&got.1, &priced);
        prop_assert_eq!(&got.2, &only(&|p| p.shelf.as_ref() >= Some(&a) || p.stock == a));
        let mut shelved = only(&|p| p.shelf < Some(a));
        shelved.truncate(n);
        prop_assert_eq!(&got.3, &shelved);
        let listed = sorted(only(&|p| list.contains(&p.stock) && p.price_pence > lo), |x, y| y.price_pence.cmp(&x.price_pence).then(x.id.cmp(&y.id)));
        prop_assert_eq!(&got.4, &listed);
        let mut coded = only(&|p| p.code.starts_with("p10"));
        coded.sort_by(|x, y| x.code.cmp(&y.code));
        prop_assert_eq!(&got.5, &coded.iter().map(|p| p.id).collect::<Vec<_>>());
        let mut stocked: Vec<u64> = only(&|p| p.stock > a).iter().rev().map(|p| p.id).collect();
        stocked.truncate(n);
        prop_assert_eq!(&got.6, &stocked);
        prop_assert_eq!(got.7, only(&|p| p.stock == a).len());
        // Paged with `after`, `n + 1` at a time, they give every row once, in order (rows
        // that sort alike by primary key).
        prop_assert_eq!(&got.8.0, &by_stock);
        let mut down = only(&|p| p.stock > a);
        down.reverse();
        prop_assert_eq!(&got.8.1, &down);
        prop_assert_eq!(&got.8.2, &listed);

        // The console, given the values as literals, gives what `query!` gives.
        let (ii, ti) = (lo as i64, hi as i64);
        let want = prop_db().read(Freshness::Local, |tx| {
            #[allow(deprecated)]
            Ok((
                json_rows(&tx.select(&query!(FROM Product WHERE stock <= {a} AND NOT discontinued))?),
                json_rows(&tx.select(&query!(FROM Product WHERE price_pence BETWEEN {lo} AND {hi} ORDER BY id DESC LIMIT {n}))?),
                json_rows(&tx.select(&query!(FROM Product WHERE shelf >= {a} OR stock = {a}))?),
                json_rows(&tx.select(&query!(FROM Product WHERE shelf < {a} LIMIT {n}))?),
                json_rows(&tx.select(&query!(FROM Product WHERE stock IN {list} AND price_pence > {lo} ORDER BY price_pence DESC, id))?),
                json_rows(&tx.select(&query!(SELECT id, name FROM Product WHERE code LIKE "p10%" ORDER BY code))?),
                json_rows(&tx.select(&query!(SELECT id FROM Product WHERE stock > {a} ORDER BY id DESC LIMIT {n}))?),
                tx.select_count(&query!(FROM Product WHERE stock = {a}))?,
                json_rows(&tx.select(&query!(FROM Customer JOIN Order WHERE Order.total_pence BETWEEN {ii} AND {ti} ORDER BY Order.total_pence DESC LIMIT {n}))?),
                json_rows(&tx.select(&query!(FROM Order JOIN Customer WHERE Order.day <= {a} AND Customer.id != 2 LIMIT {n}))?),
            ))
        }).unwrap();
        let ask = |text: String| console_rows(prop_db(), &text);
        prop_assert_eq!(ask(format!("FROM Product WHERE stock <= {a} AND NOT discontinued")), want.0);
        prop_assert_eq!(ask(format!("FROM Product WHERE price_pence BETWEEN {lo} AND {hi} ORDER BY id DESC LIMIT {n}")), want.1);
        prop_assert_eq!(ask(format!("FROM Product WHERE shelf >= {a} OR stock = {a}")), want.2);
        prop_assert_eq!(ask(format!("FROM Product WHERE shelf < {a} LIMIT {n}")), want.3);
        if !list.is_empty() {
            let listed = list.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
            prop_assert_eq!(ask(format!("FROM Product WHERE stock IN ({listed}) AND price_pence > {lo} ORDER BY price_pence DESC, id")), want.4);
        }
        prop_assert_eq!(ask(r#"SELECT id, name FROM Product WHERE code LIKE "p10%" ORDER BY code"#.into()), want.5);
        prop_assert_eq!(ask(format!("SELECT id FROM Product WHERE stock > {a} ORDER BY id DESC LIMIT {n}")), want.6);
        prop_assert_eq!(ask(format!("SELECT COUNT(*) FROM Product WHERE stock = {a}")), vec![vec![serde_json::Value::from(want.7)]]);
        prop_assert_eq!(ask(format!("FROM Customer JOIN Order WHERE Order.total_pence BETWEEN {ii} AND {ti} ORDER BY Order.total_pence DESC LIMIT {n}")), want.8);
        prop_assert_eq!(ask(format!("FROM Order JOIN Customer WHERE Order.day <= {a} AND Customer.id != 2 LIMIT {n}")), want.9);

        // A `SELECT` of fields pages from its rows as whole rows do.
        let flat = |pages: Vec<Vec<(u64, u32)>>| pages.into_iter().flatten().filter(|(id, _)| *id >= 100).collect::<Vec<_>>();
        let by_index = flat(pages_in(prop_db(), &query!(SELECT id, stock FROM Product WHERE stock <= {a} AND NOT discontinued), n + 1));
        prop_assert_eq!(by_index, by_stock.iter().map(|p| (p.id, p.stock)).collect::<Vec<_>>());
        let in_memory = pages_in(prop_db(), &query!(SELECT id, price_pence FROM Product WHERE stock IN {list} AND price_pence > {lo} ORDER BY price_pence DESC, id), n + 1);
        let in_memory: Vec<(u64, u64)> = in_memory.into_iter().flatten().filter(|(id, _)| *id >= 100).collect();
        prop_assert_eq!(in_memory, listed.iter().map(|p| (p.id, p.price_pence)).collect::<Vec<_>>());
    }
}

/// The console's rows for `text` (each row's models, as JSON), on a snapshot of `db`.
fn console_rows(db: &Database, text: &str) -> Vec<Vec<serde_json::Value>> {
    let (models, snapshot) = (models(), db.snapshot().unwrap());
    Console::new(&models, &snapshot).select_rows(text).unwrap_or_else(|e| panic!("{e}"))
}

/// The console's text answer to a command line, on a snapshot of `db`.
fn console(db: &Database, line: &str) -> Result<String, String> {
    let (models, snapshot) = (models(), db.snapshot().unwrap());
    Console::new(&models, &snapshot).answer(&parse(line)?.ok_or("an empty line")?)
}

/// `query!`'s rows as the console gives them: a row's models (a joined row is a tuple, which
/// serde writes as a list), as JSON.
fn json_rows<T: Serialize>(rows: &[T]) -> Vec<Vec<serde_json::Value>> {
    rows.iter()
        .map(|r| match serde_json::to_value(r).unwrap() {
            serde_json::Value::Array(models) => models,
            one => vec![one],
        })
        .collect()
}

/// The console's `select` of a query gives `query!`'s rows, in its order, and its `explain`
/// is the query's plan.
macro_rules! console_agrees {
    ($($q:tt)*) => {{
        let text = stringify!($($q)*);
        #[allow(deprecated)]
        let q = query!($($q)*);
        let want = reading(|tx| tx.select(&q)).0;
        assert_eq!(console_rows(db(), text), json_rows(&want), "{text}");
        let explained = console(db(), &format!("explain {text}")).unwrap();
        assert_eq!(explained.lines().next(), Some(q.explain()), "{text}");
    }};
}

#[test]
fn the_consoles_select_gives_what_query_gives() {
    console_agrees!(FROM Product WHERE stock <= 5);
    console_agrees!(FROM Product WHERE stock > 5 AND stock < 40);
    console_agrees!(FROM Product WHERE price_pence BETWEEN 100 AND 300);
    console_agrees!(FROM Product WHERE id = 3);
    console_agrees!(FROM Product WHERE id >= 2 AND id < 5);
    console_agrees!(FROM Product WHERE id IN (4, 2, 4, 9));
    console_agrees!(FROM Product WHERE code = "c3");
    console_agrees!(FROM Product WHERE code LIKE "c%");
    console_agrees!(FROM Product ORDER BY price_pence DESC LIMIT 2);
    console_agrees!(FROM Order WHERE day = 2 AND total_pence >= 400);
    console_agrees!(FROM Order WHERE day = 1 AND total_pence = 1200);
    console_agrees!(FROM Order WHERE day = 2);
    console_agrees!(FROM Product WHERE shelf >= 2);
    console_agrees!(FROM Product WHERE shelf < 2);
    console_agrees!(FROM Product WHERE shelf IS NULL OR discontinued);
    console_agrees!(FROM Product WHERE stock >= 1 AND NOT discontinued LIMIT 2);
    console_agrees!(FROM Product ORDER BY name);
    console_agrees!(FROM Product WHERE stock IN (5, 12) ORDER BY price_pence DESC, id);
    console_agrees!(FROM Product ORDER BY discontinued LIMIT 3);
    console_agrees!(SELECT id FROM Order WHERE note IS NOT NULL AND note != "rush");
    console_agrees!(FROM Order JOIN Customer WHERE Order.day = 2);
    console_agrees!(FROM Order JOIN Customer ON Order.customer = Customer.id WHERE Order.day = 2);
    console_agrees!(FROM Customer JOIN Order WHERE Customer.id = 1);
    console_agrees!(FROM Customer JOIN Delivery ON Customer.id = Delivery.signed_by WHERE Customer.id = 2);
    console_agrees!(FROM Delivery JOIN Customer ON Delivery.signed_by = Customer.id);
    console_agrees!(FROM Order JOIN Customer WHERE Customer.name = "Bob" ORDER BY Order.total_pence DESC);
    console_agrees!(FROM Delivery JOIN Order JOIN Customer ON Order.customer = Customer.id WHERE Delivery.id <= 2);
    console_agrees!(FROM Customer JOIN Order ORDER BY Customer.id DESC LIMIT 3);
    console_agrees!(FROM Customer JOIN Order WHERE Order.total_pence > 400 LIMIT 2);
    // Groups.
    console_agrees!(SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer);
    console_agrees!(SELECT SUM(total_pence), customer FROM Order GROUP BY customer LIMIT 1);
    console_agrees!(SELECT customer FROM Order GROUP BY customer ORDER BY SUM(total_pence));
    console_agrees!(SELECT customer, COUNT(*) FROM Order GROUP BY customer ORDER BY COUNT(*) DESC, customer DESC LIMIT 1);
    console_agrees!(SELECT stock, COUNT(*) FROM Product WHERE stock IN (5, 0, 7) GROUP BY stock);
    console_agrees!(SELECT shelf, COUNT(*) FROM Product WHERE shelf < 3 GROUP BY shelf);
    console_agrees!(SELECT total_pence, COUNT(*) FROM Order WHERE day = 2 GROUP BY day, total_pence);
    console_agrees!(SELECT day, total_pence FROM Order GROUP BY day, total_pence ORDER BY total_pence DESC);
    // One value.
    macro_rules! value_agrees {
        ($($q:tt)*) => {{
            let text = stringify!($($q)*);
            #[allow(deprecated)]
            let q = query!($($q)*);
            let want = reading(|tx| tx.select_value(&q)).0;
            assert_eq!(console_rows(db(), text), vec![vec![serde_json::to_value(&want).unwrap()]], "{text}");
            let explained = console(db(), &format!("explain {text}")).unwrap();
            assert_eq!(explained.lines().next(), Some(q.explain()), "{text}");
        }};
    }
    value_agrees!(SELECT SUM(total_pence) FROM Order);
    value_agrees!(SELECT COUNT(*) FROM Product WHERE stock = 5);
    value_agrees!(SELECT COUNT(*) FROM Product WHERE stock IN (5, 12));
    value_agrees!(SELECT COUNT(*) FROM Order WHERE total_pence > 400);
    value_agrees!(SELECT MIN(stock) FROM Product);
    value_agrees!(SELECT MAX(stock) FROM Product WHERE stock IN (5, 12, 99));
    value_agrees!(SELECT MAX(price_pence) FROM Product WHERE price_pence < 500);
    value_agrees!(SELECT MIN(shelf) FROM Product);
    value_agrees!(SELECT MAX(id) FROM Product WHERE id < 4);
    value_agrees!(SELECT MIN(stock) FROM Product WHERE stock > 100);
    value_agrees!(SELECT COUNT(*) FROM Order JOIN Customer WHERE Customer.name = "Bob");
}

#[test]
fn the_consoles_select_shows_a_table_and_counts() {
    let ask = |line: &str| console(db(), line).unwrap_or_else(|e| panic!("{e}"));
    let priced = ask("SELECT code, price_pence FROM Product WHERE price_pence < 200");
    assert_eq!(priced, "code  price_pence\n----  -----------\nc6    80\nc2    120\nc4    120\n\n3 rows", "{priced}");
    let joined = ask("select FROM Order JOIN Customer WHERE Order.id = 2");
    assert!(joined.starts_with("Order.id  Order.customer  Order.day  Order.total_pence  Order.note  Customer.id  Customer.name"), "{joined}");
    assert!(joined.ends_with("1 row"), "{joined}");
    assert_eq!(ask("SELECT COUNT(*) FROM Order WHERE customer = 1"), "3 rows");
    assert_eq!(ask("SELECT COUNT(*) FROM Product WHERE stock = 5 LIMIT 1"), "1 row");
    assert_eq!(ask("select FROM Product WHERE id = 99"), "no rows");
    // Groups as a table, one value by itself.
    let spending = ask("SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer");
    assert_eq!(spending, "customer  COUNT(*)  SUM(total_pence)\n--------  --------  ----------------\n1         3         1700\n2         2         1250\n\n2 groups", "{spending}");
    assert_eq!(ask("SELECT stock FROM Product WHERE stock = 99 GROUP BY stock"), "no groups");
    assert_eq!(ask("SELECT SUM(total_pence) FROM Order WHERE customer = 1"), "1700");
    assert_eq!(ask("SELECT MIN(shelf) FROM Product"), "1");
    assert_eq!(ask("SELECT MIN(stock) FROM Product WHERE stock > 100"), "none");
    let sorted = ask("SELECT customer FROM Order GROUP BY customer ORDER BY SUM(total_pence) LIMIT 1");
    assert!(sorted.ends_with("1 group\n\nnote: this reads every group of index `customer` to sort them, then keeps 1. Allow it with `#[allow(deprecated)]`"), "{sorted}");
    let unkept = console(db(), "SELECT day, COUNT(*) FROM Order GROUP BY day").unwrap_err();
    assert!(unkept.ends_with("`GROUP BY day` needs an index on `day`, whose kept counts are the groups: add `#[index]` to it"), "{unkept}");
    // A query that reads every row says so.
    let full = ask("explain FROM Product WHERE shelf < 2");
    assert!(full.starts_with("every row; filter shelf < 2\n\nnote: "), "{full}");
    // An error is shown where it is.
    let wrong = console(db(), "SELECT nmae FROM Product").unwrap_err();
    assert_eq!(wrong, "SELECT nmae FROM Product\n       ^^^^ Product has no field `nmae`", "{wrong}");
    let ambiguous = console(db(), "select FROM Delivery JOIN Customer").unwrap_err();
    assert!(ambiguous.contains("references link Customer with this query, so say which, with `ON`"), "{ambiguous}");
    // A literal must be of its field's type.
    let typed = console(db(), "select FROM Product WHERE code = 3").unwrap_err();
    assert!(typed.contains("3 isn't a String"), "{typed}");
}

/// The queries the console's `rust` command is tested on: each one's module in
/// `query/generated.rs`, and the query.
const GENERATED: &[(&str, &str)] = &[
    ("stock_at_most", "FROM Product WHERE stock <= {low}"),
    ("by_id", "FROM Product WHERE id = 3"),
    ("id_range", "FROM Product WHERE id >= 2 AND id < 5"),
    ("ids_in", "FROM Product WHERE id IN (4, 2, 4, 9)"),
    ("ids_in_list", "FROM Product WHERE id IN {wanted}"),
    ("code_like", r#"FROM Product WHERE code LIKE "c%""#),
    ("by_code", "FROM Product WHERE code = {code}"),
    ("dearest_two", "FROM Product ORDER BY price_pence DESC LIMIT 2"),
    ("newest_of", "FROM Order WHERE customer = {ann} ORDER BY id DESC LIMIT 2"),
    ("day_from_total", "FROM Order WHERE day = 2 AND total_pence >= 400"),
    ("day_and_total", "FROM Order WHERE day = 1 AND total_pence = 1200"),
    ("shelved_from", "FROM Product WHERE shelf >= 2"),
    ("shelved_below", "FROM Product WHERE shelf < 2"),
    ("in_stock_two", "FROM Product WHERE stock >= 1 AND NOT discontinued LIMIT 2"),
    ("most_stocked_two", "FROM Product WHERE stock >= 1 AND NOT discontinued ORDER BY stock DESC LIMIT 2"),
    ("sorted", "FROM Product WHERE stock IN (5, 12) ORDER BY price_pence DESC, id"),
    ("priced", "SELECT name, price_pence FROM Product WHERE id = 5"),
    ("noted", r#"SELECT id FROM Order WHERE note IS NOT NULL AND note != "rush""#),
    ("big_orders_of", "FROM Order WHERE customer = {ann} AND total_pence > 100 LIMIT {n}"),
    ("orders_with_customers", "FROM Order JOIN Customer WHERE Order.day = 2"),
    ("customers_orders", "FROM Customer JOIN Order WHERE Customer.id = 1"),
    ("signed", "SELECT Delivery.id, Customer.name FROM Delivery JOIN Customer ON Delivery.signed_by = Customer.id"),
    ("deliveries", "FROM Delivery JOIN Order JOIN Customer ON Order.customer = Customer.id WHERE Delivery.id <= 2"),
    ("big_orders_two", "FROM Customer JOIN Order WHERE Order.total_pence > 400 LIMIT 2"),
    ("reviewed", "FROM Review JOIN Product ON Review.product = Product.id"),
    ("reviews_of", "FROM Product JOIN Review ON Product.id = Review.product WHERE Product.id = {id}"),
    ("spending", "SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer"),
    ("first_spender", "SELECT SUM(total_pence), customer FROM Order GROUP BY customer LIMIT {n}"),
    ("biggest_spender", "SELECT customer FROM Order GROUP BY customer ORDER BY SUM(total_pence) DESC LIMIT 1"),
    ("stock_groups", "SELECT stock, COUNT(*) FROM Product WHERE stock IN (5, 0, 7) GROUP BY stock"),
    ("low_stock_groups", "SELECT COUNT(*), stock FROM Product WHERE stock < {low} GROUP BY stock"),
    ("takings", "SELECT SUM(total_pence) FROM Order"),
    ("spent_by", "SELECT SUM(total_pence) FROM Order WHERE customer = {ann}"),
    ("spent_from", "SELECT SUM(total_pence) FROM Order WHERE customer >= {ann}"),
    ("orders_of", "SELECT COUNT(*) FROM Order WHERE customer = {ann}"),
    ("big_orders_counted", "SELECT COUNT(*) FROM Order WHERE total_pence > 400 LIMIT 2"),
    ("fewest_in_stock", "SELECT MIN(stock) FROM Product"),
    ("dearest_under", "SELECT MAX(price_pence) FROM Product WHERE price_pence < 500"),
    ("last_id", "SELECT MAX(id) FROM Product WHERE id < {id}"),
    ("bobs_orders", r#"SELECT COUNT(*) FROM Order JOIN Customer WHERE Customer.name = "Bob""#),
    ("stocked", "FROM Stocked WHERE id = {id}"),
    ("sold_out", "FROM Stocked WHERE stock <= 5 AND NOT discontinued AND available = 0"),
    ("cheapest_stocked", "FROM Stocked ORDER BY price_pence LIMIT 2"),
    ("cheapest_available", "SELECT name, available FROM Stocked WHERE available > 0 ORDER BY price_pence LIMIT {n}"),
    ("most_held", "SELECT id, held FROM Stocked WHERE stock >= 1 ORDER BY held DESC, id LIMIT 2"),
    ("stocked_counted", "SELECT COUNT(*) FROM Stocked WHERE stock <= 5"),
    ("sold_out_counted", "SELECT COUNT(*) FROM Stocked WHERE stock <= 5 AND available = 0"),
    ("line", "FROM BasketLine WHERE basket = {basket} AND product = {product}"),
    ("lines_of", "FROM BasketLine WHERE basket = {basket}"),
    ("lines_with_products", "SELECT Product.name, BasketLine.quantity FROM BasketLine JOIN Product WHERE BasketLine.basket = {basket}"),
    ("small_lines", "FROM BasketLine WHERE quantity < 5 LIMIT 2"),
    ("biggest_lines", "FROM BasketLine ORDER BY quantity DESC"),
    ("addressed", "FROM Order JOIN Address WHERE Order.day = 1"),
    ("address_of", "FROM Address WHERE order = {order}"),
];

/// The file of the console's `rust` for each query of [`GENERATED`].
fn generated_file() -> String {
    let mut file = String::from("//! What the data console's `rust` command writes for each query of `GENERATED` (in\n//! query.rs), compiled with the tests. Written by `the_consoles_rust_is_the_generated_file`,\n//! with UPDATE_GENERATED=1.\n\n#![allow(clippy::needless_borrow)]\n\nuse super::*;\n");
    for (name, q) in GENERATED {
        let code = console(db(), &format!("rust {q}")).unwrap_or_else(|e| panic!("{e}"));
        let code: Vec<String> = code.lines().map(|l| if l.is_empty() { String::new() } else { format!("    {l}") }).collect();
        file += &format!("\npub mod {name} {{\n    use super::*;\n{}\n}}\n", code.join("\n"));
    }
    file
}

#[test]
fn the_consoles_rust_names_the_crate_as_the_app_does() {
    let (models, snapshot) = (models(), db().snapshot().unwrap());
    let ask = parse("rust FROM Order WHERE customer = {who}").unwrap().unwrap();
    let plain = Console::new(&models, &snapshot).answer(&ask).unwrap();
    assert!(plain.starts_with("use haplak_db::{Error, Ref, Tx};"), "{plain}");
    let app = Console::new(&models, &snapshot).crate_path("haplak::db").answer(&ask).unwrap();
    assert!(app.starts_with("use haplak::db::{Error, Ref, Tx};"), "{app}");
    assert_eq!(app.replacen("haplak::db", "haplak_db", 1), plain, "and nothing else changes");
}

#[test]
fn the_consoles_rust_is_the_generated_file() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/query/generated.rs");
    let want = generated_file();
    if std::env::var_os("UPDATE_GENERATED").is_some() {
        std::fs::write(&path, &want).unwrap();
    }
    let have = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(have == want, "the console's `rust` writes other than tests/query/generated.rs holds: run with UPDATE_GENERATED=1, and read the diff\n{want}");
}

#[test]
fn the_consoles_rust_reads_as_query_does() {
    use generated::*;
    let (low, wanted, code, n) = (5u32, vec![5u64, 1], "c3", 2usize);
    let ann = Ref::of(&ann());
    same(|tx| tx.select(&query!(FROM Product WHERE stock <= {low})), |tx| stock_at_most::query(tx, low));
    same(|tx| tx.select(&query!(FROM Product WHERE id = 3)), by_id::query);
    same(|tx| tx.select(&query!(FROM Product WHERE id >= 2 AND id < 5)), id_range::query);
    same(|tx| tx.select(&query!(FROM Product WHERE id IN (4, 2, 4, 9))), ids_in::query);
    same(|tx| tx.select(&query!(FROM Product WHERE id IN {wanted})), |tx| ids_in_list::query(tx, &wanted));
    same(|tx| tx.select(&query!(FROM Product WHERE code LIKE "c%")), code_like::query);
    same(|tx| tx.select(&query!(FROM Product WHERE code = {code})), |tx| by_code::query(tx, code));
    same(|tx| tx.select(&query!(FROM Product ORDER BY price_pence DESC LIMIT 2)), dearest_two::query);
    same(|tx| tx.select(&query!(FROM Order WHERE customer = {ann} ORDER BY id DESC LIMIT 2)), |tx| newest_of::query(tx, &ann));
    same(|tx| tx.select(&query!(FROM Order WHERE day = 2 AND total_pence >= 400)), day_from_total::query);
    same(|tx| tx.select(&query!(FROM Order WHERE day = 1 AND total_pence = 1200)), day_and_total::query);
    same(|tx| tx.select(&query!(FROM Product WHERE shelf >= 2)), shelved_from::query);
    #[allow(deprecated)]
    same(|tx| tx.select(&query!(FROM Product WHERE shelf < 2)), shelved_below::query);
    same(|tx| tx.select(&query!(FROM Product WHERE stock >= 1 AND NOT discontinued LIMIT 2)), in_stock_two::query);
    same(|tx| tx.select(&query!(FROM Product WHERE stock >= 1 AND NOT discontinued ORDER BY stock DESC LIMIT 2)), most_stocked_two::query);
    same(|tx| tx.select(&query!(FROM Product WHERE stock IN (5, 12) ORDER BY price_pence DESC, id)), sorted::query);
    same(|tx| tx.select(&query!(SELECT name, price_pence FROM Product WHERE id = 5)), priced::query);
    #[allow(deprecated)]
    same(|tx| tx.select(&query!(SELECT id FROM Order WHERE note IS NOT NULL AND note != "rush")), noted::query);
    same(|tx| tx.select(&query!(FROM Order WHERE customer = {ann} AND total_pence > 100 LIMIT {n})), |tx| big_orders_of::query(tx, &ann, n));
    same(|tx| tx.select(&query!(FROM Order JOIN Customer WHERE Order.day = 2)), orders_with_customers::query);
    same(|tx| tx.select(&query!(FROM Customer JOIN Order WHERE Customer.id = 1)), customers_orders::query);
    #[allow(deprecated)]
    same(|tx| tx.select(&query!(SELECT Delivery.id, Customer.name FROM Delivery JOIN Customer ON Delivery.signed_by = Customer.id)), signed::query);
    same(|tx| tx.select(&query!(FROM Delivery JOIN Order JOIN Customer ON Order.customer = Customer.id WHERE Delivery.id <= 2)), deliveries::query);
    #[allow(deprecated)]
    same(|tx| tx.select(&query!(FROM Customer JOIN Order WHERE Order.total_pence > 400 LIMIT 2)), big_orders_two::query);
    #[allow(deprecated)]
    same(|tx| tx.select(&query!(FROM Review JOIN Product ON Review.product = Product.id)), reviewed::query);
    let id = 3u64;
    same(|tx| tx.select(&query!(FROM Product JOIN Review ON Product.id = Review.product WHERE Product.id = {id})), |tx| reviews_of::query(tx, id));
    // Queries that add up.
    same(|tx| tx.select(&query!(SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer)), spending::query);
    same(|tx| tx.select(&query!(SELECT SUM(total_pence), customer FROM Order GROUP BY customer LIMIT {n})), |tx| first_spender::query(tx, n));
    #[allow(deprecated)]
    same(|tx| tx.select(&query!(SELECT customer FROM Order GROUP BY customer ORDER BY SUM(total_pence) DESC LIMIT 1)), biggest_spender::query);
    same(|tx| tx.select(&query!(SELECT stock, COUNT(*) FROM Product WHERE stock IN (5, 0, 7) GROUP BY stock)), stock_groups::query);
    same(|tx| tx.select(&query!(SELECT COUNT(*), stock FROM Product WHERE stock < {low} GROUP BY stock)), |tx| low_stock_groups::query(tx, low));
    same(|tx| tx.select_value(&query!(SELECT SUM(total_pence) FROM Order)), takings::query);
    same(|tx| tx.select_value(&query!(SELECT SUM(total_pence) FROM Order WHERE customer = {ann})), |tx| spent_by::query(tx, &ann));
    same(|tx| tx.select_value(&query!(SELECT SUM(total_pence) FROM Order WHERE customer >= {ann})), |tx| spent_from::query(tx, &ann));
    same(|tx| tx.select_value(&query!(SELECT COUNT(*) FROM Order WHERE customer = {ann})), |tx| orders_of::query(tx, &ann));
    #[allow(deprecated)]
    same(|tx| tx.select_value(&query!(SELECT COUNT(*) FROM Order WHERE total_pence > 400 LIMIT 2)), big_orders_counted::query);
    same(|tx| tx.select_value(&query!(SELECT MIN(stock) FROM Product)), fewest_in_stock::query);
    same(|tx| tx.select_value(&query!(SELECT MAX(price_pence) FROM Product WHERE price_pence < 500)), dearest_under::query);
    same(|tx| tx.select_value(&query!(SELECT MAX(id) FROM Product WHERE id < {id})), |tx| last_id::query(tx, id));
    #[allow(deprecated)]
    same(|tx| tx.select_value(&query!(SELECT COUNT(*) FROM Order JOIN Customer WHERE Customer.name = "Bob")), bobs_orders::query);
}

/// Every row of `q`, `n` at a time, each page after the last row of the one before.
fn pages_of<M: haplak_db::Model, R: Clone + Send + Sync + 'static, O: Clone, P: haplak_db::__query::Pages>(q: &Query<M, R, O, P>, n: usize) -> Vec<Vec<O>> {
    pages_in(db(), q, n)
}

fn pages_in<M: haplak_db::Model, R: Clone + Send + Sync + 'static, O: Clone, P: haplak_db::__query::Pages>(db: &Database, q: &Query<M, R, O, P>, n: usize) -> Vec<Vec<O>> {
    db.read(Freshness::Local, |tx| {
        let mut out: Vec<Vec<O>> = Vec::new();
        loop {
            let next = match out.last().and_then(|p| p.last()) {
                Some(last) => q.clone().limit(n).after(last),
                None => q.clone().limit(n),
            };
            let page = tx.select(&next)?;
            if page.is_empty() {
                return Ok(out);
            }
            out.push(page);
        }
    })
    .unwrap()
}

#[test]
fn a_query_that_selects_fields_pages_from_them() {
    // Read by an index: from the row's key in it, and its primary key, as `Index::after` reads.
    let by_price = query!(SELECT id, price_pence FROM Product ORDER BY price_pence LIMIT 2);
    let first = reading(|tx| tx.select(&by_price)).0;
    assert_eq!(first, [(6, 80), (2, 120)]);
    let second = same(|tx| tx.select(&by_price.clone().after(&first[1])), |tx| {
        Ok(tx.first_n_by(ProductIndex::price_pence.after(&120u64, &2u64), .., 2)?.into_iter().map(|p| (p.id, p.price_pence)).collect())
    });
    assert_eq!(second, [(4, 120), (1, 300)], "past the other product of the same price");
    // One field, the primary key.
    assert_eq!(pages_of(&query!(SELECT id FROM Product WHERE id >= 2), 2), [vec![2, 3], vec![4, 5], vec![6]]);
    // Sorted in memory, into a struct of the app's own.
    #[derive(Clone, Debug, PartialEq)]
    struct Named {
        id: u64,
        name: String,
    }
    #[allow(deprecated)]
    let by_name = query!(SELECT id, name INTO Named FROM Product ORDER BY name DESC);
    let ids: Vec<Vec<u64>> = pages_of(&by_name, 4).into_iter().map(|p| p.into_iter().map(|n| n.id).collect()).collect();
    assert_eq!(ids, [vec![1, 2, 3, 4], vec![5, 6]]);
    // An optional index: its key is the `Option`'s inside.
    let shelved = pages_of(&query!(SELECT shelf, id FROM Product WHERE shelf >= 1), 1);
    assert_eq!(shelved, [vec![(Some(1), 3)], vec![(Some(2), 1)], vec![(Some(2), 6)], vec![(Some(3), 5)]]);
    // Joined rows, by every model's primary key.
    #[allow(deprecated)]
    let joined = query!(SELECT Order.id, Customer.id FROM Customer JOIN Order);
    assert_eq!(pages_of(&joined, 2), [vec![(1, 1), (3, 1)], vec![(4, 1), (2, 2)], vec![(5, 2)]]);
    let sorted = query!(SELECT Customer.id, Order.id, Order.total_pence FROM Customer JOIN Order ORDER BY Order.total_pence DESC);
    assert_eq!(pages_of(&sorted, 2), [vec![(2, 2, 1200), (1, 4, 900)], vec![(1, 1, 500), (1, 3, 300)], vec![(2, 5, 50)]]);
}

#[test]
fn a_join_with_on_follows_an_id_as_it_follows_a_ref() {
    // To the row it names, as `tx.follow` reads it; one whose row is gone joins nothing.
    let got = same(|tx| tx.select(&query!(FROM Review JOIN Product ON Review.product = Product.id)), |tx| {
        let mut out = Vec::new();
        for r in tx.all::<Review>()? {
            if let Some(p) = tx.follow(&r.product)? {
                out.push((r, p));
            }
        }
        Ok(out)
    });
    assert_eq!(got.iter().map(|(r, p)| (r.id, p.id)).collect::<Vec<_>>(), [(1, 3), (2, 3), (4, 1)]);
    // An optional one: `None` joins nothing.
    let by = same(|tx| tx.select(&query!(SELECT Review.id, Customer.name FROM Review JOIN Customer ON Review.by = Customer.id WHERE Review.id >= 2)), |tx| {
        let mut out = Vec::new();
        for r in tx.range::<Review>(2..)? {
            if let Some(by) = &r.by
                && let Some(c) = tx.follow(by)?
            {
                out.push((r.id, c.name));
            }
        }
        Ok(out)
    });
    assert_eq!(by, [(3, "Bob".to_string()), (4, "Bob".to_string())]);
    // The other way, by the index of `Id`s, as `all_by` reads it.
    let reviewed = same(|tx| tx.select(&query!(FROM Product JOIN Review ON Product.id = Review.product WHERE Product.id = 3)), |tx| {
        let p = tx.get::<Product, _>(&3)?.unwrap();
        Ok(tx.all_by(ReviewIndex::product, &Id::of(&p))?.into_iter().map(|r| (p.clone(), r)).collect::<Vec<_>>())
    });
    assert_eq!(reviewed.iter().map(|(_, r)| r.id).collect::<Vec<_>>(), [1, 2]);
    // The console joins them too, and leaving out `ON` follows only a `Ref`.
    console_agrees!(FROM Review JOIN Product ON Review.product = Product.id);
    console_agrees!(FROM Product JOIN Review ON Product.id = Review.product WHERE Product.id = 3);
    let unlinked = console(db(), "select FROM Review JOIN Product").unwrap_err();
    assert!(unlinked.contains("no reference links Product with Review"), "{unlinked}");
}

#[test]
fn a_ref_field_compares_with_an_id_and_an_id_field_with_a_ref() {
    // As `OrderIndex::customer.only(&id)` takes an `Id`: both hold the row's key.
    let ann: Id<Customer> = Id::new(1);
    let got = same(|tx| tx.select(&query!(FROM Order WHERE customer = {ann} ORDER BY id DESC LIMIT 2)), |tx| tx.last_n_by(OrderIndex::customer.only(&ann), .., 2));
    assert!(!got.is_empty());
    let teapot = same(|tx| tx.get::<Product, _>(&3), |tx| tx.get::<Product, _>(&3)).unwrap();
    let as_ref = Ref::of(&teapot);
    let reviews = same(|tx| tx.select(&query!(FROM Review WHERE product = {as_ref})), |tx| tx.all_by(ReviewIndex::product, as_ref.id()));
    assert_eq!(reviews.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 2]);
}

#[test]
fn a_grouped_query_reads_the_kept_counts_and_sums_as_count_each_and_sum_each_do() {
    let (ann, bob) = (Ref::of(&ann()), Ref::of(&bob()));
    let merged = |tx: &mut Tx, limit: usize| -> Result<Vec<(Ref<Customer>, usize, i128)>, Error> {
        let groups = tx.count_each(OrderIndex::customer, .., limit)?;
        let Some((last, _)) = groups.last() else { return Ok(Vec::new()) };
        let sums = if limit == usize::MAX { tx.sum_each(OrderSum::total_pence_by_customer, .., usize::MAX)? } else { tx.sum_each(OrderSum::total_pence_by_customer, ..=*last, usize::MAX)? };
        Ok(groups.into_iter().map(|(c, n)| (c, n, sums.iter().find(|(s, _)| *s == c).map_or(0, |(_, t)| *t))).collect())
    };
    let got = same(|tx| tx.select(&query!(SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer)), |tx| merged(tx, usize::MAX));
    assert_eq!(got, [(ann, 3, 1700), (bob, 2, 1250)]);
    // With a limit, the sums of only the groups counted.
    let got = same(|tx| tx.select(&query!(SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer LIMIT 1)), |tx| merged(tx, 1));
    assert_eq!(got, [(ann, 3, 1700)]);
    // Items in any order; one item is the value itself.
    let got = same(|tx| tx.select(&query!(SELECT SUM(total_pence), customer FROM Order GROUP BY customer)), |tx| Ok(merged(tx, usize::MAX)?.into_iter().map(|(c, _, t)| (t, c)).collect()));
    assert_eq!(got, [(1700, ann), (1250, bob)]);
    let counts = same(|tx| tx.select(&query!(SELECT COUNT(*) FROM Order GROUP BY customer)), |tx| Ok(tx.count_each(OrderIndex::customer, .., usize::MAX)?.into_iter().map(|(_, n)| n).collect()));
    assert_eq!(counts, [3, 2]);
    // An `IN` reads one group of each key, in key order.
    let got = same(|tx| tx.select(&query!(SELECT stock, COUNT(*) FROM Product WHERE stock IN (5, 0, 7) GROUP BY stock)), |tx| {
        let mut out = tx.count_each(ProductIndex::stock, 0..=0, usize::MAX)?;
        out.extend(tx.count_each(ProductIndex::stock, 5..=5, usize::MAX)?);
        out.extend(tx.count_each(ProductIndex::stock, 7..=7, usize::MAX)?);
        Ok(out)
    });
    assert_eq!(got, [(0, 1), (5, 2)]);
    let low = 5;
    same(|tx| tx.select(&query!(SELECT stock, COUNT(*) FROM Product WHERE stock < {low} GROUP BY stock)), |tx| tx.count_each(ProductIndex::stock, ..5, usize::MAX));
    // Two fields: an index on both; the `WHERE` fixes the first.
    let got = reading(|tx| tx.select(&query!(SELECT total_pence, COUNT(*) FROM Order WHERE day = 2 GROUP BY day, total_pence))).0;
    assert_eq!(got, [(300, 1), (900, 1)]);
}

#[test]
fn sorted_groups_read_every_group_and_page_after_the_last() {
    let (ann, bob) = (Ref::of(&ann()), Ref::of(&bob()));
    #[allow(deprecated)]
    let fewest = query!(SELECT customer, COUNT(*) FROM Order GROUP BY customer ORDER BY COUNT(*) LIMIT 1);
    let got = same(|tx| tx.select(&fewest), |tx| {
        let mut groups = tx.count_each(OrderIndex::customer, .., usize::MAX)?;
        groups.sort_by_key(|(_, n)| *n);
        groups.truncate(1);
        Ok(groups)
    });
    assert_eq!(got, [(bob, 2)]);
    assert_eq!(fewest.explain(), "groups of index customer (all), counted; sort by COUNT(*); limit 1");
    // Paged: in key order, the reading starts after the last group.
    let by_key = query!(SELECT customer, SUM(total_pence) FROM Order GROUP BY customer LIMIT 1);
    let first = reading(|tx| tx.select(&by_key)).0;
    assert_eq!(first, [(ann, 1700)]);
    let next = by_key.clone().after(&first[0]);
    let got = same(|tx| tx.select(&next), |tx| {
        let groups = tx.count_each(OrderIndex::customer, (std::ops::Bound::Excluded(ann), std::ops::Bound::Unbounded), 1)?;
        let sums = tx.sum_each(OrderSum::total_pence_by_customer, (std::ops::Bound::Excluded(ann), std::ops::Bound::Included(bob)), usize::MAX)?;
        Ok(groups.into_iter().map(|(c, _)| (c, sums[0].1)).collect::<Vec<_>>())
    });
    assert_eq!(got, [(bob, 1250)]);
    assert!(reading(|tx| tx.select(&next.clone().after(&got[0]))).0.is_empty());
    // Sorted in memory: those after the last, in the query's order.
    let most = query!(SELECT customer, SUM(total_pence) FROM Order GROUP BY customer ORDER BY SUM(total_pence) DESC);
    let all = reading(|tx| tx.select(&most)).0;
    assert_eq!(all, [(ann, 1700), (bob, 1250)]);
    assert_eq!(reading(|tx| tx.select(&most.clone().after(&all[0]))).0, [(bob, 1250)]);
}

#[test]
fn one_value_reads_what_its_method_reads() {
    let ann = Ref::of(&ann());
    let me = ann;
    assert_eq!(same(|tx| tx.select_value(&query!(SELECT SUM(total_pence) FROM Order)), |tx| tx.sum(OrderSum::total_pence)), 2950);
    assert_eq!(same(|tx| tx.select_value(&query!(SELECT SUM(total_pence) FROM Order WHERE customer = {me})), |tx| tx.sum_by(OrderSum::total_pence_by_customer, &ann)), 1700);
    // A range of groups, added up.
    let got = same(|tx| tx.select_value(&query!(SELECT SUM(total_pence) FROM Order WHERE customer >= {me})), |tx| Ok(tx.sum_each(OrderSum::total_pence_by_customer, ann.., usize::MAX)?.into_iter().map(|(_, t)| t).sum::<i128>()));
    assert_eq!(got, 2950);
    assert_eq!(same(|tx| tx.select_value(&query!(SELECT COUNT(*) FROM Order WHERE customer = {me})), |tx| tx.count_by(OrderIndex::customer, &ann)), 3);
    assert_eq!(same(|tx| tx.select_value(&query!(SELECT COUNT(*) FROM Product)), |tx| tx.count::<Product>()), 6);
    assert_eq!(same(|tx| tx.select_value(&query!(SELECT MIN(stock) FROM Product)), |tx| tx.min_by(ProductIndex::stock, ..)), Some(0));
    assert_eq!(same(|tx| tx.select_value(&query!(SELECT MAX(price_pence) FROM Product WHERE price_pence < 500)), |tx| tx.max_by(ProductIndex::price_pence, ..500)), Some(450));
    assert_eq!(same(|tx| tx.select_value(&query!(SELECT MAX(shelf) FROM Product)), |tx| tx.max_by(ProductIndex::shelf, ..)), Some(3));
    assert_eq!(same(|tx| tx.select_value(&query!(SELECT MAX(id) FROM Product)), |tx| Ok(tx.last_n::<Product>(.., 1)?.pop().map(|p| p.id))), Some(6));
    assert_eq!(same(|tx| tx.select_value(&query!(SELECT MIN(stock) FROM Product WHERE stock > 100)), |tx| tx.min_by(ProductIndex::stock, (std::ops::Bound::Excluded(100), std::ops::Bound::Unbounded))), None);
    let q = query!(SELECT SUM(total_pence) FROM Order WHERE customer = {me});
    assert_eq!(q.explain(), "sum total_pence_by_customer, over index customer = {me}");
    // `COUNT(*)` alone counts joined rows too, as `select_count` does.
    #[allow(deprecated)]
    let bobs = same(|tx| tx.select_value(&query!(SELECT COUNT(*) FROM Order JOIN Customer WHERE Customer.name = "Bob")), |tx| tx.select_count(&query!(FROM Order JOIN Customer WHERE Customer.name = "Bob")));
    assert_eq!(bobs, 2);
}


#[test]
fn a_view_is_queried_by_its_models_keys_and_its_own_fields() {
    let id = 1u64;
    let one = same(|tx| tx.select_one(&query!(FROM Stocked WHERE id = {id})), |tx| tx.get::<Stocked, _>(&1u64));
    assert_eq!(one.map(|s| (s.held, s.available, s.name.clone())), Some((2, 3, "Product 9".into())));
    same(|tx| tx.select(&query!(FROM Stocked)), |tx| tx.range::<Stocked>(..));
    // A page reads its rows, and their totals: no more.
    let page = same(|tx| tx.select(&query!(FROM Stocked ORDER BY price_pence LIMIT 2)), |tx| {
        let rows = tx.first_n_by(ProductIndex::price_pence, .., 2)?;
        tx.view_each::<Stocked>(rows)
    });
    assert_eq!(page.iter().map(|s| (s.id, s.available)).collect::<Vec<_>>(), [(6, 40), (2, 0)]);
    // The model's terms are tested first, so no total is read for a row they leave out.
    let out = same(|tx| tx.select(&query!(SELECT id FROM Stocked WHERE stock <= 5 AND NOT discontinued AND available = 0)), |tx| {
        let rows = tx.range_by(ProductIndex::stock, ..=5)?;
        let views = tx.view_each::<Stocked>(rows.into_iter().filter(|p| !p.discontinued))?;
        Ok(views.into_iter().filter(|s| s.available == 0).map(|s| s.id).collect())
    });
    assert_eq!(out, [5, 4]);
    // A count that asks for none of the view's own fields reads no totals.
    same(|tx| tx.select_value(&query!(SELECT COUNT(*) FROM Stocked)), |tx| tx.count::<Product>());
    // A field is given away whole, a String too; and the next page goes on from the last.
    #[allow(deprecated)]
    let q = query!(SELECT id, name, price_pence, held FROM Stocked WHERE held > 0 ORDER BY price_pence LIMIT 2);
    let (first, _) = reading(|tx| tx.select(&q));
    assert_eq!(first, [(4, "Product 6".into(), 120, 5), (1, "Product 9".into(), 300, 2)]);
    let (rest, _) = reading(|tx| tx.select(&q.clone().after(&first[1])));
    assert_eq!(rest, [(5, "Product 5".into(), 999, 1)]);
}

#[test]
fn a_view_needs_only_itself_in_scope_to_be_queried() {
    let (ids, _) = reading(|tx| {
        use elsewhere::Wanted;
        #[allow(deprecated)]
        let q = query!(SELECT id FROM Wanted WHERE wanted ORDER BY id);
        tx.select(&q)
    });
    assert_eq!(ids, [1, 4, 5]);
}

#[test]
fn a_key_of_several_fields_is_queried_by_all_of_it_or_its_first() {
    let (ann, one) = (Id::<Basket>::new("ann".to_string()), Id::<Product>::new(1));
    let line = same(|tx| tx.select_one(&query!(FROM BasketLine WHERE basket = {ann} AND product = {one})), |tx| tx.get::<BasketLine, _>(&(ann.clone(), one)));
    assert_eq!(line.map(|l| l.quantity), Some(2));
    let (lines, reads) = reading(|tx| tx.select(&query!(SELECT product, quantity FROM BasketLine WHERE basket = {ann})));
    assert_eq!(lines.iter().map(|(p, q)| (*p.key(), *q)).collect::<Vec<_>>(), [(1, 2), (5, 1)], "ann's, and none of bob's");
    // Recorded as `belonging_to` records them: these rows, and that there are no more.
    assert!(!reads.iter().any(|r| matches!(r, Read::Scan { .. })), "{reads:?}");
    assert_eq!(reads.len(), 3, "{reads:?}");
    // From a product on, and in a list of them.
    let (from, _) = reading(|tx| tx.select(&query!(FROM BasketLine WHERE basket = {ann} AND product > {one})));
    assert_eq!(from.iter().map(|l| *l.product.key()).collect::<Vec<_>>(), [5]);
    let some = vec![Id::<Product>::new(5), Id::new(4), Id::new(1)];
    let (listed, _) = reading(|tx| tx.select(&query!(FROM BasketLine WHERE basket = {ann} AND product IN {some})));
    assert_eq!(listed.iter().map(|l| *l.product.key()).collect::<Vec<_>>(), [1, 5]);
    let baskets = vec![Id::<Basket>::new("bob".to_string()), ann.clone()];
    let (both, _) = reading(|tx| tx.select(&query!(FROM BasketLine WHERE basket IN {baskets})));
    assert_eq!(both.len(), 3);
    // A page goes on from a row's whole key.
    let q = query!(SELECT basket, product, quantity FROM BasketLine LIMIT 1);
    let (first, _) = reading(|tx| tx.select(&q));
    let (second, _) = reading(|tx| tx.select(&q.clone().after(&first[0])));
    assert_eq!((first[0].2, second[0].2), (2, 1));
    let (whole, _) = reading(|tx| tx.select(&query!(FROM BasketLine LIMIT 1).after(&line_of(&second[0]))));
    assert_eq!(whole[0].quantity, 5);
}

fn line_of((basket, product, quantity): &(Ref<Basket>, Ref<Product>, u32)) -> BasketLine {
    BasketLine { basket: basket.clone(), product: *product, quantity: *quantity }
}

#[test]
fn a_table_keyed_by_another_joins_it_either_way() {
    let (from_order, _) = reading(|tx| tx.select(&query!(SELECT Order.id, Address.town FROM Order JOIN Address)));
    assert_eq!(from_order, [(1, "York".to_string()), (4, "Leeds".to_string())]);
    let (from_address, _) = reading(|tx| tx.select(&query!(SELECT Order.id, Address.town FROM Address JOIN Order)));
    assert_eq!(from_address, from_order);
    let order = Id::<Order>::new(4);
    same(|tx| tx.select_one(&query!(FROM Address WHERE order = {order})), |tx| tx.get::<Address, _>(&order));
}

#[test]
fn the_console_answers_as_query_does_of_views_and_keys_of_several_fields() {
    // A view's row, as the console has it: its model's fields, then its own.
    let flat = |s: &Stocked| {
        let mut row = serde_json::to_value(&s.product).unwrap();
        row.as_object_mut().unwrap().extend([("held".to_string(), s.held.into()), ("available".to_string(), s.available.into())]);
        vec![row]
    };
    let views = |q: Vec<Stocked>| q.iter().map(flat).collect::<Vec<_>>();
    assert_eq!(console_rows(db(), "FROM Stocked"), views(reading(|tx| tx.select(&query!(FROM Stocked))).0));
    assert_eq!(console_rows(db(), "FROM Stocked WHERE stock <= 5 AND available = 0"), views(reading(|tx| tx.select(&query!(FROM Stocked WHERE stock <= 5 AND available = 0))).0));
    assert_eq!(console_rows(db(), "SELECT COUNT(*) FROM Stocked WHERE held > 0"), [[3]]);
    assert_eq!(console_rows(db(), r#"SELECT product, quantity FROM BasketLine WHERE basket = "ann""#), [[1, 2], [5, 1]]);
    assert_eq!(console_rows(db(), r#"SELECT quantity FROM BasketLine WHERE basket = "ann" AND product = 5"#), [[1]]);
    assert_eq!(console_rows(db(), r#"SELECT quantity FROM BasketLine WHERE basket = "ann" AND product IN (5, 1)"#), [[2], [1]]);
    assert_eq!(console_rows(db(), "SELECT Order.id, Address.town FROM Order JOIN Address"), [[serde_json::json!(1), "York".into()], [4.into(), "Leeds".into()]]);
    // Its other commands know a view too.
    let tables = console(db(), "tables").unwrap();
    assert!(tables.lines().any(|l| l.starts_with("Stocked") && l.ends_with("a view of Product")), "{tables}");
    let get = console(db(), "get Stocked 1").unwrap();
    assert!(get.contains("held") && get.lines().any(|l| l.starts_with("available") && l.ends_with('3')), "{get}");
    let described = console(db(), "describe Stocked").unwrap();
    assert!(described.contains("Stocked (a view of Product)") && described.contains("the total of BasketLine's quantity") && described.contains("worked out"), "{described}");
    let refused = console(db(), "select SUM(held) FROM Stocked").unwrap_err();
    assert!(refused.contains("not added up or grouped: use Product"), "{refused}");
}

#[test]
fn the_consoles_rust_reads_views_and_keys_of_several_fields() {
    use generated::*;
    let (id, n) = (1u64, 2usize);
    same(|tx| tx.select(&query!(FROM Stocked WHERE id = {id})), |tx| stocked::query(tx, id));
    same(|tx| tx.select(&query!(FROM Stocked WHERE stock <= 5 AND NOT discontinued AND available = 0)), sold_out::query);
    same(|tx| tx.select(&query!(FROM Stocked ORDER BY price_pence LIMIT 2)), cheapest_stocked::query);
    #[allow(deprecated)]
    same(|tx| tx.select(&query!(SELECT name, available FROM Stocked WHERE available > 0 ORDER BY price_pence LIMIT {n})), |tx| cheapest_available::query(tx, n));
    same(|tx| tx.select(&query!(SELECT id, held FROM Stocked WHERE stock >= 1 ORDER BY held DESC, id LIMIT 2)), most_held::query);
    same(|tx| tx.select_value(&query!(SELECT COUNT(*) FROM Stocked WHERE stock <= 5)), stocked_counted::query);
    same(|tx| tx.select_value(&query!(SELECT COUNT(*) FROM Stocked WHERE stock <= 5 AND available = 0)), sold_out_counted::query);
    let (ann, one) = (Id::<Basket>::new("ann".to_string()), Id::<Product>::new(1));
    same(|tx| tx.select(&query!(FROM BasketLine WHERE basket = {ann} AND product = {one})), |tx| line::query(tx, &ann, &one));
    let basket = reading(|tx| Ok(Ref::of(&tx.get::<Basket, _>("ann")?.unwrap()))).0;
    // By the index, not the primary key: the same rows, if not the same reads.
    let lines = reading(|tx| tx.select(&query!(FROM BasketLine WHERE basket = {ann}))).0;
    assert_eq!(reading(|tx| lines_of::query(tx, &basket)).0, lines);
    let named = reading(|tx| tx.select(&query!(SELECT Product.name, BasketLine.quantity FROM BasketLine JOIN Product WHERE BasketLine.basket = {ann}))).0;
    assert_eq!(reading(|tx| lines_with_products::query(tx, &basket)).0, named);
    #[allow(deprecated)]
    same(|tx| tx.select(&query!(FROM BasketLine WHERE quantity < 5 LIMIT 2)), small_lines::query);
    same(|tx| tx.select(&query!(FROM BasketLine ORDER BY quantity DESC)), biggest_lines::query);
    same(|tx| tx.select(&query!(FROM Order JOIN Address WHERE Order.day = 1)), addressed::query);
    let order = Id::<Order>::new(4);
    same(|tx| tx.select(&query!(FROM Address WHERE order = {order})), |tx| address_of::query(tx, &order));
}
