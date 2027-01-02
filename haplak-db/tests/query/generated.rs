//! What the data console's `rust` command writes for each query of `GENERATED` (in
//! query.rs), compiled with the tests. Written by `the_consoles_rust_is_the_generated_file`,
//! with UPDATE_GENERATED=1.

#![allow(clippy::needless_borrow)]

use super::*;

pub mod stock_at_most {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE stock <= {low}
    /// Reads: index stock <= {low}.
    pub fn query(tx: &mut Tx<'_>, low: u32) -> Result<Vec<Product>, Error> {
        let out: Vec<Product> = tx.range_by(ProductIndex::stock, ..=low)?;
        Ok(out)
    }
}

pub mod by_id {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE id = 3
    /// Reads: primary key = 3.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let out: Vec<Product> = tx.get::<Product, _>(&3u64)?.into_iter().collect();
        Ok(out)
    }
}

pub mod id_range {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE id >= 2 AND id < 5
    /// Reads: primary key >= 2 AND < 5.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let out: Vec<Product> = tx.range::<Product>(2u64..5u64)?;
        Ok(out)
    }
}

pub mod ids_in {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE id IN (4, 2, 4, 9)
    /// Reads: look up primary key IN (4, 2, 9).
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let mut out: Vec<Product> = Vec::new();
        for k in [2u64, 4u64, 9u64] {
            if let Some(product) = tx.get::<Product, _>(&k)? {
                out.push(product);
            }
        }
        Ok(out)
    }
}

pub mod ids_in_list {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE id IN {wanted}
    /// Reads: look up primary key IN ({wanted}).
    pub fn query(tx: &mut Tx<'_>, wanted: &[u64]) -> Result<Vec<Product>, Error> {
        let mut out: Vec<Product> = Vec::new();
        let mut keys: Vec<u64> = wanted.to_vec();
        keys.sort();
        keys.dedup();
        for k in &keys {
            if let Some(product) = tx.get::<Product, _>(k)? {
                out.push(product);
            }
        }
        Ok(out)
    }
}

pub mod code_like {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE code LIKE "c%"
    /// Reads: index code LIKE "c%".
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let out: Vec<Product> = tx.range_by(ProductIndex::code, "c".to_string().."d".to_string())?;
        Ok(out)
    }
}

pub mod by_code {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE code = {code}
    /// Reads: index code = {code}.
    pub fn query(tx: &mut Tx<'_>, code: &str) -> Result<Vec<Product>, Error> {
        let out: Vec<Product> = tx.all_by(ProductIndex::code, code)?;
        Ok(out)
    }
}

pub mod dearest_two {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product ORDER BY price_pence DESC LIMIT 2
    /// Reads: index price_pence, in order, reversed; limit 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let out = tx.last_n_by(ProductIndex::price_pence, .., 2)?;
        Ok(out)
    }
}

pub mod newest_of {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    /// FROM Order WHERE customer = {ann} ORDER BY id DESC LIMIT 2
    /// Reads: index customer = {ann}, reversed; limit 2.
    pub fn query(tx: &mut Tx<'_>, ann: &Ref<Customer>) -> Result<Vec<Order>, Error> {
        let out = tx.last_n_by(OrderIndex::customer.only(ann), .., 2)?;
        Ok(out)
    }
}

pub mod day_from_total {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Order WHERE day = 2 AND total_pence >= 400
    /// Reads: index day_total_pence = 2, >= 400.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Order>, Error> {
        let out: Vec<Order> = tx.range_by(OrderIndex::day_total_pence.starting(&2u32), 400i64..)?;
        Ok(out)
    }
}

pub mod day_and_total {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Order WHERE day = 1 AND total_pence = 1200
    /// Reads: index day_total_pence = 1, = 1200.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Order>, Error> {
        let out: Vec<Order> = tx.all_by(OrderIndex::day_total_pence, &(1u32, 1200i64))?;
        Ok(out)
    }
}

