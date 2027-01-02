# Finding Things: Indexes, Scans and Pages

Eight products fit on one page. Eight hundred don't, and nobody scrolls through them
looking for a teapot. In this chapter the catalogue shows a page at a time, and the shop
gets a search box that finds products as the customer types. Both are built from the two
things Chapter 3 introduced, keys kept in order and scans over a range of them, plus two
new ones: a scan that stops early, and an index of only some of the rows. The stock page
learns how many of each product have been sold, and each day's takings, both from totals the
database keeps as orders are placed. You'll also see how big a table can sensibly
get, and what grows with it.

::: note
This chapter adds a table, an index and two totals, and a field to `Order`, so start its
shop with `./run.sh --fresh`. Chapter 14 shows how to make changes like these while the shop
runs, without losing anything.
:::

## Indexes and Ranges

A quick reminder of what Chapter 3 set up. Every table is kept in order of its primary key,
and every index in order of its key; rows with equal keys in an index are in order of
their primary key. `range` and `range_by` read a range of a table or an index in that order.
The products' price index is why the catalogue comes out cheapest first without being sorted.

Two facts about scans matter from here on:

- **A scan reads its whole range.** `range_by(ProductIndex::price_pence, ..)` reads every
  product, even if the page only shows four.
- **A scan in a transaction covers its whole table** (Chapter 6): any write to that table, in
  the range it read or not, makes the transaction conflict. Reads made with `read` are never
  checked, so they never conflict.

## Pagination

The first fact is the one to fix. `first_n_by` is a scan that stops: it reads the first rows
of a range, in order, and no more. But the first rows of the price index aren't what the page
wants, since some of them may be discontinued (Chapter 8), and those shouldn't show. The page
would have to read on past them, not knowing how far.

So the shop changes what the index holds. An index needn't be of a field. It can be of
whatever a function makes of the row, and a row for which the function returns `None` is left
out. `on_sale` replaces the index of every price with one of the prices of products still
sold:

```{.rust include="ch11/src/pure/models/product.rs" anchor="on_sale"}
```

```{.rust include="ch11/src/pure/models/product.rs" anchor="on_sale_key"}
```

`by` is the function, `key` the type of what it returns, and `optional` says that it may
return `None`. The index gets a `name`, as there's no field to name it after, so code
finds it at `ProductIndex::on_sale`. Every write to a product keeps it: discontinuing one takes
it out of the index, in the same transaction, and nothing else in the shop has to remember to.
The function must be pure, like everything in `pure`, since every node makes the same entries
from the same row.

Now the catalogue's page reads one more row than it shows, to know whether there's another
page:

```{.rust include="ch11/src/pages/product_list.rs" anchor="page"}
```

1. The part of the index after the last page's last product (see below).
2. The page, and one more, each then made a `Stock` (Chapter 6), so the page can say how
   many are left to buy. Only these products' totals are read.
3. If the one more is there, so is a next page.

Where does the next page start? Not at a row number: rows come and go between page views,
and "rows 4 to 7" would skip or repeat products as they did. Instead a page starts after a
*key*: the price where the last page ended. This is *keyset pagination*,\index{pagination}
and it costs the same on page 100 as on page 1, since the scan starts where the page does.

One wrinkle: prices aren't unique. Four products at £19.50 may straddle the end of a page,
so the price alone doesn't say where it ended. But rows with equal keys are in primary-key
order, so the price and the id together do, and `after` takes both. They're the page's
*cursor*:

```{.rust include="ch11/src/pure/pages.rs" anchor="cursor"}
```

A cursor is a place in the index, not a row. If that product's price has changed since, or
it's been discontinued, the next page still starts where the last one ended.

The cursor travels in the page's URL (`/products?after=1950&id=7`), so a page can be
bookmarked and reloaded. The "More" link is a `<.patch>`: it changes the URL of the page
that's already open, without loading a new one, and the page reads its new URL in
`handle_params`, which LiveView calls after `mount` and after every patch:

