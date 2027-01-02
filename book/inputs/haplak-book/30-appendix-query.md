# Queries in SQL: `query!`

The chapters read with `Tx`'s methods: `get`, `first_n_by`, `range_by` and the rest. Chapter
11 showed the console writing those calls for a query typed in SQL. This appendix is for
readers who would rather keep the SQL in their code. `query!`\index{queries in SQL} takes
the language of the console's `select`, checks it as the crate compiles, and reads as the
methods do: the same index reads, at the same cost, and in a transaction, conflicting with
the same writes.

Its stage, `appG`, is the shop as Chapter 22 left it, with eight reads written as queries and
nothing else changed (but for one `ctx.watch` that a query makes unneeded, below). Each query below has, just under it, the code it replaced: Chapter 22's,
with the methods. Its tests are Chapter 22's, unchanged, and they pass; a check
(`tools/check-appG.sh`) confirms that the only files that differ from Chapter 22's are those
with queries.

## A First Query

The daily report (Chapter 10) lists the products running low. As a query, and below it, as
Chapter 22 reads them, with a range of the stock index, dropping the discontinued products in
Rust:

```{.rust include="appG/src/background.rs" anchor="query"}
```

```{.rust include="ch22/src/background.rs" anchor="query"}
```

`query!` makes a query, and `tx.select` runs it, giving a `Vec` of rows. The braces are a
*hole*: a Rust expression, evaluated once when the query is made, whose value the query
compares as a key. It never becomes text, so nothing in it can change what the query means,
and there's nothing to escape. That's the whole defence against SQL injection, and it's built
in.

The macro knows `Product`'s fields and indexes, so it chose a range of the stock index,
`..=settings.low_stock`, and filters what it reads with `NOT discontinued`, as the Rust it
replaces did. A field that `Product` doesn't have, or a value of the wrong type (`stock <=
"low"`), is a compile error, pointing at the place in the query.

## The Language

A query is `FROM` a model, with any of these, in this order:

| Part | What it does |
|---|---|
| `SELECT name, stock` | Gives those fields, as tuples, instead of whole rows. `SELECT name` gives the names; `INTO Type` fills a struct of yours, field by field. `COUNT(*)`, `SUM(..)`, `MIN(..)` and `MAX(..)` give totals (below) |
| `USE INDEX (on_sale)` | Reads that index: how an index made by a function is read |
| `JOIN User ON Order.customer = User.id` | For each row, the row it names (below) |
| `WHERE` | Which rows: `=`, `!=`, `<`, `<=`, `>`, `>=`, `BETWEEN .. AND ..`, `IN (..)`, `LIKE "tea%"` (a prefix), `IS NULL`, `IS NOT NULL`, a `bool` field by itself, and `AND`, `OR`, `NOT` and brackets |
| `GROUP BY placed_on` | One row for each key of an index, with its totals (below) |
| `ORDER BY price_pence DESC` | The order, by one field or several |
| `LIMIT 20` | At most this many rows |

Keywords are in capitals, so that a model called `Order` and a field called `limit` can't be
mistaken for them, and strings take double quotes, as Rust's do. Models and fields have their
Rust names. Values are numbers, strings, `TRUE` and `FALSE`, or holes.

Where Rust and SQL differ, a query does as Rust does. An `Option` field compares as Rust
compares an `Option`, so `None` is below every `Some`, and there's no three-valued `NULL`:
test for it with `IS NULL`. Strings compare byte by byte, as keys sort. Without `ORDER BY`,
rows come in the order of the key that was read.

Some of SQL is left out, on purpose. There's no `OFFSET`, which reads rows to throw them
away (pages are below), and no `HAVING` or `AVG`, which Rust does as plainly (below).
There's no join without a key to look up, and no query made from text at run time. And there
are no writes: `tx.insert`, `tx.update` and the rest stay as they are, where the code that
checks a row before writing it is plain Rust.

## How a Query Reads

The macro chooses what to read from the `WHERE`'s terms joined by `AND`: a key of the
primary key, a range of an index, or a few keys of either (an `IN` list). What's left of the
`WHERE` filters the rows read. `explain()` on a query says what it chose, in the words the
console's `explain` uses: for the report,
`index stock <= {settings.low_stock}; filter NOT discontinued`.

A query that would read every row of its model, to filter or sort them, compiles with a
warning, naming the field an index would help. The feed (Chapter 15) is the newest products
by `added_at`, and that field's index is *optional*: it leaves out the products with no time,
so it's read only by a query that leaves them out too:

```{.rust include="appG/src/feeds.rs" anchor="query"}
```

```{.rust include="ch22/src/feeds.rs" anchor="query"}
```

1. Without `added_at IS NOT NULL`, the warning says to add it. With it, the query is the
   `last_n_by` below it: twenty entries of the index, read from the end.

A warning can be silenced with `#[allow(deprecated)]`, for a table that will stay small, but
nothing in this stage needs it. A read of a whole table that says so (`FROM User`, with no
`WHERE`) is never warned about: it does what it says.

