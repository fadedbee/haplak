# Baskets, Stock and Concurrency

Customers can look at Kettle & Crumb's catalogue, but they can't buy anything. In this
chapter they get baskets. Putting a product in a basket holds it, so nobody else can have it
while it's there, and putting it back frees it. Then comes the moment every shop with a
cluster must get right: two customers, on two nodes, reaching for the last copy of a book at
the same instant. You'll see that exactly one gets it, why, and what the other is told.

## What a Basket Holds

A basket\index{basket}\index{cart|see{basket}} is a row in a table of its own, the baskets
table, found by an id. What's in it is a table of its own too, the basket lines table: a
row for each product in each basket.

```{.rust include="ch06/src/pure/models/basket.rs" anchor="basket"}
```

1. A line's primary key is two fields: its basket and its product. The key is the pair, so a
   basket has one line for each product, and there's no number to invent for a line.
2. Deleting a basket deletes its lines, in the same transaction: a *cascade*.
3. The product the line holds: a reference to a row of the products table.
4. The database keeps a total of `quantity` for each product, over every basket: how many of
   it baskets hold. It's kept with the basket lines, as an index is, and brought up to date by
   every transaction that changes a line. No row has a field for it, the product's included.
   Reading it reads one number, however many baskets there are.

A basket has nothing of its own yet but its id: Chapter 10 gives it a deadline. It's a row
all the same, so that each line can name it, and so that deleting it deletes them.

Every field of both tables holds one value: a string, a number, a reference. Nothing is a
list inside a row. That's *first normal form*,\index{first normal form} the shape every
table in this book keeps, and it's why a basket's lines are rows: each can be read, written,
counted, totalled and watched on its own, and any basket's line for a product is one key
away. Adding both tables to the shop is two more lines in `models()`.

::: note
A basket could instead hold its lines as a `Vec` inside its row: the database would store
it, nested structs and all. That makes a basket one row to read and write, but it hides the
lines from everything that works on rows: totals, rules, references, watches. Appendix H
weighs both shapes, and says when a list inside a row might still be worth it.
:::

## Stock That Counts What Baskets Hold

A product's `stock` is how many the shop has: on its shelves, or in baskets. Putting a
teapot in a basket doesn't change it; buying the teapot will (Chapter 9). How many are left
to put in a basket is the stock, less what baskets hold. Until this chapter no basket held
anything, so the two were the same, and Chapters 4 and 5 stand as they are.

One rule keeps it honest: baskets may never hold more than the shop has. It's declared on
the field it bounds:

```{.rust include="ch06/src/pure/models/product.rs" anchor="stock"}
```

`#[at_least]`\index{bound} names the total kept with the basket lines for each product. Every
node checks it, as it checks a reference: a transaction that would leave a product's stock
below what its basket lines hold is refused, whichever side it changes. Putting one more
teapot in a basket when baskets already hold them all is refused; so is a stock take that
would count fewer teapots than baskets hold. Nothing your code forgets to check can break
it. (`#[at_most]` is its opposite, for a field that may never be more than a total: what's
been refunded of an order, say, and its payments.)

### A View of a Product

Pages want both numbers: the stock, and what's left to buy. A *view*\index{view} puts them
together:

```{.rust include="ch06/src/pure/models/stock.rs" anchor="stock"}
```

1. A view of the products table: read and watched by a product's id, as a product is, but
   nothing is stored for it.
2. The basket lines' total for this product, read with the row.
3. Worked out as the view is read, from the fields before it, each called by its name. It
   can't go below zero: the bound promises that `held` is never more than `stock`.

A `Stock` is a product, and more: its product's fields and methods are its own, so a page
writes `stock.name` and `stock.price()`, and `stock.available` beside them. Reading
one is reading the row and one total: one small lookup more than reading the product, however
many baskets there are. Nothing stores `held` or `available` in a row, so neither can ever
disagree with the baskets.

The view gets a line in `models()` too, `.view::<models::Stock>()?`, after the tables. The
shop's pages would work without it: it's there for the console (Chapter 3), which then lists
the view beside the tables, and answers `get Stock 1` with the stock, what baskets hold and
what's left.