```{.rust include="ch11/src/pages/product_list.rs" anchor="params"}
```

This test adds three products at the same price as an existing one, so four share £19.50
across a page's end, then follows the "More" links from the first page to the last. Every
product appears exactly once:

```{.rust include="ch11/tests/finding.rs" anchor="pages"}
```

::: note
`first_n_by` reads only the rows it returns, and in a transaction it conflicts only with a
write that would change them: to one of those rows, or one that puts another row among
them. A write further on doesn't matter. (A page of more than a hundred rows, or one read
after the transaction has written to the same table, counts as a scan.)

Among rows that share a key, `after` steps over the index entries before it, though it
doesn't read their rows. That's nothing for a few products at one price, but worth knowing if
a million rows might share a key.
:::

### The Newest First

Every scan that stops can start from the other end. `last_n` and `last_n_by` read the last
rows of a range, the last first, and `first`, `last`, `first_by` and `last_by` read one
row: the smallest key in a range, or the largest. A serial key counts up, so
`tx.last_n::<Order>(.., 20)` is the shop's twenty newest orders, and Chapter 9's list of a
customer's orders is the same scan on one customer's part of an index.

Both page in the same way, each page ending before the oldest order on the one before:

```rust
let next = tx.last_n::<Order>(..oldest, 20)?;

// One customer's: `only` leaves their orders, by primary key.
let next = tx.last_n_by(OrderIndex::customer.only(&ann), ..oldest, 20)?;
```

For an index whose rows have different keys, `before` is to `last_n_by` what `after` is to
`first_n_by`.

That works because an order's key is in the order the orders were placed. Where it isn't
(the rows have random keys, say), an index over two fields does the same. It goes on the
model's line, and `starting` narrows it to the rows with one first field, leaving a range of
the second:

```rust
#[haplak::model(
    table_id = 9,
    version = 1,
    index(fields(customer, placed_at))
)]
pub struct Order { .. }

// Ann's orders since Monday, the newest twenty of them.
let hers = OrderIndex::customer_placed_at.starting(&ann);
let newest = tx.last_n_by(hers, monday.., 20)?;
```

An index costs a little on every write, so add one for a page that needs it, not in case one
might.

## Asking in SQL: the Console Writes the Rust

If you know SQL, you'll often know the query you want before you know which of these methods
reads it. The console (Chapter 3) takes a small SQL-like language\index{console!queries} and
answers in three ways: `select` shows the rows, `explain` says how it reads them, and `rust`
writes the Rust that reads them, ready to paste. Keywords are in capitals, and strings take
double quotes. Here is the catalogue's first page, as someone new to the shop might ask for
it:

```console
shop> select name, price_pence FROM Product WHERE NOT discontinued ORDER BY price_pence LIMIT 4
name                       price_pence
-------------------------  -----------
Linen tea towel            900
Baking at Home             1800
Glass teapot with infuser  1950
The Bread Book             2200

4 rows

note: this reads every Product: no term uses a key. Add `#[index]` to `discontinued`, or allow it with `#[allow(deprecated)]`
```

The rows are right, but the note says what they cost: no index has products in order of price
any more, so this reads every product, then sorts them. `rust` writes it out, with a `{want}`
for a value the code will supply:

```console
shop> rust FROM Product WHERE NOT discontinued ORDER BY price_pence LIMIT {want}
use haplak::db::{Error, Tx};