## Pages

`LIMIT` stops the reading when the rows come in the order asked for. A customer's orders,
newest first, are one key of the `customer` index, in order of the orders' ids:

```{.rust include="appG/src/pages/order.rs" anchor="query"}
```

```{.rust include="ch22/src/pages/order.rs" anchor="query"}
```

1. One customer's part of the index. `customer` is an `Option<Ref<User>>`, and `me` the
   signed-in customer's `Id<User>`. An `Option` field with a value compares its `Some`, and
   a `Ref` compares with an `Id`, as `only` takes one.
2. The newest first, a hundred at most: a hundred entries of the index, and no more.

The catalogue reads the index made by a function, by name, and the products with what
baskets hold beside each:

```{.rust include="appG/src/pages/product_list.rs" anchor="query"}
```

```{.rust include="ch22/src/pages/product_list.rs" anchor="query"}
```

The catalogue is a live page, so its query runs with `ctx.select`, which also watches what it
reads ("Queries That Pages Follow", below).

`FROM` takes a view (`Stock`, Chapter 6) as it takes a model, and gives its rows, as
`tx.view_each` does: a product's fields, and the view's own beside them. Those can be selected,
filtered and sorted by (`WHERE available > 0`), but no index holds them, so a query still
needs one of the product's to say what to read.

Chapter 11's pages started after a key, not at a row number, so that rows added or removed
between pages are neither skipped nor shown twice. A query does the same with `after`: given
the last row of one page, `query.after(&last)` gives the rows after it, reading none to skip
them:

```rust
let first = query!(FROM Product USE INDEX (on_sale) LIMIT {PAGE});
let page = tx.select(&first)?;
if let Some(last) = page.last() {
    let next = tx.select(&first.clone().after(last))?;
}
```

```rust
let page = tx.first_n_by(ProductIndex::on_sale, .., PAGE)?;
if let Some(last) = page.last() {
    let rest = ProductIndex::on_sale.after(&last.price_pence, &last.id);
    let next = tx.first_n_by(rest, .., PAGE)?;
}
```

`after` needs the row itself. The shop's JSON API (Chapter 15) starts its next page at a
price and an id from the URL, not a row, so it keeps the index's own `after`. For a `SELECT` of
fields, the fields must include the order's and the primary key, so that the last row says
where it was; if they don't, `after` is a compile error naming the fields to add.

## In a Write

Forgetting a customer (Chapter 13) reads every order they placed, in the transaction that
deletes the address each went to:

```{.rust include="appG/src/customers.rs" anchor="query"}
```

```{.rust include="ch22/src/customers.rs" anchor="query"}
```

In a transaction, a query covers what the methods it stands for would: this one, the same key
of the index as `all_by(OrderIndex::customer, &mine)`. An order placed for the customer while
the transaction runs makes it conflict, and run again.