pub mod shelved_from {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE shelf >= 2
    /// Reads: index shelf >= 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let out: Vec<Product> = tx.range_by(ProductIndex::shelf, 2u32..)?;
        Ok(out)
    }
}

pub mod shelved_below {
    use super::*;
    use haplak_db::{Error, Tx};

    // Note: this reads every Product: `shelf`'s index leaves out the rows where it's `None`, so it's read only with `shelf IS NOT NULL` in the `WHERE`. Add that
    /// FROM Product WHERE shelf < 2
    /// Reads: every row; filter shelf < 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let mut out: Vec<Product> = Vec::new();
        for product in tx.all::<Product>()? {
            if !(product.shelf < Some(2u32)) {
                continue;
            }
            out.push(product);
        }
        Ok(out)
    }
}

pub mod in_stock_two {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE stock >= 1 AND NOT discontinued LIMIT 2
    /// Reads: index stock >= 1; filter NOT discontinued; limit 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let mut out: Vec<Product> = Vec::new();
        let mut last: Option<Product> = None;
        'read: loop {
            let page = match &last {
                None => tx.first_n_by(ProductIndex::stock, 1u32.., 100)?,
                Some(product) => tx.first_n_by(ProductIndex::stock.after(&product.stock, &product.id), 1u32.., 100)?,
            };
            let more = page.len() == 100;
            last = page.last().cloned();
            for product in page {
                if product.discontinued {
                    continue;
                }
                out.push(product);
                if out.len() >= 2 {
                    break 'read;
                }
            }
            if !more {
                break;
            }
        }
        Ok(out)
    }
}

pub mod most_stocked_two {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE stock >= 1 AND NOT discontinued ORDER BY stock DESC LIMIT 2
    /// Reads: index stock >= 1, reversed; filter NOT discontinued; limit 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let mut out: Vec<Product> = Vec::new();
        let mut last: Option<Product> = None;
        'read: loop {
            let page = match &last {
                None => tx.last_n_by(ProductIndex::stock, 1u32.., 100)?,
                Some(product) => tx.last_n_by(ProductIndex::stock.before(&product.stock, &product.id), 1u32.., 100)?,
            };
            let more = page.len() == 100;
            last = page.last().cloned();
            for product in page {
                if product.discontinued {
                    continue;
                }
                out.push(product);
                if out.len() >= 2 {
                    break 'read;
                }
            }
            if !more {
                break;
            }
        }
        Ok(out)
    }
}

pub mod sorted {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Product WHERE stock IN (5, 12) ORDER BY price_pence DESC, id
    /// Reads: look up index stock IN (5, 12); sort by price_pence DESC, id.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Product>, Error> {
        let mut out: Vec<Product> = Vec::new();
        for k in [5u32, 12u32] {
            for product in tx.all_by(ProductIndex::stock, &k)? {
                out.push(product);
            }
        }
        out.sort_by(|a, b| b.price_pence.cmp(&a.price_pence).then_with(|| a.id.cmp(&b.id)));
        Ok(out)
    }
}

pub mod priced {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT name, price_pence FROM Product WHERE id = 5
    /// Reads: primary key = 5.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(String, u64)>, Error> {
        let out: Vec<Product> = tx.get::<Product, _>(&5u64)?.into_iter().collect();
        Ok(out.into_iter().map(|product| (product.name, product.price_pence)).collect())
    }
}

pub mod noted {
    use super::*;
    use haplak_db::{Error, Tx};

    // Note: this reads every Order: no term uses a key. Add `#[index]` to `note`
    /// SELECT id FROM Order WHERE note IS NOT NULL AND note != "rush"
    /// Reads: every row; filter note IS NOT NULL AND note != "rush".
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<u64>, Error> {
        let mut out: Vec<Order> = Vec::new();
        for order in tx.all::<Order>()? {
            if !(order.note.is_some() && order.note.as_deref() != Some("rush")) {
                continue;
            }
            out.push(order);
        }
        Ok(out.into_iter().map(|order| order.id).collect())
    }
}

