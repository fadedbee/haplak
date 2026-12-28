# Models, Tables and Transactions

A shop needs something to sell. In this chapter, Kettle & Crumb gets its catalogue: a
`Product` model, a table of products in its database, a page listing them cheapest first,
and a page for each. Along the way you'll see how Haplak's database reads and writes, what
a transaction sends to the other nodes (and why it sends its *reads*), and why the code
that decides what to write must never do anything else.

## Your First Model: `Product`

A model is a Rust struct whose values the database keeps in a table, one row per struct
instance. Make a module for the shop's models, `src/pure/models/` (the end of this chapter
says why it's in `pure`), and put the first one in `src/pure/models/product.rs`:

```{.rust include="ch03/src/pure/models/product.rs" anchor="product"}
```

1. `#[haplak::model]` makes the struct a model. Its `table_id` names its table, for good:
   the name `Product` may change, but the table id may not, and no other model of the shop
   may use it. `version` is the shape of its fields; Chapter 14 changes it.
2. The database stores each row as JSON, for now, through `serde`, so add it to
   `Cargo.toml`: `serde = { version = "1", features = ["derive"] }`.
3. The *primary key*\index{primary key} identifies a row, for as long as the row exists. This
   one is a number the database gives each product as it's added (`serial`). "Natural Keys
   and Surrogate Keys", below, explains why it isn't the code.
4. A *unique index*\index{unique index}: no two products have the same code, and a product
   can be found by it.
5. An ordinary *index*\index{index}: the products can be found and listed by price too, and
   any number may share one. (Some databases call an index a *secondary key*.)

A model is told to the database when it opens, in the list that `models()` in `lib.rs`
returns:

```{.rust include="ch03/src/lib.rs" anchor="models"}
```

(The `// haplak: models` comment is a marker for tools that add models to the shop: leave
it where it is.)

A price is shown in the way of the viewer's own language (`£24.00` in British English), so
the model gives its price as a `Money`, which the templates format:

```{.rust include="ch03/src/pure/models/product.rs" anchor="price"}
```

::: note
Every node holds the whole database, as Chapter 1 warned in "Two Limits to Know Before You
Start", so it must fit on each node's disk. A catalogue of eight products, or eighty
thousand, is nothing. Chapter 11 shows how to estimate when a table becomes large.
:::

## Primary Keys, Indexes and Key Order

Every table is kept in the order of its primary key, and every index in the order of its
key. The database orders keys by their bytes, encoded so that the order is the one you'd
expect: numbers sort as numbers (9 before 10), and strings sort by their characters'
codes, so `"Zebra"` comes before `"apple"`. When you list a table, or part of an index, you
get its rows in that order, without sorting them yourself.

That's why the price has an index. The catalogue page wants the products cheapest first,
and the price index already holds them in that order. `range_by` reads a range of an index;
`..` is the whole of it:

```{.rust include="ch03/src/pages/product_list.rs" anchor="products"}
```

1. `read_async` reads on a snapshot of this node's database, on a thread that may wait,
   so the page's own task never blocks. `Freshness::Local` means "whatever this node has
   already applied".
2. Every product, in order of `price_pence`.
3. If the database can't be read, the page answers 503. The `unavailable` function makes
   that refusal, for every page:

```{.rust include="ch03/src/pages/mod.rs" anchor="unavailable"}
```