## Joins

What a basket holds is in two tables: its lines, and the products they name. The checkout
page and the transaction that places the order both read it, with one function:

```{.rust include="appG/src/orders.rs" anchor="items"}
```

```{.rust include="ch22/src/orders.rs" anchor="items"}
```

1. Each line, with the product it names: a row is a pair, `(BasketLine, Product)`.
2. One basket's lines: the first field of a line's key, so they're together in the table, and
   nothing else is read.

A `JOIN` looks up, for each row read, the row its reference names, as `tx.follow` does, so it
costs a lookup per row. In the order's transaction the query conflicts as the methods would:
with a change to this basket's lines or their products, and not with another visitor's
basket.

With a `JOIN`, every field is written `Model.field`. The models can be linked by name, with
`ON BasketLine.product = Product.id`. That can be left out when exactly one reference links
the two, as here; if a second reference to `Product` is ever added, the query stops
compiling, rather than joining on the wrong one.

The stage has one join. Here is another, each order placed today with its customer:

```rust
let placed: Vec<(Order, User)> = tx.select(&query!(
    FROM Order JOIN User ON Order.customer = User.id
    WHERE Order.placed_on = {today}
))?;
```

```rust
let mut placed: Vec<(Order, User)> = Vec::new();
for order in tx.all_by(OrderIndex::placed_on, &today)? {
    if let Some(customer) = &order.customer {
        let user = tx.follow(customer)?;
        placed.push((order, user));
    }
}
```

Every list the shop keeps is a table, so any of them can be joined. A reference inside a list
kept in a row couldn't be (Appendix H).

## While an Index Is Built

The stock page reads the products fewest first, from the stock index. While a migration builds
that index (Chapter 14), reading it fails, and the page reads them all instead:

```{.rust include="appG/src/pages/stock.rs" anchor="listed"}
```

```{.rust include="ch22/src/pages/stock.rs" anchor="listed"}
```

1. The products, fewest in stock first: `ORDER BY stock` is `range_by` over the whole stock
   index, and `FROM Stock` puts what's held, available and sold beside each.
2. While the index is being built, the query fails with `Error::IndexBuilding`, as `range_by`
   does, and the page reads every product by its key, and sorts them itself.

## Totals

The stock page's takings (Chapter 11) are the last week's totals, a day at a time: a sum the
database keeps for each key of the `placed_on` index, changing it as each order is written. As
a query, and below it, as Chapter 22 reads them:

```{.rust include="appG/src/pages/stock.rs" anchor="takings"}
```

```{.rust include="ch22/src/pages/stock.rs" anchor="takings"}
```

1. `SUM(total_pence)`, for each `placed_on`: the totals of the sum `#[sum(by = placed_on)]`
   keeps, so no order is read. The rows are `(Date, u128)` tuples, a total being of a
   wider type than its field (Chapter 11).
2. The days from `from` on, the earliest first, seven at most. A day without orders has no
   total, so it isn't a row.

`GROUP BY` reads only what the database keeps. Its groups are the keys of an index on the
fields grouped by, in that order, whose kept counts give `COUNT(*)`, and a `SUM` needs a sum
kept by that index. Neither is ever worked out by reading the rows: a query that would need to
is a compile error, saying which `#[index]` or `#[sum(by = ..)]` to add. In the same way, its
`WHERE` can only narrow the index's keys (here, `placed_on >= {from}`), and every field it
gives is grouped by, or added up.

`ORDER BY` a total reads every group to sort them, so with a `LIMIT` it warns, as reading a
whole table does. A day's average order is its `SUM(total_pence)` divided by its `COUNT(*)`,
in Rust; and the groups to keep (SQL's `HAVING`) are a `filter` on the rows. `after` pages
through groups as it does through rows, from the last group of the page before.

## Fields, Values and Counts

These aren't in the stage, as the shop has no read that needs them. Fields, as tuples (or
into a struct of your own, with `INTO`):