pub mod big_orders_of {
    use super::*;
    use haplak_db::{Error, Ref, Tx};
    use std::ops::Bound;

    /// FROM Order WHERE customer = {ann} AND total_pence > 100 LIMIT {n}
    /// Reads: index customer = {ann}; filter total_pence > 100; limit {n}.
    pub fn query(tx: &mut Tx<'_>, ann: &Ref<Customer>, n: usize) -> Result<Vec<Order>, Error> {
        let mut out: Vec<Order> = Vec::new();
        let mut last: Option<Order> = None;
        'read: loop {
            let page = match &last {
                None => tx.first_n_by(OrderIndex::customer.only(ann), .., 100)?,
                Some(order) => tx.first_n_by(OrderIndex::customer.only(ann), (Bound::Excluded(order.id), Bound::Unbounded), 100)?,
            };
            let more = page.len() == 100;
            last = page.last().cloned();
            for order in page {
                if !(order.total_pence > 100i64) {
                    continue;
                }
                out.push(order);
                if out.len() >= n {
                    break 'read;
                }
            }
            if !more {
                break;
            }
        }
        Ok(out)
    }
}

pub mod orders_with_customers {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Order JOIN Customer WHERE Order.day = 2
    /// Reads: index day_total_pence = 2; join Customer by its primary key on Order.customer = Customer.id.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(Order, Customer)>, Error> {
        let mut out: Vec<(Order, Customer)> = Vec::new();
        for order in tx.range_by(OrderIndex::day_total_pence.starting(&2u32), ..)? {
            if let Some(customer) = tx.get::<Customer, _>(order.customer.key())? {
                out.push((order.clone(), customer));
            }
        }
        Ok(out)
    }
}

pub mod customers_orders {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    /// FROM Customer JOIN Order WHERE Customer.id = 1
    /// Reads: primary key = 1; join Order by index customer on Customer.id = Order.customer.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(Customer, Order)>, Error> {
        let mut out: Vec<(Customer, Order)> = Vec::new();
        if let Some(customer) = tx.get::<Customer, _>(&1u64)? {
            for order in tx.all_by(OrderIndex::customer, &Ref::of(&customer))? {
                out.push((customer.clone(), order));
            }
        }
        Ok(out)
    }
}

pub mod signed {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT Delivery.id, Customer.name FROM Delivery JOIN Customer ON Delivery.signed_by = Customer.id
    /// Reads: every row; join Customer by its primary key on Delivery.signed_by = Customer.id.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(u64, String)>, Error> {
        let mut out: Vec<(Delivery, Customer)> = Vec::new();
        for delivery in tx.all::<Delivery>()? {
            if let Some(delivery_signed_by) = &delivery.signed_by
                && let Some(customer) = tx.get::<Customer, _>(delivery_signed_by.key())?
            {
                out.push((delivery.clone(), customer));
            }
        }
        Ok(out.into_iter().map(|(delivery, customer)| (delivery.id, customer.name)).collect())
    }
}

pub mod deliveries {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Delivery JOIN Order JOIN Customer ON Order.customer = Customer.id WHERE Delivery.id <= 2
    /// Reads: primary key <= 2; join Order by its primary key on Delivery.order = Order.id; join Customer by its primary key on Order.customer = Customer.id.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(Delivery, Order, Customer)>, Error> {
        let mut out: Vec<(Delivery, Order, Customer)> = Vec::new();
        for delivery in tx.range::<Delivery>(..=2u64)? {
            if let Some(order) = tx.get::<Order, _>(delivery.order.key())?
                && let Some(customer) = tx.get::<Customer, _>(order.customer.key())?
            {
                out.push((delivery.clone(), order.clone(), customer));
            }
        }
        Ok(out)
    }
}

