# Baskets, Stock and Concurrency

Customers can look at Kettle & Crumb's catalogue, but they can't buy anything. In this
chapter they get baskets. Putting a product in a basket takes it off the shelf, so nobody
else can have it while it's there, and putting it back returns it. Then comes the moment
every shop with a cluster must get right: two customers, on two nodes, reaching for the
last copy of a book at the same instant. You'll see that exactly one gets it, why, and
what the other is told.

## What a Basket Holds

A basket\index{basket}\index{cart|see{basket}} is a row in a table of its own, the baskets
table, found by an id, and holding a line for each product in it:

```{.rust include="ch06/src/models/basket.rs" anchor="basket"}
```

1. `Line` is stored inside the basket's row, so it's marked `#[haplak::embedded]`: the
   database can then see the reference inside it (below).
2. The product the line holds: a reference to a row of the products table.

Its lines are a `Vec` inside the row: the database stores the row as JSON, nested structs
and all, and a transaction reads and writes the whole basket at once. Adding it to the
shop is one more line in `models()`, and it gets the next table id, 2.

### Naming Another Table's Row

A basket is the first row that names a row of another table: each line names a product.
It names it by the product's id, but not as a plain `u64`. It's a `Ref<Product>`, a
*checked reference*\index{checked reference}\index{reference} to a row of the products
table: what SQL calls a *foreign key*,\index{foreign key} enforced by every node. It's
stored exactly as the id (`1` in the basket's JSON), so it costs nothing
on disk, and two things follow from its type.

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
`ON DELETE RESTRICT`, but one that reaches inside the basket's lines, where SQL's can't.
The database indexes every reference, under its path (`lines.product`), so checking costs
one lookup, not a scan of the baskets.

There's one way to make a `Ref`: `Ref::of(&product)`, from a row you've read. There's no
`Ref::new(id)`, so an id that came from outside, from a form or an address, becomes a
reference only after the database has confirmed it, by reading the product it names. Until
then it's a plain key, or an `Id<Product>`: a reference nothing has checked, which
`Id::new(id)` makes. Following an `Id` gives an `Option`, since nothing promises its row
is there.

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

The rules for a basket's lines are pure:

```{.rust include="ch06/src/core/basket.rs" anchor="lines"}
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

Putting a product in a basket is one transaction, which moves one from the shelf to the
basket:

```{.rust include="ch06/src/baskets.rs" anchor="add"}
```

1. None left on the shelf: refuse, with a message for the customer.
2. The line's reference, made from the product's row.
3. One fewer on the shelf, and one more in the basket, written together. Either both happen,
   on every node, or neither does.
4. The transaction is decided and applied before `add` returns.

Putting one back is the same move, the other way:

```{.rust include="ch06/src/baskets.rs" anchor="remove"}
```

1. The id comes from the basket page, so `Id::new` makes it an unchecked reference: it's
   compared with the lines' references, and `take_out` gives back the line's own `Ref`.
2. The product the line names, back on the shelf. It's a `Ref`, so the product is certain
   to be there.

A live page can't set a cookie: its updates travel over a WebSocket, which has no headers
to put one in. So the product page's "Put one in the basket" button is a plain HTML form,
which the browser posts to a plain HTTP route, the shop's first, in `src/web.rs`:

```{.rust include="ch06/src/web.rs" anchor="add"}
```

1. The session from the request's cookie: the visitor's basket, if they have one.
2. A new basket: the answer sets the cookie, naming it, and every later request carries it.
   `put_keeping` keeps whatever else the session already holds (from Chapter 7, the
   customer who is logged in), and adds the basket to it.

The route's first check is the form's token against forgery, `_csrf_token`, which the page
puts in the form (`ctx.csrf_token()`) and the route checks with `csrf_valid`. It's signed
with the cluster's secret, so any node accepts it, and a form made on another site, which
can't know it, is refused. Anything can post to a plain route, not only the shop's own
pages, so a route checks everything it's sent.

The basket page reads the basket's id from the session, and watches the basket's row, so a
change made in another tab, or on another node, shows at once:

```{.rust include="ch06/src/pages/basket.rs" anchor="mount"}
```

1. The session, as the page's WebSocket connection brought it: the same cookie.

And "Put one back" is a live event:

```{.rust include="ch06/src/pages/basket.rs" anchor="event"}
```

The basket's own watch redraws it. Stock going back on the shelf reaches every open
product page and catalogue too, through their watches from Chapter 4, with no more code.

## Products Are Never Deleted

Since a line's reference is checked, a product in a basket can't be deleted, on any node.
This test tries, and then tries the other mistake, a line naming a product that was never
written:

```{.rust include="ch06/tests/baskets.rs" anchor="checked"}
```

1. Refused with `Error::Referenced`, whose `message()` tells a user why: "It can't be
   deleted: a Basket refers to it."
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

## Two Customers, One Book

The shop has one copy of *Baking at Home*. Ann, on node 0, and Bob, on node 1, both press
"Put one in the basket" at the same moment.

Each node runs `add`'s closure on its own snapshot. Both snapshots say one copy is on the
shelf, so both closures succeed: each takes the copy and puts it in its own basket. Both
nodes send their transactions to the log. Here is the log of a three-node shop after two
`curl` commands posted the two forms at once:

```console
$ jq -c '{slot, key: .cmds[0].key}' .haplak/dev/n0/log/0.jsonl | tail -2
{"slot":8,"key":"0-11c668b5862c162192fc7845.1"}
{"slot":9,"key":"1-903903b9b7738b478fbfea3a.1"}
```

Node 0's transaction came first, in slot 8. Every node checked its reads (the book's row in
the products table was as node 0 had seen it), applied its writes, and the book left the shelf for Ann's
basket. Node 1's transaction, in slot 9, had read the book's row *as it was before slot
8*. That row has changed since, so every node rejected it: a *conflict*.\index{conflict}

Node 1 learnt that its transaction conflicted, and did what `write` always does: it ran
the closure again, on a fresh snapshot. This time the shelf was empty, so the closure
refused, and nothing more was sent. Bob's browser was sent back to the book's page:

```console
n0: http://127.0.0.1:8080/basket
n1: http://127.0.0.1:8081/products/6?problem=sold-out
```

where the page says "Sorry: someone else has just taken the last one", and the button is
greyed out.

Nothing locked the book's row, and neither node waited for the other. Both proceeded as if
they'd win, and the log's order decided, the same way on every node. That's why it's
called *optimistic*: it costs nothing when customers don't collide, and when they do, the
loser runs again.

A test stages the race with all three nodes in one process, running both `add`s at once:

```{.rust include="ch06/tests/baskets.rs" anchor="race"}
```

1. Ann's basket on node 0 and Bob's on node 1, at the same time.
2. Exactly one won, and the other was refused. (Which one varies from run to run.)
3. The shelf is empty, read on the third node.
4. Only the winner has a basket: the loser's transaction wrote nothing.

## Refusals, Checked Again on a Fresh Snapshot

There's a subtler danger the other way round. Suppose node 1 had fallen a little behind,
and its snapshot still showed the shelf empty from earlier, when in fact the shop's staff
had restocked it a moment ago on node 2. A closure running on that snapshot would refuse
("sold out") when it shouldn't.

So `write` never reports a refusal from a snapshot that might be old. Before it gives a
refusal back, it brings its node up to date (a linearisable read, as in Chapter 4) and runs
the closure once more. Only if the closure still refuses is the refusal reported. A
customer is never told "sold out" because their node was slow; they're told it because,
at a moment after they asked, there were none.

This is another reason a transaction's closure must have no side effects: a refusal alone
may have run it twice.

## Hot Rows, and Scans That Conflict

Optimistic transactions are cheap until many of them touch the same thing. Two patterns
deserve care.

**A hot row.** Every basket that takes a teapot writes the teapot's row. If a hundred
customers reach for teapots in the same second, their transactions conflict with one
another, and each loser runs again, and may conflict again. They take turns, one commit
per round of the log, and after `max_retries` conflicts (five, by default) `write` gives up
with `Error::Conflict`. For a shop, a single product rarely sees that much at once; for
a ticket sale opening at noon, it would.

::: note
Writers to one row take turns. Rows that every transaction writes (a counter of page
views, a single "next order number") make transactions queue. Keep such counts out of
transactions where you can, or give each writer a row of its own. (Chapter 9's serial order
numbers are such a row, and checkouts do take turns on it: at a shop's rate, that's cheap.) The database's plan has
*commutative operations* ("add one to this number", which never conflict) for later.
:::

**A scan in a transaction.** When a transaction scans a table (or an index), it can't name
every row it relied on, including rows that weren't there, so it records the version of the
table it saw. Any write to that range, by anyone, then makes it conflict. A transaction that
scanned the products table on every basket change would conflict with every other basket
change in the shop.

Counting is gentler. `count` and `is_empty` read a number, not the rows, and what's checked is
that the number is still the same. So a transaction that counted the products conflicts with
one that adds a product, but not with one that takes a teapot off the shelf. `seed`'s
`is_empty` is such a count, which is exactly what made Chapter 4's three nodes write the
catalogue only once.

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

A basket is a row holding its lines, owned by the visitor's session. Each line names its
product with a `Ref`, which the compiler won't let you use for another table, and which
every node checks: it always names a product that exists, so a product in a basket can't
be deleted, and the shop never deletes one. Putting a product in
a basket is one transaction that takes it off the shelf, so a product in one basket can't
be in another. When two customers on two nodes reach for the last one, both transactions
run, the log puts one first, and every node rejects the other, whose closure then runs
again, finds none, and refuses. A refusal is always checked on a fresh snapshot before
it's reported. Rows that many transactions write make them take turns, and a scan inside a
transaction conflicts with any write to its table.

In the next chapter, the shop gets customers with accounts: registering, logging in on any
node, and sessions that work on all of them.
