# Finding Things: Indexes, Scans and Pages

Eight products fit on one page. Eight hundred don't, and nobody scrolls through them
looking for a teapot. In this chapter the catalogue shows a page at a time, and the shop
gets a search box that finds products as the customer types. Both are built from the two
things Chapter 3 introduced, keys kept in order and scans over a range of them, plus two
new ones: a scan that stops early, and an index of only some of the rows. The stock page learns how many of each product have been
sold, from an index with an entry for every line of every order, and each day's takings, from
totals the database keeps as orders are placed. You'll also see how big a table can sensibly
get, and what grows with it.

::: note
This chapter adds a table and an index, and a field to `Order`, so start its shop with
`./run.sh --fresh`.
:::

## Indexes and Ranges

A quick reminder of what Chapter 3 set up. Every table is kept in order of its primary key,
and every index in order of its key; rows with equal keys in an index are in order of
their primary key. `range` and `range_by` read a range of a table or an index in that order.
The products' price index is why the catalogue comes out cheapest first without being sorted.

Two facts about scans matter from here on:

- **A scan reads its whole range.** `range_by(ProductIndex::price_pence, ..)` reads every
  product, even if the page only shows four.
- **A scan in a transaction covers its whole range** (Chapter 6): any write to a row in it
  makes the transaction conflict. Reads made with `read` are never checked, so they never
  conflict.

## Pagination

The first fact is the one to fix. `first_n_by` is a scan that stops: it reads the first rows
of a range, in order, and no more. But the first rows of the price index aren't what the page
wants, since some of them may be discontinued (Chapter 8), and those shouldn't show. The page
would have to read on past them, not knowing how far.

So the shop changes what the index holds. An index needn't be of a field. It can be of
whatever a function makes of the row, and a row for which the function returns `None` is left
out. `on_sale` replaces the index of every price with one of the prices of products still
sold:

```{.rust include="ch11/src/models/product.rs" anchor="on_sale"}
```

```{.rust include="ch11/src/models/product.rs" anchor="on_sale_key"}
```

`by` is the function, `key` the type of what it returns, and `optional` says that it may
return `None`. The index gets a `name`, as there's no field to name it after, so code
finds it at `ProductIndex::on_sale`. Every write to a product keeps it: discontinuing one takes
it out of the index, in the same transaction, and nothing else in the shop has to remember to.
Like everything in `core`, the function must be pure, since every node makes the same
entries from the same row.

Now the catalogue's page reads one more row than it shows, to know whether there's another
page:

```{.rust include="ch11/src/pages/product_list.rs" anchor="page"}
```

1. The part of the index after the last page's last product (see below).
2. The page, and one more.
3. If the one more is there, so is a next page.

Where does the next page start? Not at a row number: rows come and go between page views,
and "rows 4 to 7" would skip or repeat products as they did. Instead a page starts after a
*key*: the price where the last page ended. This is *keyset pagination*,\index{pagination}
and it costs the same on page 100 as on page 1, since the scan starts where the page does.

One wrinkle: prices aren't unique. Four products at £19.50 may straddle the end of a page,
so the price alone doesn't say where it ended. But rows with equal keys are in primary-key
order, so the price and the id together do, and `after` takes both. They're the page's
*cursor*:

```{.rust include="ch11/src/core/pages.rs" anchor="cursor"}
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
`first_n_by` reads only the rows it returns, but in a transaction it still covers the
whole range it was given, as a full scan would. The rows after the page are what made the
page end where it did, so a write to them must conflict too.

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

## Many Entries per Row: What's Been Sold

The stock page now shows, beside each product, how many have been sold. The orders know:
each line of an order names its product with a `Ref` (Chapter 9). Reading every order for
every product would read the whole orders table once per product. But the database already
indexes every reference, under its path (Chapter 6), and `lines.product` has an entry for
each line: an order of a teapot and two towels has two entries, one under each product's
id. Such a *multi-valued index*\index{multi-valued index}
finds the orders naming a product by reading only those.

`tx.belonging_to` reads it:

```{.rust include="ch11/src/pages/stock.rs" anchor="sold"}
```

1. The orders naming this product. `Order` names a `Product` in one field only,
   `lines.product`, so `belonging_to` knows which index to read.
2. How many of it those orders bought, which is pure:

```{.rust include="ch11/src/core/stock.rs" anchor="sold"}
```

If `Order` named products in two fields (its lines, and a free gift, say), `belonging_to` couldn't
choose between them. It fails with `Error::AmbiguousReference`, naming both, and `all_by`, given the index
you mean, says which.

The page watches the orders as well as the products, so an order placed on any node redraws
it:

```{.rust include="ch11/tests/sold.rs" anchor="sold"}
```

This reads one index range per product, and every order in it: fine for a shop's stock page,
but a shop with thousands of products and millions of orders would keep a running count
instead, in a row of its own, updated in the transaction that places each order. (A sum, next,
adds up one value per row, so it can't count each line's quantity under its own product.)

## Adding Up: Each Day's Takings

The stock page also shows the last week's takings: what each day's orders came to. Adding up
the orders whenever the page is drawn would read every order of the week, and a page showing
a year would read a year's. Instead, the database keeps the totals (as SQL's `SUM`\index{sum}
would work them out), changing them as each order is written. `Order` asks for them:

```{.rust include="ch11/src/models/order.rs" anchor="order"}
```

`#[sum(by = placed_on)]` on `total_pence` keeps a total of the orders' `total_pence` for each
key of the index `placed_on`: one total for each day. The day is a field of its own, as an
index key, like everything a transaction writes, is decided before the transaction commits
(`placed_at` is filled in only as the cluster agrees to the order). The checkout gives it the
day it already reads from the cluster's clock to check the card. A plain `#[sum]` keeps one
total for the whole table, and a field can have both.