pub mod big_orders_two {
    use super::*;
    use haplak_db::{Error, Ref, Tx};
    use std::ops::Bound;

    // Note: this reads every Customer: no term uses a key
    /// FROM Customer JOIN Order WHERE Order.total_pence > 400 LIMIT 2
    /// Reads: every row; join Order by index customer on Customer.id = Order.customer; filter Order.total_pence > 400; limit 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(Customer, Order)>, Error> {
        let mut out: Vec<(Customer, Order)> = Vec::new();
        let mut last: Option<Customer> = None;
        'read: loop {
            let page = match &last {
                None => tx.first_n::<Customer>(.., 100)?,
                Some(customer) => tx.first_n::<Customer>((Bound::Excluded(customer.id), Bound::Unbounded), 100)?,
            };
            let more = page.len() == 100;
            last = page.last().cloned();
            for customer in page {
                for order in tx.all_by(OrderIndex::customer, &Ref::of(&customer))? {
                    if order.total_pence > 400i64 {
                        out.push((customer.clone(), order));
                    }
                    if out.len() >= 2 {
                        break 'read;
                    }
                }
            }
            if !more {
                break;
            }
        }
        Ok(out)
    }
}

pub mod reviewed {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Review JOIN Product ON Review.product = Product.id
    /// Reads: every row; join Product by its primary key on Review.product = Product.id.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(Review, Product)>, Error> {
        let mut out: Vec<(Review, Product)> = Vec::new();
        for review in tx.all::<Review>()? {
            if let Some(product) = tx.get::<Product, _>(review.product.key())? {
                out.push((review.clone(), product));
            }
        }
        Ok(out)
    }
}

pub mod reviews_of {
    use super::*;
    use haplak_db::{Error, Id, Tx};

    /// FROM Product JOIN Review ON Product.id = Review.product WHERE Product.id = {id}
    /// Reads: primary key = {id}; join Review by index product on Product.id = Review.product.
    pub fn query(tx: &mut Tx<'_>, id: u64) -> Result<Vec<(Product, Review)>, Error> {
        let mut out: Vec<(Product, Review)> = Vec::new();
        if let Some(product) = tx.get::<Product, _>(&id)? {
            for review in tx.all_by(ReviewIndex::product, &Id::of(&product))? {
                out.push((product.clone(), review));
            }
        }
        Ok(out)
    }
}

pub mod spending {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    /// SELECT customer, COUNT(*), SUM(total_pence) FROM Order GROUP BY customer
    /// Reads: groups of index customer (all), counted, with sum total_pence_by_customer.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(Ref<Customer>, usize, i128)>, Error> {
        let mut out: Vec<(Ref<Customer>, usize, i128)> = Vec::new();
        let groups = tx.count_each(OrderIndex::customer, .., usize::MAX)?;
        let totals0 = tx.sum_each(OrderSum::total_pence_by_customer, .., usize::MAX)?;
        for (k, n) in groups {
            out.push((k, n, totals0.iter().find(|(g, _)| *g == k).map_or(0, |(_, t)| *t)));
        }
        Ok(out)
    }
}

pub mod first_spender {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    /// SELECT SUM(total_pence), customer FROM Order GROUP BY customer LIMIT {n}
    /// Reads: groups of index customer (all), with sum total_pence_by_customer; limit {n}.
    pub fn query(tx: &mut Tx<'_>, n: usize) -> Result<Vec<(i128, Ref<Customer>)>, Error> {
        let mut out: Vec<(Ref<Customer>, usize, i128)> = Vec::new();
        let groups = tx.count_each(OrderIndex::customer, .., n)?;
        let Some((last, _)) = groups.last() else {
            return Ok(Vec::new());
        };
        let totals0 = tx.sum_each(OrderSum::total_pence_by_customer, ..=*last, usize::MAX)?;
        for (k, n) in groups {
            out.push((k, n, totals0.iter().find(|(g, _)| *g == k).map_or(0, |(_, t)| *t)));
        }
        Ok(out.into_iter().map(|g| (g.2, g.0)).collect())
    }
}