### Naming Another Table's Row

A basket line is the first row that names a row of another table: it names a product, and a
basket. It names each by its key, but not as a plain `u64` or `String`. Its product is a
`Ref<Product>`, a *checked reference*\index{checked reference}\index{reference} to a row of
the products table: what SQL calls a *foreign key*,\index{foreign key} enforced by every
node. It's stored exactly as the id (`1` in the line's JSON), so it costs nothing on disk,
and two things follow from its type.

The compiler won't let it be used for any other table. That matters most with surrogate
keys, which all look alike. From Chapter 9 the shop has orders, numbered 1, 2, 3 as its
products are. With a plain `u64`, this would compile, and for product 7 it would quietly
find order 7, which has nothing to do with it:

```rust
let wrong = tx.get::<Order, _>(&line.product)?;
```

With a `Ref<Product>`, it's refused:

```text
error[E0308]: mismatched types
   expected `&u64`, found `&Ref<Product>`
```

And every node checks that it names a product that exists. A transaction that would leave
a line naming a product that isn't there is refused, and so is deleting a product while a
line names it. So following a line to its product can't come up empty:
`tx.follow(&line.product)` gives a `Product`, not an `Option<Product>`, and the basket page
has no "what if it's gone?" branch to write. In SQL terms, it's a `FOREIGN KEY` with
`ON DELETE RESTRICT`; the line's basket is one with `ON DELETE CASCADE`. The database indexes
every reference, so checking costs one lookup, not a scan of the lines.

There's one way to make a `Ref`: `Ref::of(&product)`, from a row you've read. There's no
`Ref::new(id)`, so an id that came from outside, from a form or an address, becomes a
reference only after the database has confirmed it, by reading the product it names. Until
then it's a plain key, or an `Id<Product>`: a reference nothing has checked, which
`Id::new(id)` makes. Following an `Id` gives an `Option`, since nothing promises its row
is there. A line's key is made of `Id`s, `(Id<Basket>, Id<Product>)`, so a line is looked up
with ids from outside, and a row's own key is never a promise.

::: {.sidebar .rustaceans title="What a Ref is"}
`Ref<M>` holds an `Id<M>`, which holds `M`'s primary key and a `PhantomData<fn() -> M>`. So
it's as cheap as the key, and `Send`, `Sync` and `Copy` whenever the key is, whatever `M`
is. Its traits are written by hand for that reason: a derive would require `M: Clone` and
so on. There's no `From<u64>` either, since `7.into()` could then become a reference to any
table. `tx.follow` is one method for both kinds of reference, through a sealed
trait whose associated type is `M` for a `Ref` and `Option<M>` for an `Id`. The ways out
are plain to see in review: `r.key()` gives the bare key (for an address, say), and
`r.id()` gives an unchecked `Id`, to compare with a key from outside.
:::

The rules for a line are pure:

```{.rust include="ch06/src/pure/basket.rs" anchor="lines"}
```

Who owns a basket? The shop has no accounts until Chapter 7, so a basket belongs to a
*session*:\index{session} the visitor's browser carries the basket's id in the session
cookie. The cookie is signed with the cluster's secret, so every node accepts it and
nobody can forge another's, and every node sees the same basket, since every node holds
the whole database.

The basket's id is a surrogate key (Chapter 3), but not a serial one. Baskets come and go by
the minute, so a counter would make every new one queue, and an id used as a secret mustn't
be the next number after somebody else's. It's 16 random bytes instead, made when the visitor
first puts something in a basket.

## Putting a Product in the Basket

Putting a product in a basket is one transaction, which writes one line:

```{.rust include="ch06/src/baskets.rs" anchor="add"}
```

1. A new basket: its row, so the line can name it.
2. The line's key: the basket's id and the product's.
3. One more in the line. Nothing here checks the stock: the bound does, and refuses the
   write with `Error::BelowSum` if baskets already hold every one the shop has.
4. The transaction is decided and applied before `add` returns.

Notice what it doesn't write: the product's row. The teapot never leaves the stock; the
basket holds it. As the line is written, the database adds one to the basket lines' total for
the teapot.

