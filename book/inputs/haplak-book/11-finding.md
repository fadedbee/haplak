# Finding Things: Indexes, Scans and Pages

Eight products fit on one page. Eight hundred don't, and nobody scrolls through them
looking for a teapot. In this chapter the catalogue shows a page at a time, and the shop
gets a search box that finds products as the customer types. Both are built from the two
things Chapter 3 introduced, keys kept in order and scans over a range of them, plus one
new one: a scan that stops early. The stock page learns how many of each product have been
sold, from an index with an entry for every line of every order. You'll also see how big a
table can sensibly get, and what grows with it.

::: note
This chapter adds a table, so start its shop with `./run.sh --fresh`.
:::

## Indexes and Ranges

A quick reminder of what Chapter 3 set up. Every table is kept in order of its primary key,
and every index in order of its key; rows with equal keys in an index are in order of
their primary key. `range` and `range_by` read a range of a table or an index in that order. The products' price index is why the catalogue comes out cheapest first without
being sorted.

Two facts about scans matter from here on:

- **A scan reads its whole range.** `range_by(ProductIndex::price_pence, ..)` reads every
  product, even if the page only shows four.
- **A scan in a transaction covers its whole range** (Chapter 6): any write to a row in it
  makes the transaction conflict. Reads made with `read` are never checked, so they never
  conflict.

## Pagination

The first fact is the one to fix. `Tx::first_n_by` is a scan that stops: it reads the
first rows of a range, in order, and no more. The catalogue's page reads one more row than
it shows, to know whether there's another page:

```{.rust include="ch11/src/pages/product_list.rs" anchor="page"}
```

1. The rows to skip (see below), the page, and one more.
2. Drop the rows earlier pages showed.
3. If the one more is there, so is a next page.

The scan itself is in `still_sold`, which reads on past discontinued products (Chapter 8),
asking for twice as many each time, until it has as many as it wants or the range ends:

```{.rust include="ch11/src/pages/product_list.rs" anchor="still_sold"}
```

A shop that discontinued most of what it ever sold would make that loop read many rows for
each page. An index of only the products still sold would then be better; haplak-db has no
such partial index yet, so it would be a second model, kept in step in the same
transactions, as the search index below is.

Where does the next page start? Not at a row number: rows come and go between page views,
and "rows 4 to 7" would skip or repeat products as they did. Instead a page starts at a
*key*: the price where the last page ended. This is *keyset pagination*,\index{pagination}
and it costs the same on page 100 as on page 1, since the scan starts where the page does.

One wrinkle: prices aren't unique. Four products at £19.50 may straddle the end of a page.
Since rows with equal keys are in primary-key order, the page also counts how many rows at
its last price it has shown, and the next page skips that many. The cursor is that pair,
and working it out is pure:

```{.rust include="ch11/src/core/pages.rs" anchor="cursor"}
```

```{.rust include="ch11/src/core/pages.rs" anchor="tests"}
```

The cursor travels in the page's URL (`/products?after=1950&skip=2`), so a page can be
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
:::

## Many Entries per Row: What's Been Sold

The stock page now shows, beside each product, how many have been sold. The orders know:
each line of an order names its product with a `Ref` (Chapter 9). Reading every order for
every product would read the whole orders table once per product. But the database already
indexes every reference, under its path (Chapter 6), and `lines.product` has an entry for
each line: an order of a teapot and two towels has two entries, one under each product's
code. Such a *multi-valued index*\index{multi-valued index}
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
instead, in a row of its own, updated in the transaction that places each order.

## How Big Can a Table Get?

Every node holds the whole database (Chapter 1, "Two Limits to Know Before You Start"), so
no table can outgrow the smallest node's disk. Within that limit, what matters is what each
page and each transaction reads:

- **Reading one row, or a page of rows, costs the same at any size.** `get`, `get_by` and
  `first_n_by` read what they return. A catalogue of a million products pages as fast
  as one of eight.
- **Anything that reads a whole table grows with it.** `all`, a full `range`, and `count` and
  `is_empty` (which, today, read every row to count them) are fine for the products, and a
  mistake on a table of orders that grows every day. Chapter 8's stock page reads every
  product, which is fine for hundreds; Chapter 14 gives it an index.
- **A transaction that scans a large range conflicts with writes anywhere in it.** Keep the
  ranges a transaction scans small, or read with `read` first and write only what you
  decided.

Chapter 20 shows how to measure a cluster's disk use and start-up time as its tables grow.

## Full-Text Search over the Catalogue

A search box should find "Brown Betty teapot" from "tea", or from "brown tea". The shop
builds its own index for that: a table with a row for each word of each product, whose key
is the word and then the product's code:

```{.rust include="ch11/src/models/word.rs" anchor="word"}
```

The code in each key names a product, but it's a plain `String`, not a `Ref`: the one key
naming one of the shop's own rows that isn't checked. These rows are made from the product,
in the transactions that write it, so they can't name a product that isn't there, and a
check would cost an index and a lookup on every write for nothing.

Because keys are in order, the rows for every word beginning "tea" (`tea`, `teapot`,
`teaspoon`) are side by side, from `("tea", "")` up to, but not including, `("teb", "")`.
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
catalogue page is a scan that stops (`first_n_by`), started from a key rather than a row
number, with a count of equal keys already shown so that ties across pages are neither
skipped nor repeated. Reading a page or a row costs the same whatever a table's size;
reading a whole table grows with it. An index can hold many entries for one row, one for each
line of an order, so the orders naming a product are found without reading the rest. Search
is a table of words the shop keeps itself, in
the same transactions that write the products, and a prefix of a word is a range of keys.

In the next chapter, products get pictures: files kept beside the log, on every node.