pub mod biggest_spender {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    // Note: this reads every group of index `customer` to sort them, then keeps 1
    /// SELECT customer FROM Order GROUP BY customer ORDER BY SUM(total_pence) DESC LIMIT 1
    /// Reads: groups of index customer (all); sort by SUM(total_pence) DESC; limit 1.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Ref<Customer>>, Error> {
        let mut out: Vec<(Ref<Customer>, usize, i128)> = Vec::new();
        let groups = tx.count_each(OrderIndex::customer, .., usize::MAX)?;
        let totals0 = tx.sum_each(OrderSum::total_pence_by_customer, .., usize::MAX)?;
        for (k, n) in groups {
            out.push((k, n, totals0.iter().find(|(g, _)| *g == k).map_or(0, |(_, t)| *t)));
        }
        out.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        out.truncate(1);
        Ok(out.into_iter().map(|g| g.0).collect())
    }
}

pub mod stock_groups {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT stock, COUNT(*) FROM Product WHERE stock IN (5, 0, 7) GROUP BY stock
    /// Reads: groups of look up index stock IN (5, 0, 7), counted.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(u32, usize)>, Error> {
        let mut out: Vec<(u32, usize)> = Vec::new();
        let mut keys: Vec<u32> = vec![5u32, 0u32, 7u32];
        keys.sort();
        keys.dedup();
        for k in keys {
            let groups = tx.count_each(ProductIndex::stock, k..=k, usize::MAX)?;
            for (k, n) in groups {
                out.push((k, n));
            }
        }
        Ok(out)
    }
}

pub mod low_stock_groups {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT COUNT(*), stock FROM Product WHERE stock < {low} GROUP BY stock
    /// Reads: groups of index stock < {low}, counted.
    pub fn query(tx: &mut Tx<'_>, low: u32) -> Result<Vec<(usize, u32)>, Error> {
        let mut out: Vec<(u32, usize)> = Vec::new();
        let groups = tx.count_each(ProductIndex::stock, ..low, usize::MAX)?;
        for (k, n) in groups {
            out.push((k, n));
        }
        Ok(out.into_iter().map(|g| (g.1, g.0)).collect())
    }
}

pub mod takings {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT SUM(total_pence) FROM Order
    /// Reads: sum total_pence.
    pub fn query(tx: &mut Tx<'_>) -> Result<i128, Error> {
        tx.sum(OrderSum::total_pence)
    }
}

pub mod spent_by {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    /// SELECT SUM(total_pence) FROM Order WHERE customer = {ann}
    /// Reads: sum total_pence_by_customer, over index customer = {ann}.
    pub fn query(tx: &mut Tx<'_>, ann: &Ref<Customer>) -> Result<i128, Error> {
        tx.sum_by(OrderSum::total_pence_by_customer, ann)
    }
}

pub mod spent_from {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    /// SELECT SUM(total_pence) FROM Order WHERE customer >= {ann}
    /// Reads: sum total_pence_by_customer, over index customer >= {ann}.
    pub fn query(tx: &mut Tx<'_>, ann: &Ref<Customer>) -> Result<i128, Error> {
        Ok(tx.sum_each(OrderSum::total_pence_by_customer, *ann.., usize::MAX)?.into_iter().map(|(_, t)| t).sum())
    }
}

pub mod orders_of {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    /// SELECT COUNT(*) FROM Order WHERE customer = {ann}
    /// Reads: index customer = {ann}.
    pub fn query(tx: &mut Tx<'_>, ann: &Ref<Customer>) -> Result<usize, Error> {
        tx.count_by(OrderIndex::customer, ann)
    }
}

pub mod big_orders_counted {
    use super::*;
    use haplak_db::{Error, Tx};
    use std::ops::Bound;