```rust
let names: Vec<(String, u32)> =
    tx.select(&query!(SELECT name, stock FROM Product WHERE stock < 3))?;
```

```rust
let names: Vec<(String, u32)> = tx
    .range_by(ProductIndex::stock, ..3)?
    .into_iter()
    .map(|p| (p.name, p.stock))
    .collect();
```

One row, or none (`select_one` fails if the query gives more than one):

```rust
let towel: Option<Product> =
    tx.select_one(&query!(FROM Product WHERE code = {code}))?;
```

```rust
let towel: Option<Product> = tx.get_by(ProductIndex::code, &code)?;
```

How many (with no filter, a count the database keeps, so no row is read):

```rust
let theirs: usize =
    tx.select_count(&query!(FROM Order WHERE customer = {me}))?;
```

```rust
let theirs: usize = tx.count_by(OrderIndex::customer, &me)?;
```

One value, with no `GROUP BY`: `COUNT(*)`, a `SUM` the database keeps, or the `MIN` or `MAX`
of an index's keys, which `tx.select_value` reads as one method would. Nothing gives it rows,
so `tx.select` won't take it:

```rust
let spent: u128 = tx.select_value(&query!(
    SELECT SUM(total_pence) FROM Order WHERE placed_on = {today}
))?;
let fewest: Option<u32> =
    tx.select_value(&query!(SELECT MIN(stock) FROM Product))?;
```

```rust
let spent: u128 =
    tx.sum_by(OrderSum::total_pence_by_placed_on, &today)?;
let fewest: Option<u32> = tx.min_by(ProductIndex::stock, ..)?;
```

## Queries That Pages Follow

In Chapter 4 a page watches some rows, then reads them. With a query it can do both at once:
`ctx.select` runs the query, as `tx.select` does, and watches whatever it read, in every table
it joins. A page of today's orders, each with its customer, needs no `ctx.watch`:

```rust
async fn refresh(&mut self, ctx: &mut LiveContext<App>) {
    let today = self.today;
    let placed = ctx.select(&query!(
        FROM Order JOIN User ON Order.customer = User.id
        WHERE Order.placed_on = {today}
    ));
    if let Ok(placed) = placed.await {
        self.placed = placed;
    }
}
```

`mount` reads in the same way. The page then refreshes when an order is placed today, on any
node, and when one of these customers changes their name, but not when any other customer does.
A query with a `LIMIT` is watched only as far as it read, so a change to a product further down
the catalogue doesn't wake a page showing the first few.

There's one rule. A join may read other rows next time, so each `refresh` starts the watching
again: it must run every `ctx.select` whose answer the page shows. (What `ctx.watch` watches
stays watched until the page closes.) `ctx.select_one` and `ctx.select_value` are the same, for
one row and for one value.

For code that isn't a page, and wants the rows themselves, `db.watch_query(&query)` gives an
event for each row that comes to match a query, changes, or stops matching.

## What Stays a Method

Most of the shop's reads are still methods in this stage, each for a reason:

- **One row by its key, and references.** `tx.get` and `tx.follow` say it more plainly than
  any query could, and so does `tx.belonging_to::<OrderLine>(&order)`, for one order's lines.
- **Whole tables.** The sitemap reads every product, and the report every user, then filter
  them in Rust. As queries, both would warn, and rightly: the shop accepts the cost because
  those tables are small, and the methods show it.
- **Search.** The word index (Chapter 11) finds products by intersecting sets of ids, which
  isn't one query.
- **A page from a URL.** As above, `after` takes a row, not a key from outside.
- **Writes**, all of them.

Either way of reading is the same reads underneath, and one codebase can mix them, as this
stage does. The console's `rust` turns a query into methods, for anyone who wants to see what
one does, or who'd rather not have the macro at all.