The page's struct is `ProductList`, not `Products`, so that it can't be mistaken for the
model: a `Product` is one row of the table, and `ProductList` is the page that lists them.
(A single product's page, below, is `ProductPage`, for the same reason.)

The page's template lists them, each linking to its own page:

```{.html include="ch03/templates/product_list.heex"}
```

`:for` repeats the `<li>` for each product, and `:key` tells haplak-view which `<li>` is
which, so that when a product's stock changes (as it will, live, in the next chapter) only
that line is sent to the browser. The stock is a message with a plural, as the brewing
guide's minutes were:

```{.ini include="ch03/locales/en-GB/app.ftl" anchor="stock"}
```

A product's own page finds its row by the primary key, taken from the page's URL,
`/products/{id}`:

```{.rust include="ch03/src/pages/product.rs" anchor="product"}
```

1. The `{id}` part of the address, as a number. Anything that isn't a number becomes 0, which
   is no product's id, since they start at 1.
2. `get` finds the row with that primary key, or `None`.
3. No such product: the page answers 404, with a message.

## Natural Keys and Surrogate Keys

Every product already has a code that no other product shares, printed on its label. So why
give it an id as well?

The code is a *natural key*:\index{natural key} it identifies the product, and it means
something outside the database. The id is a *surrogate key*:\index{surrogate key} a key made
up only to identify the row, standing in for the natural one (a surrogate is a
substitute). Product 7 isn't the seventh of anything that matters. Its id means "this row",
and nothing else, and that's what makes it a good key:

- **It never has to change.** Someone will notice one day that a label should have said
  `brown-betty-4`, not `brown-bety-4`. Correcting a product's code is an ordinary change to
  one field. But a row's primary key can't change, even in a migration (Chapter 14): were the
  code the key, correcting it would mean a new row, and changing every basket and order that
  names the old one.
- **Everything that names the row stays right.** Baskets, orders and the search index will
  all hold a product's id, and so does its address, so a link someone has shared goes on
  working after the code is corrected.
- **It's small and simple.** It's one number, even where the natural key is a long email
  address, or three fields together, and everything that names the row holds that number.

If you've used Rails, Django or Phoenix, you've used surrogate keys all along: each gives a
model an `id` column unless you tell it not to. Haplak never adds a field you didn't write,
so here you declare the `id` yourself.

**The natural key still needs to be unique.** When it was the primary key, that came free.
Now nothing would stop two products having the same code but the line that says so,
`#[index(unique)]`. Forgetting it is the classic mistake with surrogate keys, so make it a
habit: whatever would have been the primary key gets a unique index. The index also finds a
product by its code, with `tx.get_by(ProductIndex::code, "glass-teapot")`. (A shop that
wanted the code in its addresses, `/products/glass-teapot`, could use that in `mount`. It
would be giving up links that outlive a correction.)

`serial`\index{serial key} numbers the rows 1, 2, 3, as MariaDB's `AUTO_INCREMENT` and
PostgreSQL's `SERIAL` do. `tx.insert_serial` gives a new row the next number inside the
transaction that inserts it, so the same transaction can use the number (you'll see it below,
as the catalogue is seeded). A number is never given twice, even after its row is removed.
It has two costs to know about:

- **The next number is easy to guess,** and the latest says how many there are. That's fine
  for a catalogue anyone can read. A page that isn't for everyone must check who's asking, as
  an order's does (Chapter 9). And where knowing the key is what lets you in, a number won't
  do: a basket's id, which its owner's cookie carries, is 16 random bytes (Chapter 6). That's
  the other common kind of surrogate key, and UUIDs are its best-known form.
- **Inserts into one serial table take turns,** since each takes the next number (Chapter 9).
  No shop adds products fast enough to notice.

::: tip
**A natural key is sometimes still better.** Chapter 10 keeps a row for each scheduled task,
whose key is the name the shop's own code calls it by, `low-stock-report`. Nobody will
correct it and no other row names it, so an id would only be a second name for the same row.
:::

## The Pages' Routes

Add both pages to the routes, and their URLs to `paths.rs`:

```{.rust include="ch03/src/pure/paths.rs" anchor="routes"}
```

```{.rust include="ch03/src/pages/mod.rs" anchor="routes"}
```

## Reading and Writing: `db.read` and `db.write`

Everything you do with the database goes through two methods (and their `_async`
versions, for pages):

`db.read(freshness, |tx| ...)`\index{read}
:   Runs the closure on a snapshot of this node's database, and returns what it returns.
    Nothing it does can change anything: a write inside it fails.

`db.write(|tx| ...)`\index{write}
:   Runs the closure as a *transaction*: what it reads and what it writes become one entry
    in the log, which every node checks and applies in the same order. It returns once the
    transaction has been applied on this node, so a read here afterwards sees it.

Inside both, `tx` offers the same reads: `get`, `get_by` (by a unique index),
`range`, `range_by`, `all`, `count`, `is_empty`, and `first` and `last` (the rows with the
smallest and the largest key). Writes are `insert` (which fails if the key
is taken), `insert_serial` (an insert that gives the row its number), `update` (which fails
if the key isn't there), `put` (either) and `delete`.

A read asks for a *freshness*:\index{freshness}

- `Freshness::Local`: whatever this node has applied. Instant, and on one node, always up
  to date.
- `Freshness::AtLeast(slot)`: at least everything up to a point in the log, such as the
  slot a user's last write committed at. A page keeps that in the session, so a customer
  who changes something on one node and lands on another still sees their own change.
  It never sends a message of its own, so it takes no round trips: if this node has
  already applied that slot it reads at once, and if not it waits for the slot to arrive
  in the ordinary way (usually a few milliseconds), giving up after the write timeout if
  this node is cut off from the others.
- `Freshness::Latest`: everything any node had accepted when the read began. It costs
  a round trip to the other nodes.

With one node, they're all the same. Chapter 4, with three, is where they differ.

## Seeding the First Catalogue

The shop opens with eight products. Their details are plain data, so they're pure code, in
`src/pure/catalogue.rs`:

```{.rust include="ch03/src/pure/catalogue.rs" anchor="first"}
```

Writing them is the shop's first transaction:

```{.rust include="ch03/src/seed.rs" anchor="seed"}
```

1. Is the products table empty? This is a read, and the transaction remembers it.
2. Only if it is, the first products...
3. ...are inserted, each in this same transaction. `insert_serial` calls the closure with the
   row's new id, and `..product` takes every other field from the product.
4. `write` returns once the transaction has been decided and applied. Its `value` is what
   the closure returned.

The shop seeds as each node starts. `App::on_start` gives the app work to do then, once the
node's database is open and before its pages are served:\index{on\_start@\texttt{on\_start}}

```{.rust include="ch03/src/lib.rs" anchor="app"}
```

The work is a function, given the node's `Context`, which calls `seed`:

```{.rust include="ch03/src/lib.rs" anchor="on_start"}
```

Every node runs it, every time it starts, which is why `seed` must do nothing when the
catalogue isn't empty. An error stops the node from starting, with the error's message.

Run the shop, and the node seeds its catalogue:

```console
$ ./run.sh
...
n0 | seeded the catalogue with 8 products
n0 | serving http://127.0.0.1:8080
```

Stop it and run it again, and it says nothing about seeding: the table isn't empty, so the
closure returns 0 without writing.

## Looking at the Data

The products are on the page, but what's in the database? With another framework you'd open
the database server's prompt and type some SQL. There's no server here, so the shop's own
binary has a prompt instead, the *console*.\index{console} It reads a stopped node's
database, so stop the shop with Ctrl-C, and ask it something:

```console
$ cargo run -q -- console --config .haplak/dev/n0.json
Reading only. Type help for the commands.
shop> tables
table       version  rows
----------  -------  ----
KnownModel  1        3
Product     1        8
Sequence    1        1
shop> last 2 Product
id  code             name             price_pence  stock  description
--  ---------------  ---------------  -----------  -----  ------------...
8   linen-tea-towel  Linen tea towel  900          20     Dries a teap...
7   the-bread-book   The Bread Book   2200         3      Sourdough fr...

2 rows, and more
shop> first 1 Product price_pence 1000..
id  code            name            price_pence  stock  description
--  --------------  --------------  -----------  -----  --------------...
6   baking-at-home  Baking at Home  1800         1      Breads, cakes ...

1 row, and more
```

(The descriptions are cut shorter here, to fit the page.) `Product` is yours, and the other two are Haplak's own (`Sequence` holds the counters that
serial keys come from). The commands ask what your code can: `get Product 1` finds a row by its
key, `first` and `last` read from either end of the table, or of an index if you name one,
`count` counts, and `describe Product` lists a model's fields and indexes. A range is written
as in Rust, so `1000..` is every price from £10 up.

It only reads, so you can't break anything with it. To ask one thing, put it after
`console`, as in `console --config .haplak/dev/n0.json count Product`. Chapter 22 adds the same
to the shop's own pages, for a node that's running.

## Optimistic Transactions: What the Log Carries

When three nodes start together (Chapter 4), every one of them runs `seed`, and every one
finds the table empty. Which of them writes the catalogue? Exactly one, and this is why
transactions carry their reads.

The closure runs on one node, against that node's own snapshot, without locking anything:
this is an *optimistic*\index{optimistic transactions} transaction. When it finishes,
nothing has been written yet. Instead, the node sends the other nodes a record of the
transaction: what it read (and which version of each thing it saw), and what it wants to
write. That record becomes one entry in the log. Every node takes the log's entries in the
same order, and for each one checks its reads: is everything it read still as it was? If
so, the node applies its writes. If not, every node rejects it, and the node that sent it
runs the closure again, on a newer snapshot.

So when three nodes seed at once, the first entry to be decided commits. The others read
an empty table which, by the time they're checked, isn't empty any more, so they're
rejected. Each of those nodes runs its closure again, finds eight products, and returns 0
without writing anything.

You can read the log for yourself. Each node keeps it in `.haplak/dev/n0/log/`, one entry a
line, and the console's `log` command\index{console!log@\texttt{log}} decodes it. With the
shop stopped:

```console
$ cargo run -q -- console --config .haplak/dev/n0.json
Reading only. Type help for the commands.
shop> log
slot  by  at                        commands
----  --  ------------------------  ------------------------------------
0     n0  2026-12-27T10:47:06.793Z  define Product, KnownModel, Sequence
1     n0  2026-12-27T10:47:06.796Z  writes KnownModel (3)
2     n0  2026-12-27T10:47:06.799Z  writes Product (8), Sequence

log SLOT shows one in full: log 2
```

Each entry fills one *slot*\index{slot} of the log. The first (slot 0) records the definitions
of `Product` and of Haplak's own two models, which the database adds to the log before they
are first used, and the second records which models this node's code knows, a row for each
(Chapter 14 uses them). The third is the seeding transaction, shortened here to its first two products (its
rows are cut short too, to fit the page):

```console
shop> log 2
slot 2, proposed by n0 at 2026-12-27T10:47:06.799Z
command 2
  reads:
    count Product: 0
    get Sequence 1: absent
    last 1 Product: none
    get Product 1: absent
    get Product 2: absent
    ...
  writes:
    put Product 1 (model version 1)
      {"id":1,"code":"brown-betty-4","name":"Brown Betty teapot, four cups"…
      index code brown-betty-4, index price_pence 2400
    put Product 2 (model version 1)
      {"id":2,"code":"brown-betty-6","name":"Brown Betty teapot, six cups",…
      index code brown-betty-6, index price_pence 2800
    ...
    put Sequence 1 (model version 1)
      {"model":1,"next":9}
```

- Node 0 proposed the slot, at the time shown. A slot can hold several commands, each one
  transaction; this one holds one, the log's command 2.
- The first read is the `is_empty` call: a *count* of the products, which saw none. It
  holds only if there are still none when the entry is checked.
- `Sequence` is the database's own table of the counters that serial keys come from. The
  transaction read the products' counter, which was absent, since no product had been
  numbered yet. Without a counter, the first id comes after the largest in the table, so it
  read the table's last row too, and there was none. Its last write leaves the counter at 9,
  the next product's id.
- Each insert reads too: a `get` of the new key, which must be absent. A read that finds a
  row says which command last wrote it (`written by command 2`), and holds only if no
  command has written it since.
- Each product's write is its row, as JSON, and its index entries: its `code`, and its
  price in pence. As each node applies the entry, it checks that no other row has the same
  key in a unique index, so a code that another transaction took first is refused here.

Keys are shown as you'd type them in the console (`get Product 1`). In the log itself they
are bytes, in an order-keeping encoding: 2400 is eight bytes, big-endian, which is how
numbers come to sort as numbers, and `brown-betty-4` is its UTF-8 bytes and an end marker.
`log 2 --json` gives the same as JSON, for *jq*, and `log 2..5` a range of slots. The files
are JSON too, an entry a line, with each transaction as written, so
`jq . .haplak/dev/n0/log/0.jsonl` reads them; the console adds the models' names and the keys
as you'd type them.

::: {.sidebar .rustaceans title="Why not lock rows, as other databases do?"}
A database server locks the rows a transaction touches, so another transaction waits. That
works because there is one server. Here, the transaction runs on one node, and every other
node must reach the same decision about it without asking anyone. Checking reads against
the log's order is a rule every node can apply alone, and get the same answer. The price is
that transactions that read and write the same rows run again rather than wait; Chapter 6
shows when that matters.
:::

## Why a Transaction's Closure Must Have No Side Effects

The closure you give `write` may run more than once: again after a conflict, as you've just
seen, and once more on an up-to-date snapshot before a refusal is reported, so that a node
that had fallen behind never refuses on old data. So the closure must do nothing but read
and decide what to write. It mustn't send an email, call a payment provider, write a file
or print. If it did, a retried transaction would do those things twice, or do them for a
transaction that never committed.

Do those things after `write` returns, when the transaction has committed. Chapter 9 sends
order confirmations this way, through an outbox that the database itself keeps.

::: {.sidebar .webdevs title="Why is the closure FnMut?"}
`write` takes `impl FnMut(&mut Tx) -> Result<T, Error>`: a closure it may call several
times, which may change what it captured. That's how the signature tells you it may run
more than once. Return `Err` from it (for example `Err(haplak::db::refused("sold-out"))`)
and nothing is sent to the log.
:::

## The `pure` Directory, and Why Purity Matters

The shop keeps some code in `src/pure/`: the routes, the brewing guide, the model and now
the first catalogue. Code there is *pure*:\index{pure code} it doesn't touch files, the
network, the clock or randomness. Its results depend only on its arguments.

There's a simple test for what belongs there. If you could work out the answer with pen and
paper, knowing only the arguments, put it in `pure`. The rest of the shop gathers, lets pure
code decide, and then acts. In Chapter 9, the checkout page reads the clock, passes today's
date to a pure function that says whether the card is good, and then saves the order.

Models are pure too: they say what is stored, and storing it is someone else's job.

Purity matters twice over. Pure code is easy to test: its tests need no running node, and
they take microseconds:

```{.rust include="ch02/src/pure/brewing.rs" anchor="tests"}
```

And pure code is what a transaction's closure is made of. A closure built from pure
functions, reading only through `tx`, decides the same thing every time it runs on the same
snapshot, which is exactly what retrying needs. Keeping the shop's rules in `pure` keeps
them that way as the shop grows.

Two tools keep `pure` honest. `cargo clippy` reports pure code that reads the clock or a file,
by the list in the shop's `clippy.toml`. `haplak check-pure`\index{haplak check-pure} reports
pure code that names any of the shop outside `pure`, or a library it doesn't know to be pure.
It also gives a hint, which is not an error, when a file outside `pure` uses nothing impure and
could move in.

## Seeing It Work

Run `./run.sh`, and browse to <http://127.0.0.1:8080/products>. The linen tea towel comes
first, at £9.00, and the cast-iron kettle last. Follow a product's link to its page, then
try an address that isn't a product, such as `/products/coffee-maker`, for the 404 page.

The test does the same, and checks that seeding a second time writes nothing:

```{.rust include="ch03/tests/smoke.rs" anchor="catalogue"}
```

## Summary

The shop has a model, `Product`, and a catalogue page that lists the products in the order
of an index on their price. Each product has a surrogate key, a number that means nothing but
"this row" and never changes, by which its own page finds it; and its natural key, the code
on its label, has a unique index. A first catalogue is seeded in one transaction. A
transaction runs on one node's snapshot, and sends its reads and writes to every node as one
entry in the log, which every node checks in the same order. That's why its closure may run
more than once, and must have no side effects. The console shows what's in a stopped node's
database, without code.

So far the shop runs on one node. In the next chapter, you'll run three, stop them one by
one, and see stock change on every open page as it changes anywhere.