    // Note: this reads every Order: no term uses a key. Add `#[index]` to `total_pence`
    /// SELECT COUNT(*) FROM Order WHERE total_pence > 400 LIMIT 2
    /// Reads: every row; filter total_pence > 400; limit 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<usize, Error> {
        let mut out: Vec<Order> = Vec::new();
        let mut last: Option<Order> = None;
        'read: loop {
            let page = match &last {
                None => tx.first_n::<Order>(.., 100)?,
                Some(order) => tx.first_n::<Order>((Bound::Excluded(order.id), Bound::Unbounded), 100)?,
            };
            let more = page.len() == 100;
            last = page.last().cloned();
            for order in page {
                if !(order.total_pence > 400i64) {
                    continue;
                }
                out.push(order);
                if out.len() >= 2 {
                    break 'read;
                }
            }
            if !more {
                break;
            }
        }
        Ok(out.len())
    }
}

pub mod fewest_in_stock {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT MIN(stock) FROM Product
    /// Reads: first key of index stock (all).
    pub fn query(tx: &mut Tx<'_>) -> Result<Option<u32>, Error> {
        tx.min_by(ProductIndex::stock, ..)
    }
}

pub mod dearest_under {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT MAX(price_pence) FROM Product WHERE price_pence < 500
    /// Reads: last key of index price_pence < 500.
    pub fn query(tx: &mut Tx<'_>) -> Result<Option<u64>, Error> {
        tx.max_by(ProductIndex::price_pence, ..500u64)
    }
}

pub mod last_id {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT MAX(id) FROM Product WHERE id < {id}
    /// Reads: last key of primary key < {id}.
    pub fn query(tx: &mut Tx<'_>, id: u64) -> Result<Option<u64>, Error> {
        Ok(tx.last_n::<Product>(..id, 1)?.pop().map(|r| r.id))
    }
}

pub mod bobs_orders {
    use super::*;
    use haplak_db::{Error, Tx};

    // Note: this reads every Order: no term uses a key
    /// SELECT COUNT(*) FROM Order JOIN Customer WHERE Customer.name = "Bob"
    /// Reads: every row; join Customer by its primary key on Order.customer = Customer.id; filter Customer.name = "Bob".
    pub fn query(tx: &mut Tx<'_>) -> Result<usize, Error> {
        let mut out: Vec<(Order, Customer)> = Vec::new();
        for order in tx.all::<Order>()? {
            if let Some(customer) = tx.get::<Customer, _>(order.customer.key())?
                && customer.name == "Bob"
            {
                out.push((order.clone(), customer));
            }
        }
        Ok(out.len())
    }
}

pub mod stocked {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Stocked WHERE id = {id}
    /// Reads: primary key = {id}.
    pub fn query(tx: &mut Tx<'_>, id: u64) -> Result<Vec<Stocked>, Error> {
        let rows: Vec<Product> = tx.get::<Product, _>(&id)?.into_iter().collect();
        let out = tx.view_each::<Stocked>(rows)?;
        Ok(out)
    }
}

pub mod sold_out {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Stocked WHERE stock <= 5 AND NOT discontinued AND available = 0
    /// Reads: index stock <= 5; filter NOT discontinued AND available = 0.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Stocked>, Error> {
        let mut out: Vec<Stocked> = Vec::new();
        for product in tx.range_by(ProductIndex::stock, ..=5u32)? {
            if product.discontinued {
                continue;
            }
            let stocked = tx.view::<Stocked>(product)?;
            if stocked.available == 0u32 {
                out.push(stocked);
            }
        }
        Ok(out)
    }
}

pub mod cheapest_stocked {
    use super::*;
    use haplak_db::{Error, Tx};

    /// FROM Stocked ORDER BY price_pence LIMIT 2
    /// Reads: index price_pence, in order; limit 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<Stocked>, Error> {
        let rows = tx.first_n_by(ProductIndex::price_pence, .., 2)?;
        let out = tx.view_each::<Stocked>(rows)?;
        Ok(out)
    }
}