Putting one back is the same, the other way:

```{.rust include="ch06/src/baskets.rs" anchor="remove"}
```

1. The ids come from the session and the basket page, so `Id::new` makes the key: unchecked,
   as any key from outside is.
2. The last one out: the line goes. Nothing goes back on a shelf, since it never left.

A live page can't set a cookie: its updates travel over a WebSocket, which has no headers
to put one in. So the product page's "Put one in the basket" button is a plain HTML form,
`<.form action={paths::add_to_basket()}>`, which the browser posts to a plain HTTP route,
the shop's first, in `src/web.rs`:

```{.rust include="ch06/src/web.rs" anchor="add"}
```

1. The session from the request's cookie: the visitor's basket, if they have one.
2. A new basket: the answer sets the cookie, naming it, and every later request carries it.
   `put_keeping` keeps whatever else the session already holds (from Chapter 7, the
   customer who is logged in), and adds the basket to it.

The bound's refusal, `Error::BelowSum`, becomes the product page's "sold out" message. The
route's first check is the form's token against forgery, `_csrf_token`, which `<.form>` puts
in the form by itself and the route checks with `csrf_valid`. It's signed with
the cluster's secret, so any node accepts it, and a form without a recent one is refused. It
isn't tied to one visitor, so a second defence matters as much: the session cookie is
`SameSite=Strict`, so a browser doesn't send it with a form posted from another site, which
can't touch a customer's basket. Anything can post to a plain route, not only the shop's own
pages, so a route checks everything it's sent.

The basket page reads the basket's id from the session, and watches the basket's lines, so
a change made in another tab, or on another node, shows at once:

```{.rust include="ch06/src/pages/basket.rs" anchor="mount"}
```

1. The session, as the page's WebSocket connection brought it: the same cookie.
2. The basket's id, unchecked: a basket that doesn't exist yet simply has no lines.
3. Watches the lines that belong to the basket: the page refreshes when one is added, changed
   or removed. `tx.belonging_to::<BasketLine>(&basket)` reads them the same way.

And "Put one back" is a live event:

```{.rust include="ch06/src/pages/basket.rs" anchor="event"}
```

The basket's own watch redraws it. The catalogue and the product pages show what's left to
buy, so they read and watch the view, not the product:

```{.rust include="ch06/src/pages/product_list.rs" anchor="cheapest"}
```

1. The products, read cheapest first through the price index, each made a view with its
   total. `tx.get::<Stock, _>(&id)` and `tx.range::<Stock>(..)` read views by key, as
   they read products; `tx.view_each` makes them from rows read any other way.

The catalogue's watch becomes `ctx.watch::<Stock>(..)?`, and the product page's
`ctx.watch::<Stock>(id..=id)?`: a page refreshes when a product it shows changes, or when a
basket line of it does. A teapot put in a basket on one node changes every open catalogue and teapot page, on
every node, with no more code.

## Products Are Never Deleted

Since a line's reference is checked, a product in a basket can't be deleted, on any node.
This test tries, and then tries the other mistake, a line naming a product that was never
written:

```{.rust include="ch06/tests/baskets.rs" anchor="checked"}
```

1. Refused with `Error::Referenced`, whose `message()` tells a user why: "It can't be
   deleted: a BasketLine refers to it."
2. A product row that was made but never written: the kind of bug that would leave a line
   naming nothing.
3. Refused with `Error::ForeignKeyViolation`, by the transaction before it's sent, and by every node
   as it applies it, if the code that sent it didn't know the check.

The shop goes further: it never deletes a product at all. Orders will name products too
(Chapter 9), and an order is a record a customer, an accountant or a tax office may ask
about years later. A product the shop stops selling is *discontinued*, which Chapter 8
adds: still there, so every reference to it still works, but no longer sold. Its id is
never given to another product, so an old order's link still means what it did.

Not every key should be a checked reference. The rule the shop follows: if it names a row
in this database, store a `Ref`; if it names something outside the database, it's a plain
key, and the code must expect it to be gone. The session's basket id is one (it's in the
browser's cookie, where no node can check it), and so is an id from an address, until
it's been read.