// Note: this reads every Product: no term uses a key. Add `#[index]` to `discontinued`
/// FROM Product WHERE NOT discontinued ORDER BY price_pence LIMIT {want}
/// Reads: every row; filter NOT discontinued; sort by price_pence; limit {want}.
pub fn query(tx: &mut Tx<'_>, want: usize) -> Result<Vec<Product>, Error> {
    let mut out: Vec<Product> = Vec::new();
    for product in tx.all::<Product>()? {
        if product.discontinued {
            continue;
        }
        out.push(product);
    }
    out.sort_by(|a, b| a.price_pence.cmp(&b.price_pence).then_with(|| a.id.cmp(&b.id)));
    out.truncate(want);
    Ok(out)
}
```

That's a full scan, a filter and a sort, written out where you can see them. The index
built for this page is made by a function, so a query names it with `USE INDEX`, and then it's
the page as the shop reads it:

```console
shop> rust FROM Product USE INDEX (on_sale) LIMIT {want}
use haplak::db::{Error, Tx};

/// FROM Product USE INDEX (on_sale) LIMIT {want}
/// Reads: index on_sale (all); limit {want}.
pub fn query(tx: &mut Tx<'_>, want: usize) -> Result<Vec<Product>, Error> {
    let out = tx.first_n_by(ProductIndex::on_sale, .., want)?;
    Ok(out)
}
```

A customer's newest orders, `FROM Order WHERE customer = {me} ORDER BY id DESC LIMIT 20`,
come out as Chapter 9's read: `last_n_by` on one customer's part of the `customer` index. In
`select` and `explain`, values are written out (`customer = 1`), as there's no code to supply
them. A query can also `JOIN` one model to another through a reference, and the console
writes the lookups for each row. If you'd rather keep the SQL in your code, Appendix G
shows `query!`, which checks the same language as the shop compiles and reads as this Rust
does.

### Asking a View

`Stock` (Chapter 6) can be asked in the same way, its own fields beside the product's. The
staff might want what's nearly sold out, whatever the shelves say:

```console
shop> select name, stock, held, available FROM Stock WHERE available < 5
name                           stock  held  available
-----------------------------  -----  ----  ---------
Brown Betty teapot, four cups  6      2     4
Brown Betty teapot, six cups   4      0     4
Cast-iron kettle               2      0     2
Baking at Home                 1      1     0
The Bread Book                 3      0     3

5 rows

note: this reads every Product: `available` is worked out for each as it's read, so no index finds it. Add a term on one of Product's keys, or allow it with `#[allow(deprecated)]`
```

The note is the price of a value that's never stored. The view's rows are found by the
product's keys and indexes, and only then are `held` and `available` worked out, for the rows
that were found. So give a query on a view a term that an index can use, when the table is
large, and let the view's own fields narrow down what it finds.

## What's Been Sold: Another Total

The stock page now shows, beside each product, how many have been sold. The orders know:
each of their lines names its product, and says how many (Chapter 9). Reading the lines
of every product, whenever the page is drawn, would read every order the shop has ever
taken. But this is the question Chapter 6 asked of the baskets, how many of each product
their lines hold, and it has the same answer: the database keeps the total. `OrderLine` asks
for it, as `BasketLine` does:

```{.rust include="ch11/src/pure/models/order.rs" anchor="order"}
```

`#[sum(by = product)]`\index{sum} on a line's `quantity` keeps one total for each product, and
the view of a product takes it as one more field:

```{.rust include="ch11/src/pure/models/stock.rs" anchor="stock"}
```

1. The new total: how many of this product the order lines hold. It's a `u64`, wider than
   the `quantity` it adds up, since a shop sells far more over the years than it ever has in
   stock.

That's all the stock page needs. It already reads and watches `Stock`, so its template shows
`p.sold`, and an order placed on any node redraws it. No index was added, no loop adds
anything up, and the page costs the same after a million orders as after one:

```{.rust include="ch11/tests/sold.rs" anchor="sold"}
```

This is what a table for the lines buys. Had each order kept its lines as a list inside its
own row, the database would have seen one value where there are several numbers, and could
have totalled none of them.

## Adding Up: Each Day's Takings