pub mod cheapest_available {
    use super::*;
    use haplak_db::{Error, Tx};

    // Note: this reads every Product: `available` is worked out for each as it's read, so no index finds it. Add a term on one of Product's keys
    /// SELECT name, available FROM Stocked WHERE available > 0 ORDER BY price_pence LIMIT {n}
    /// Reads: index price_pence, in order; filter available > 0; limit {n}.
    pub fn query(tx: &mut Tx<'_>, n: usize) -> Result<Vec<(String, u32)>, Error> {
        let mut out: Vec<Stocked> = Vec::new();
        let mut last: Option<Product> = None;
        'read: loop {
            let page = match &last {
                None => tx.first_n_by(ProductIndex::price_pence, .., 100)?,
                Some(product) => tx.first_n_by(ProductIndex::price_pence.after(&product.price_pence, &product.id), .., 100)?,
            };
            let more = page.len() == 100;
            last = page.last().cloned();
            for product in page {
                let stocked = tx.view::<Stocked>(product)?;
                if stocked.available > 0u32 {
                    out.push(stocked);
                }
                if out.len() >= n {
                    break 'read;
                }
            }
            if !more {
                break;
            }
        }
        Ok(out.into_iter().map(|stocked| (stocked.product.name, stocked.available)).collect())
    }
}

pub mod most_held {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT id, held FROM Stocked WHERE stock >= 1 ORDER BY held DESC, id LIMIT 2
    /// Reads: index stock >= 1; sort by held DESC, id; limit 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(u64, u32)>, Error> {
        let rows: Vec<Product> = tx.range_by(ProductIndex::stock, 1u32..)?;
        let mut out = tx.view_each::<Stocked>(rows)?;
        out.sort_by(|a, b| b.held.cmp(&a.held).then_with(|| a.id.cmp(&b.id)));
        out.truncate(2);
        Ok(out.into_iter().map(|stocked| (stocked.product.id, stocked.held)).collect())
    }
}

pub mod stocked_counted {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT COUNT(*) FROM Stocked WHERE stock <= 5
    /// Reads: index stock <= 5.
    pub fn query(tx: &mut Tx<'_>) -> Result<usize, Error> {
        let out: Vec<Product> = tx.range_by(ProductIndex::stock, ..=5u32)?;
        Ok(out.len())
    }
}

pub mod sold_out_counted {
    use super::*;
    use haplak_db::{Error, Tx};

    /// SELECT COUNT(*) FROM Stocked WHERE stock <= 5 AND available = 0
    /// Reads: index stock <= 5; filter available = 0.
    pub fn query(tx: &mut Tx<'_>) -> Result<usize, Error> {
        let mut out: Vec<Stocked> = Vec::new();
        for product in tx.range_by(ProductIndex::stock, ..=5u32)? {
            let stocked = tx.view::<Stocked>(product)?;
            if stocked.available == 0u32 {
                out.push(stocked);
            }
        }
        Ok(out.len())
    }
}

pub mod line {
    use super::*;
    use haplak_db::{Error, Id, Tx};

    /// FROM BasketLine WHERE basket = {basket} AND product = {product}
    /// Reads: primary key = {basket}, = {product}.
    pub fn query(tx: &mut Tx<'_>, basket: &Id<Basket>, product: &Id<Product>) -> Result<Vec<BasketLine>, Error> {
        let out: Vec<BasketLine> = tx.get::<BasketLine, _>(&(basket.clone(), *product))?.into_iter().collect();
        Ok(out)
    }
}

pub mod lines_of {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    /// FROM BasketLine WHERE basket = {basket}
    /// Reads: primary key = {basket}.
    // This finds the rows by index basket: query! reads their range of the primary key.
    pub fn query(tx: &mut Tx<'_>, basket: &Ref<Basket>) -> Result<Vec<BasketLine>, Error> {
        let out: Vec<BasketLine> = tx.all_by(BasketLineIndex::basket, basket)?;
        Ok(out)
    }
}

