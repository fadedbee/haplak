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
3. The *primary key*\index{primary key} identifies a row: no two products have the same
   code.
4. An *index*\index{index} on a field: the products can be found and listed by price, as
   well as by code. (Some databases call it a *secondary key*.)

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
`/products/{code}`:

```{.rust include="ch03/src/pages/product.rs" anchor="product"}
```

1. The `{code}` part of the address.
2. `get` finds the row with that primary key, or `None`.
3. No such product: the page answers 404, with a message.

A product's code is a *natural* key: the shop already has it, it's unique, and it reads well
in a URL. Rows with no such key (orders, support tickets) can be numbered by the database
instead, as `AUTO_INCREMENT` and `SERIAL` columns are:\index{serial key}

```rust
#[haplak::model(table_id = 7, version = 1)]
pub struct Ticket {
    #[primary_key(serial)]
    pub id: u64,
    pub subject: String,
}

let ticket = db.write(|tx| tx.insert_serial(|id| Ticket { id, subject }))?;
```

`insert_serial` gives the new row the next number, 1, 2, 3, inside the transaction, so the
same transaction can use it (Chapter 9 names it in the order's confirmation email). A number
is never given twice, even after its row is removed. Use a natural key where there is one,
and a serial key where there isn't; but never where the key must be secret, since the next
number is easy to guess (a basket's id, which is its owner's cookie, is random, for that
reason).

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
`range`, `range_by`, `all`, `count` and `is_empty`. Writes are `insert` (which fails if the key
is taken), `update` (which fails if it isn't), `put` (either) and `delete`.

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
3. ...are inserted, each in this same transaction.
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
the log before the model is first used. The second is the seeding transaction, shortened
here to its first read, its first get and its first write (the real entry has all eight):

```json
{
  "slot": 1,
  "by": 0,
  "at": 1796575436181,
  "cmds": [
    {
      "id": {
        "node": 0,
        "inc": 1,
        "seq": 1
      },
      "key": "0-6b27db769e028d980bc5dfb9.1",
      "text": {
        "format": 2,
        "reads": [
          {
            "scan": {
              "model": 1,
              "range": {},
              "since": 1
            }
          },
          {
            "get": {
              "model": 1,
              "key": "62726f776e2d62657474792d340000",
              "version": null
            }
          }
        ],
        "writes": [
          {
            "put": {
              "model": 1,
              "key": "62616b696e672d61742d686f6d650000",
              "value": {
                "json": "{\"code\":\"baking-at-home\",\"name\":\"Baking at Home\",\"price_pence\":1800,\"stock\":1,\"description\":\"Breads, cakes and biscuits for every week of the year.\"}"
              },
              "indexes": [
                {
                  "index": "price_pence",
                  "key": "0000000000000708"
                }
              ],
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
- The first read is the `is_empty` call: a *scan* of model 1, the products, on a snapshot
  that had applied one entry (`since`). It holds only if nothing has been written to the
  table since.
- Each `insert` reads too: a `get` of the new key, with `version` `null`, meaning "there is
  no such row". An insert of a code that another transaction took first fails here.
- The write is the row, its key (`baking-at-home`, in the order-keeping encoding, as hex),
  and its index entries: `0000000000000708` is 1800, the price in pence, as eight bytes,
  which is how numbers come to sort as numbers.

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

The shop has a model, `Product`, with a primary key and an index on its price; a
catalogue page that reads that index in order; a page per product found by its key; and a first
catalogue seeded in one transaction. A transaction runs on one node's snapshot, and sends
its reads and writes to every node as one entry in the log, which every node checks in the
same order. That's why its closure may run more than once, and must have no side effects.

So far the shop runs on one node. In the next chapter, you'll run three, stop them one by
one, and see stock change on every open page as it changes anywhere.