The stock page also shows the last week's takings: what each day's orders came to. Adding up
the orders whenever the page is drawn would read every order of the week, and a page showing
a year would read a year's. Instead, the database keeps the totals (as SQL's `SUM` would
work them out), changing them as each order is written. `Order` asks for them, in the
listing above: `#[sum(by = placed_on)]` on `total_pence` keeps a total of the orders'
`total_pence` for each key of the index `placed_on`, one for each day. (A line's
`by = product` is the same thing: a reference is an index too.) The day is a field of its
own, as an index key, like everything a transaction writes, is decided before the
transaction commits (`placed_at` is filled in only as the cluster agrees to the order). The
checkout gives it the day it already reads from the cluster's clock to check the card. A
plain `#[sum]` keeps one total for the whole table, and a field can have both.

Each sum gets a constant in `OrderSum`, named after its field and its index:
`OrderSum::total_pence_by_placed_on`. `tx.sum_each` reads the totals for a range of days:

```{.rust include="ch11/src/pages/stock.rs" anchor="takings"}
```

1. The sum: a `Sum<Order, Date, u128>`, whose groups are days and whose totals are `u128`s.
2. The totals from `from` on, the earliest first, seven at most. A day without orders has no
   total, so it isn't in the list.

A total is of a wider type than its field, of the same signedness: `total_pence` is a `u64`,
so its totals are `u128`s. A `u32`'s totals are `u128`s too, and those of a `u8` or a `u16` are
`u64`s (an `i16`'s are `i64`s). So at least 2^48^ rows, 281 million million of them, add up
without overflowing, whatever their values. If a total ever would pass what its type holds,
every node refuses the write that would take it there, with `Error::SumOverflow`, naming the
sum, so a total is always right. A `u128` or an `i128` can't be summed, as no type is wider for
its total. Nor can floats: their total would depend on the order they were added in, which
differs between nodes (keep money in whole pence, as the shop does).

Reading a sum costs the same however many orders there are, and orders placed at once on
different nodes don't conflict over the total they all add to: the database adds each in as
it applies it. `tx.sum` reads a whole-table sum, and `tx.sum_by` one group's total. An average
is a sum divided by a count: `tx.sum_by(OrderSum::total_pence_by_placed_on, &day)` divided by
`tx.count_by(OrderIndex::placed_on, &day)` is the day's average order.

A sum, like an index, is part of its model. Adding one to a table that already has rows is a
migration (Chapter 14), and until it finishes, reading the sum fails with
`Error::SumBuilding`. A new version can't change what a sum adds up, or how it groups: give it
a new name instead.

## How Big Can a Table Get?

Every node holds the whole database (Chapter 1, "Two Limits to Know Before You Start"), so
no table can outgrow the smallest node's disk. Within that limit, what matters is what each
page and each transaction reads:

- **Reading one row, or a page of rows, costs the same at any size.** `get`, `get_by`,
  `first_n_by` and `last_n_by` read what they return. A catalogue of a million products
  pages as fast as one of eight.
- **So does counting.** `count`, `count_by` (the rows with one key in an index) and
  `is_empty` read a number the database keeps, not the rows. `min_by` and `max_by` (SQL's
  `MIN` and `MAX`: the smallest and largest key in a range of an index) read one key.
- **Anything that reads a whole table grows with it.** `all` and a full `range` are fine for
  the products, and a mistake on a table of orders that grows every day. Chapter 8's stock
  page reads every product, which is fine for hundreds; Chapter 14 gives it an index.
- **So does adding up, with a sum.** `sum`, `sum_by` and `sum_each` read totals the database
  keeps ("Adding Up: Each Day's Takings"), not the rows they add up.
- **A transaction that scans a range conflicts with any write to its table.** A `range`, a
  `range_by` or `all` does, however small the range: in a transaction that writes, keep them
  to tables that seldom change, or read with `read` first and write only what you decided. A
  page (`first_n_by`, `last_n_by`, `first_by` and `last_by`) is a narrow read: it conflicts
  only with a write that would change what it returned. So are the rows with one key in an
  index (`all_by`, `belonging_to`), if there are fewer than a hundred.

Chapter 20 shows how to measure a cluster's disk use and start-up time as its tables grow.

## Full-Text Search over the Catalogue

A search box should find "Brown Betty teapot" from "tea", or from "brown tea". The shop
builds its own index for that: a table with a row for each word of each product, whose key
is the word and then the product:

```{.rust include="ch11/src/pure/models/word.rs" anchor="word"}
```

The key is in two parts, like a basket line's, with no id of its own. These rows are only ever
found by their words or their product, and nothing refers to one, so a surrogate key would be
a number nobody asked for, and the pair would need a unique index beside it. (It's a *join
table*, in the terms of Rails and Ecto, where such a table usually has no `id` either.)

The word comes first in the key, since that's what a search knows. The product is a `Ref`
like any other, so every node checks it, and it has an index of its own, which finds the
words a product has now when the product changes.

Because keys are in order, the rows for every word beginning "tea" (`tea`, `teapot`,
`teaspoon`) are side by side, from `("tea", 0)` up to, but not including, `("teb", 0)`.
Finding the words and the range is pure:

```{.rust include="ch11/src/pure/search.rs" anchor="words"}
```

An index you build yourself must never disagree with what it indexes. So it's kept in the
same transactions that write the products: seeding indexes each product as it inserts it, the
product form indexes the one it adds or changes, and the index changes if and only if the
product does:

```{.rust include="ch11/src/search.rs" anchor="index"}
```

1. A word it had, and no longer does. A row's key is the fields of its key, in order, as a
   tuple.
2. A word it didn't have. Words that haven't changed are left alone, so an edit to a price
   writes nothing here.

A discontinued product (Chapter 8) has no words, so discontinuing one takes it out of the
index, in the same transaction, and it's no longer found; bringing it back puts its words
back.

Searching scans each word's range and keeps the products found for every word:

```{.rust include="ch11/src/search.rs" anchor="find"}
```

1. Every key starting with this word: a range scan of the index. Ids start at 1, so an id of 0
   comes before every product with the same word.
2. Only the products found for every word so far: "brown tea" finds the Brown Betty
   teapots, not every teapot and everything brown.
3. A word's product is always there, since every node checks the reference, so `follow` needs
   no `if`.

The search page runs it as the customer types. Its input sends `search` as it changes; the
page patches its own URL to `/search?q=...`, and `handle_params` reads the query from
there, so a search can be bookmarked, and works without JavaScript too (the form is a plain
GET of the same URL):

```{.rust include="ch11/src/pages/search.rs" anchor="params"}
```

1. The query, from the page's URL.
2. The URL, changed to match what the customer typed.

And the index follows every change to the products:

```{.rust include="ch11/tests/finding.rs" anchor="search"}
```

::: {.note title="Draft"}
This is search by word prefixes, exact and unranked: no stemming ("teapots" for
"teapot"), no forgiveness of typos, no ranking by relevance. A full-text index of that kind
isn't built into haplak-db yet. For a catalogue of a few thousand products, the word index
here is quick and predictable; beyond that, the export of Chapter 15 can feed a search
engine.
:::

## Summary

Keys in order, and scans over ranges of them, do most of the work of finding things. A
catalogue page is a scan that stops (`first_n_by`), started after the last row shown (`after`,
given its key and its id) rather than at a row number, so that ties across pages are neither
skipped nor repeated; `last_n_by` is the same from the other end. An index can be of what a
function makes of a row, and leave some rows out. Reading a page or a row costs the same
whatever a table's size; reading a whole table grows with it. A sum keeps a total of a field,
for the whole table or for each key of an index, as rows are written, so each product's sales
and each day's takings are read without reading the orders. Search is a table of words the
shop keeps itself, in the same transactions that write the products, and a prefix of a word
is a range of keys.

In the next chapter, products get pictures: files kept beside the log, on every node.