pub mod lines_with_products {
    use super::*;
    use haplak_db::{Error, Ref, Tx};

    /// SELECT Product.name, BasketLine.quantity FROM BasketLine JOIN Product WHERE BasketLine.basket = {basket}
    /// Reads: primary key = {basket}; join Product by its primary key on BasketLine.product = Product.id.
    // This finds the rows by index basket: query! reads their range of the primary key.
    pub fn query(tx: &mut Tx<'_>, basket: &Ref<Basket>) -> Result<Vec<(String, u32)>, Error> {
        let mut out: Vec<(BasketLine, Product)> = Vec::new();
        for basket_line in tx.all_by(BasketLineIndex::basket, basket)? {
            if let Some(product) = tx.get::<Product, _>(basket_line.product.key())? {
                out.push((basket_line.clone(), product));
            }
        }
        Ok(out.into_iter().map(|(basket_line, product)| (product.name, basket_line.quantity)).collect())
    }
}

pub mod small_lines {
    use super::*;
    use haplak_db::{Error, Model, Tx};
    use std::ops::Bound;

    // Note: this reads every BasketLine: no term uses a key. Add `#[index]` to `quantity`
    /// FROM BasketLine WHERE quantity < 5 LIMIT 2
    /// Reads: every row; filter quantity < 5; limit 2.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<BasketLine>, Error> {
        let mut out: Vec<BasketLine> = Vec::new();
        let mut last: Option<BasketLine> = None;
        'read: loop {
            let page = match &last {
                None => tx.first_n::<BasketLine>(.., 100)?,
                Some(basket_line) => tx.first_n::<BasketLine>((Bound::Excluded(basket_line.primary_key()), Bound::Unbounded), 100)?,
            };
            let more = page.len() == 100;
            last = page.last().cloned();
            for basket_line in page {
                if !(basket_line.quantity < 5u32) {
                    continue;
                }
                out.push(basket_line);
                if out.len() >= 2 {
                    break 'read;
                }
            }
            if !more {
                break;
            }
        }
        Ok(out)
    }
}

pub mod biggest_lines {
    use super::*;
    use haplak_db::{Error, Model, Tx};

    /// FROM BasketLine ORDER BY quantity DESC
    /// Reads: every row; sort by quantity DESC.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<BasketLine>, Error> {
        let mut out: Vec<BasketLine> = tx.all::<BasketLine>()?;
        out.sort_by(|a, b| b.quantity.cmp(&a.quantity).then_with(|| a.primary_key().cmp(&b.primary_key())));
        Ok(out)
    }
}

pub mod addressed {
    use super::*;
    use haplak_db::{Error, Id, Tx};

    /// FROM Order JOIN Address WHERE Order.day = 1
    /// Reads: index day_total_pence = 1; join Address by its primary key on Order.id = Address.order.
    pub fn query(tx: &mut Tx<'_>) -> Result<Vec<(Order, Address)>, Error> {
        let mut out: Vec<(Order, Address)> = Vec::new();
        for order in tx.range_by(OrderIndex::day_total_pence.starting(&1u32), ..)? {
            if let Some(address) = tx.get::<Address, _>(&Id::of(&order))? {
                out.push((order.clone(), address));
            }
        }
        Ok(out)
    }
}

pub mod address_of {
    use super::*;
    use haplak_db::{Error, Id, Tx};

    /// FROM Address WHERE order = {order}
    /// Reads: primary key = {order}.
    pub fn query(tx: &mut Tx<'_>, order: &Id<Order>) -> Result<Vec<Address>, Error> {
        let out: Vec<Address> = tx.get::<Address, _>(order)?.into_iter().collect();
        Ok(out)
    }
}
