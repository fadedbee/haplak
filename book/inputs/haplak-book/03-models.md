# Models, Tables and Transactions

A shop needs something to sell. In this chapter, Kettle & Crumb gets its catalogue: a
`Product` model, a table of products in its database, a page listing them cheapest first,
and a page for each. Along the way you'll see how Haplak's database reads and writes, what
a transaction sends to the other nodes (and why it sends its *reads*), and why the code
that decides what to write must never do anything else.

## Your First Model: `Product`

A model is a Rust struct whose values the database keeps in a table, one row per struct
instance. Make a module for the shop's models, `src/models/`, and put the first one in
`src/models/product.rs`:

```{.rust include="ch03/src/models/product.rs" anchor="product"}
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

```{.rust include="ch03/src/models/product.rs" anchor="price"}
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

```{.rust include="ch03/src/core/paths.rs" anchor="routes"}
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
`src/core/catalogue.rs`:

```{.rust include="ch03/src/core/catalogue.rs" anchor="first"}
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

The shop seeds as each node starts. The router is built once per node, with the database
open, so `router` calls `seed` first:

```{.rust include="ch03/src/lib.rs" anchor="seeding"}
```

Run the shop, and the node seeds its catalogue:

```console
$ ./run.sh
...
n0 | seeded the catalogue with 8 products
n0 | serving http://127.0.0.1:8080
```

Stop it and run it again, and it says nothing about seeding: the table isn't empty, so the
closure returns 0 without writing.

::: {.note title="Draft"}
`router` is not the natural home for start-up work: `haplak::App` should offer a hook that
runs once the database is open (an `on_start`, say). Until it does, seeding happens here.
:::

## Looking at the Data

The products are on the page, but what's in the database? With another framework you'd open
the database server's prompt and type some SQL. There's no server here, so the shop's own
binary has a prompt instead, the *console*.\index{console} It reads a stopped node's
database, so stop the shop with Ctrl-C, and ask it something:

```console
$ cargo run -q -- console --config .haplak/dev/n0.json
Reading only. Type help for the commands.
shop> tables
table     version  rows
--------  -------  ----
NodeCode  1        1
Product   1        8
Sequence  1        1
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
line, and each entry holds the transaction as text. With *jq*, this shows the transactions
decoded:

```console
$ jq '.cmds[].text |= fromjson' .haplak/dev/n0/log/0.jsonl
```

The first entry (slot 0) records the definition of `Product`, which the database adds to
the log before the model is first used, and the second records which models this node's code
knows (Chapter 14 uses it). The third is the seeding transaction, shortened here to three of
its reads and two of its writes (the real entry has all eight products):

```json
{
  "slot": 2,
  "by": 0,
  "at": 1797492144954,
  "cmds": [
    {
      "id": {
        "node": 0,
        "inc": 1,
        "seq": 2
      },
      "key": "0-c585ab44cf7ebb2cdea13e02.1",
      "text": {
        "format": 5,
        "reads": [
          {
            "count": {
              "model": 1,
              "seen": 0
            }
          },
          {
            "get": {
              "model": 65500,
              "key": "00000001",
              "version": null
            }
          },
          {
            "get": {
              "model": 1,
              "key": "0000000000000001",
              "version": null
            }
          }
        ],
        "writes": [
          {
            "put": {
              "model": 1,
              "key": "0000000000000001",
              "value": {
                "json": "{\"id\":1,\"code\":\"brown-betty-4\",\"name\":\"Brown Betty teapot, four cups\",\"price_pence\":2400,\"stock\":6,\"description\":\"The classic round teapot, in red clay with a brown glaze.\"}"
              },
              "indexes": [
                {
                  "index": "code",
                  "key": "62726f776e2d62657474792d340000"
                },
                {
                  "index": "price_pence",
                  "key": "0000000000000960"
                }
              ],
              "model_version": 1
            }
          },
          {
            "put": {
              "model": 65500,
              "key": "00000001",
              "value": {
                "json": "{\"model\":1,\"next\":9}"
              },
              "model_version": 1
            }
          }
        ]
      }
    }
  ]
}
```

- `by` is the node that proposed the entry, and `at` the time it did, in milliseconds.
- The first read is the `is_empty` call: a *count* of model 1, the products, which saw none.
  It holds only if there are still none when the entry is checked.
- Model 65500 is the database's own: the table of counters that serial keys come from. The
  transaction read the products' counter (`version` `null` means "there is no such row",
  since no product had been numbered yet), and its last write leaves the counter at 9, the
  next product's id.
- Each insert reads too: a `get` of the new key, which must not be there.
- The other write is a product's row, its key (the id, 1, as eight bytes in hex) and its index
  entries. `62726f...` is `brown-betty-4`, in the order-keeping encoding, and
  `0000000000000960` is 2400, the price in pence, which is how numbers come to sort as
  numbers. As each node applies the entry, it checks that no other row has the same key in a
  unique index, so a code that another transaction took first is refused here.

::: {.note title="Draft"}
The transaction is JSON held in a JSON string, so the row's JSON is escaped twice, and
keys are shown as hex. Making the log readable as it stands is planned; this section will
be revised when it is.
:::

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

## The `core` Directory, and Why Purity Matters

The shop keeps some code in `src/core/`: the routes, the brewing guide and now the first
catalogue. Code there is *pure*:\index{pure code} it doesn't touch files, the network, the
clock or randomness. Its results depend only on its arguments.

That matters twice over. Pure code is easy to test: its tests need no running node, and
they take microseconds:

```{.rust include="ch02/src/core/brewing.rs" anchor="tests"}
```

And pure code is what a transaction's closure is made of. A closure built from pure
functions, reading only through `tx`, decides the same thing every time it runs on the same
snapshot, which is exactly what retrying needs. Keeping the shop's rules in `core` keeps
them that way as the shop grows.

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