Each sum gets a constant in `OrderSum`, named after its field and its index:
`OrderSum::total_pence_by_placed_on`. `tx.sums_by` reads the totals for a range of days:

```{.rust include="ch11/src/pages/stock.rs" anchor="takings"}
```

1. The sum: a `Sum<Order, Date, u128>`, whose groups are days and whose totals are `u128`s.
2. The totals from `from` on, the earliest first, seven at most. A day without orders has no
   total, so it isn't in the list.

A total is of the next wider type than its field, of the same signedness: `total_pence` is a
`u64`, so its totals are `u128`s, which no number of orders could fill. A `u32`'s totals are
`u64`s, and an `i16`'s are `i32`s. A `u128` or an `i128` has nothing wider, so its totals are
of its own type. Where a total could pass what its type holds (a `u16` total of `u8`s fills
after a few hundred rows), the database refuses the write that would take it there, on every
node, so a total is always right: the write fails with `Error::SumOverflow`, naming the sum. Floats can't be summed: their total would depend on the
order they were added in, which differs between nodes (keep money in whole pence, as the shop
does).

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
- **So does adding up, with a sum.** `sum`, `sum_by` and `sums_by` read totals the database
  keeps ("Adding Up: Each Day's Takings"), not the rows they add up.
- **A transaction that scans a large range conflicts with writes anywhere in it.** A page
  (`first_n_by`, `last_n_by`, `first_by` and `last_by`) is a narrow read: it conflicts only
  with a write that would change what it returned. A full `range`, or `all`, conflicts with
  a write anywhere in its range: keep those small in a transaction that writes, or read with
  `read` first and write only what you decided.

Chapter 20 shows how to measure a cluster's disk use and start-up time as its tables grow.

## Full-Text Search over the Catalogue

A search box should find "Brown Betty teapot" from "tea", or from "brown tea". The shop
builds its own index for that: a table with a row for each word of each product, whose key
is the word and then the product's id:

```{.rust include="ch11/src/models/word.rs" anchor="word"}
```

The key is in two parts, with no id of its own. These rows are only ever found by their
words, and nothing refers to one, so a surrogate key would be a number nobody asked for, and
the pair would need a unique index beside it. (It's a *join table*, in the terms of Rails
and Ecto, where such a table usually has no `id` either.)

The id in each key names a product, but it's a plain `u64`, not a `Ref`: the one key
naming one of the shop's own rows that isn't checked. These rows are made from the product,
in the transactions that write it, so they can't name a product that isn't there, and a
check would cost an index and a lookup on every write for nothing.

Because keys are in order, the rows for every word beginning "tea" (`tea`, `teapot`,
`teaspoon`) are side by side, from `("tea", 0)` up to, but not including, `("teb", 0)`.
Finding the words and the range is pure:

```{.rust include="ch11/src/core/search.rs" anchor="words"}
```

An index you build yourself must never disagree with what it indexes. So it's kept in the
same transactions that write the products: seeding indexes each product as it inserts it,
the product form's routes index a new product and *re*index a changed one, and the index
changes if and only if the product does:

```{.rust include="ch11/src/search.rs" anchor="index"}
```

A discontinued product (Chapter 8) has no words, so discontinuing one reindexes it, in the
same transaction, and it's no longer found; bringing it back puts its words back.

Searching scans each word's range and keeps the products found for every word:

```{.rust include="ch11/src/search.rs" anchor="find"}
```

1. Every key starting with this word: a range scan of the index.
2. Only the products found for every word so far: "brown tea" finds the Brown Betty
   teapots, not every teapot and everything brown.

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
function makes of a row, and leave some rows out. Reading a page or a row costs the same whatever a table's size;
reading a whole table grows with it. An index can hold many entries for one row, one for each
line of an order, so the orders naming a product are found without reading the rest. A sum
keeps a total of a field, for the whole table or for each key of an index, as rows are
written, so the takings of each day are read without reading the orders. Search
is a table of words the shop keeps itself, in
the same transactions that write the products, and a prefix of a word is a range of keys.

In the next chapter, products get pictures: files kept beside the log, on every node.