## Deleting a Basket Frees What It Held

A basket that's deleted takes its lines with it, and since the stock counts what baskets
hold, what they held is free to buy again, with nothing to put back. Stock taking can't
take away what baskets hold, either:

```{.rust include="ch06/tests/baskets.rs" anchor="freed"}
```

1. Four teapots of six are in a basket, so the stock can't fall below four: setting it to 3
   is refused, one short. Once the stock is down to four, the product page's "One fewer"
   button gets the same refusal, and says "Baskets hold the rest".
2. Deleting the basket deletes its one line, which held all four, in the same transaction.
3. No lines are left, and all six teapots can be bought again.

Chapter 10 empties baskets that have been left alone for half an hour. With lines in a table
of their own, and stock that counts them, emptying one is deleting it.

## Two Customers, One Book

The shop has one copy of *Baking at Home*. Ann, on node 0, and Bob, on node 1, both press
"Put one in the basket" at the same moment.

Each node runs `add`'s closure on its own snapshot. Neither closure looks at how many are
left: each finds the book, and puts one in a line of its own basket. Then the bound is
checked, and both snapshots say baskets hold none of the book's one copy, so both
transactions pass. Both record what they read (the book's row, and that their own basket and
its line weren't there yet), and both nodes send their transactions to the log. Here is the log of a
three-node shop after two `curl` commands posted the two forms at once:

```console
$ jq -c '{slot, key: .cmds[0].key}' .haplak/dev/n0/log/0.jsonl | tail -2
{"slot":7,"key":"0-d66e1a1b8a35702b4be199d7.1"}
{"slot":8,"key":"1-e0a08ffc2b4d2ad77baf755f.1"}
```

Node 0's transaction came first, in slot 7. Every node checked its reads (nothing it read had
changed), checked the bound (baskets held none of the one copy), applied its writes, and the
copy went into Ann's basket. Node 1's transaction, in slot 8, had read nothing that has
changed since either: putting a book in a basket writes a line, never the book's row. But
every node checks the bound again as it applies a transaction, in the log's order, and with
Ann's line in, Bob's would have baskets hold two of one copy. So every node refused it, the
same way, and wrote none of it, Bob's new basket included. Node 1's `write` returned
`Error::BelowSum`, without running the closure again: a refusal decided at the
transaction's place in the log, after everything before it, can't be out of date. Bob's
browser was sent back to the book's page:

```console
n0: http://127.0.0.1:8080/basket
n1: http://127.0.0.1:8081/products/6?problem=sold-out
```

where the page says "Sorry: someone else has just taken the last one", and the button is
greyed out.

Nothing locked the book's row, and neither node waited for the other. Both proceeded as if
they'd win, and the log's order decided, the same way on every node. That's why it's
called *optimistic*: it costs nothing when customers don't collide.

When a transaction *has* read something that an earlier one in the log changed (had Ann's
transaction changed the book's row, say, by taking stock), what it decided may no longer
be true, so every node rejects it: a *conflict*.\index{conflict} Its node then does what
`write` always does with a conflict: it runs the closure again, on a fresh snapshot, up to
`max_retries` times (five, by default), and then gives up with `Error::Conflict`. The bound
doesn't count as a read: the transaction checks it before it is sent only to refuse early,
and every node checks it again anyway, so even code that skipped the check could never let
baskets hold more than the shop has.

A test stages the race with all three nodes in one process, running both `add`s at once:

```{.rust include="ch06/tests/baskets.rs" anchor="race"}
```

1. Ann's basket on node 0 and Bob's on node 1, at the same time.
2. Exactly one won, and the other was refused by the bound. (Which one varies from run to
   run.)
3. None is left to buy, read on the third node.
4. Only the winner has a basket: the loser's transaction wrote nothing.

A crowd is no different. If a hundred customers reach for teapots in the same second, none
of their transactions conflicts with another: each writes a line of its own, and none changes
the teapot's row. As many as there are teapots get one each, and the rest are told at once
that it's sold out. A ticket sale opening at noon would be fine. (Only a change to the
teapot's row itself, such as a stock take, makes the ones in flight at that moment run again.)

## Refusals, Checked Again on a Fresh Snapshot

There's a subtler danger the other way round. Suppose node 1 had fallen a little behind,
and its snapshot still showed the book in a basket from earlier, when in fact that basket
had been deleted a moment ago on node 2. A transaction running on that snapshot would be
refused ("sold out") when it shouldn't.

So `write` never reports a refusal from a snapshot that might be old. Before it gives a
refusal back, the bound's included, it brings its node up to date (a linearisable read, as
in Chapter 4) and runs the closure once more. Only if it's still refused is the refusal
reported. A customer is never told "sold out" because their node was slow; they're told it
because, at a moment after they asked, there were none.

This is another reason a transaction's closure must have no side effects: a refusal alone
may have run it twice. (A refusal every node made as it applied the transaction, as Bob's
was above, needs no such second look: it was decided at the transaction's place in the log.)

## Scans That Conflict

Optimistic transactions are cheap until one relies on more than it needs. When a transaction
scans a table (or a range of an index), it can't name every row it relied on, including rows
that weren't there, so it records the version of the table it saw. Any write to that table,
by anyone, in the range it read or not, then makes it conflict. A transaction that scanned
the basket lines table on every basket change would conflict with every other basket change
in the shop.

One basket's lines aren't such a scan, though they're rows of that same table. The rows that
refer to one row, which `tx.belonging_to` reads and a cascade deletes, are recorded one by one
(unless there are a hundred or more). So deleting Ann's basket, or reading its lines to
check them out, conflicts only with a change to Ann's basket. A list in a table of its own
costs no more conflicts than a list inside a row.

Counting is gentler. `count` and `is_empty` read a number, not the rows, and what's checked is
that the number is still the same. So a transaction that counted the products conflicts with
one that adds a product, but not with one that puts a teapot in a basket. `seed`'s
`is_empty` is such a count, which is exactly what made Chapter 4's three nodes write the
catalogue only once. A total that a transaction reads for itself, with `tx.sum` or through a
view, is checked the same way: it conflicts only if the total has changed.

Reads made with `read`, rather than inside `write`, never conflict with anything: nothing
checks them. The catalogue and basket pages read that way, so they never slow down a
customer's transaction.

## Testing Races Deterministically: the Simulator

The race test above runs real nodes, over real sockets, so the order in which the two
transactions arrive differs from run to run. It checks that either order is correct, which
is what matters. But it can't promise to try *every* order, nor a node crashing at the
worst possible moment.

::: {.note title="Draft"}
haplak-db is tested with a deterministic simulator: five simulated nodes, lost and
duplicated messages, nodes killed mid-write and restarted, all from a seed, so any failure
can be replayed exactly. It works at the level of raw log commands, not an application's
own models, so the shop can't use it yet. This section will show the shop's baskets in the
simulator once an application-facing simulator exists.
:::

## Summary

A basket is a row, and its lines are rows of a table of their own, each keyed by its basket
and its product: every field one value, in first normal form. Each line names its product
with a `Ref`, which the compiler won't let you use for another table, and which every node
checks, so a product in a basket can't be deleted, and the shop never deletes one. A
product's stock counts what baskets hold, and a bound declared on it keeps baskets from ever
holding more: putting a product in a basket writes one line, and the database refuses a line
that would hold more than is left, or a stock take that would count fewer than baskets hold.
A view of a product gives its stock and what baskets hold together, read and watched as the
product is. Deleting a basket deletes its lines, and so frees what they held. When two
customers on two nodes reach for the last one, both transactions reach the log, and every
node, checking the bound in the log's order, applies the first and refuses the second. A
transaction that read what an earlier one changed conflicts, and runs again. A refusal is
never reported from a snapshot that might be old. A hundred customers can take teapots at
once without a conflict, since each writes only a basket line. A scan inside a transaction
conflicts with any write to its table, though reading one basket's lines conflicts only with
changes to them.

In the next chapter, the shop gets customers with accounts: registering, logging in on any
node, and sessions that work on all of them.
