# Time and Background Work

Until now, everything Kettle & Crumb does happens because someone asked: a page loaded, a
button pressed, a form posted. A shop also has work nobody asks for. A basket left alone
all afternoon is holding teapots that other customers can't buy, so it should be emptied.
Every morning the staff want to know what's running low. In this chapter the shop does both,
once each, whichever nodes are up. Along the way you'll see why a cluster has no "the"
clock, how it agrees on the time all the same, and how a row can say when something should
be done to it.

## Whose Clock?

Each node has its own clock, and no two agree exactly. Now and then one is badly wrong: a
machine starts with last year's date, or its time service has stopped. If the shop asked its
own node's clock, one wrong clock could empty every basket in the shop.

So it asks the database, which knows how far the other nodes' clocks are from its own, and
takes the one in the middle: with three nodes, one wrong clock is outvoted. That's
`db.now()`, and you've seen it already, checking a card's expiry in Chapter 9. It gives a
`ClusterTime`,\index{cluster time} which you can add a `Duration` to, and compare with
another.

An order's `placed_at` goes one step further. It's an `AgreedTime`:\index{agreed time} the
moment the whole cluster agreed to the order. No order agreed later can have an earlier one,
whichever nodes took them, so sorting by it gives the order things really happened in. The
price of that is that nobody knows it until the order is placed. In the transaction that
places it, `AgreedTime::on_commit()` stands in for a time that isn't known yet, and the
database puts the real one in its place.

That gives a rule for which to use:

- **`AgreedTime` for when something happened:** an order placed, a product added.
- **`ClusterTime` for when something should happen:** a basket emptied, a report sent.

A plain number won't do for either. A field called `placed_ms: u64` doesn't compile: nothing
about it says that it's a time, or by whose clock, so `#[haplak::model]` asks for one of
these types instead.

### Read the Clock Outside the Transaction

`db.now()` belongs to the database, not to the transaction, so the shop reads it before a
transaction and takes the answer in with it. A transaction's closure may run more than once
(Chapter 3), and each run should be deciding the same question, not a slightly later one. And
code that is *given* the time can be tested at any time you like, as the card's expiry was,
without waiting for it.

## A Basket That Empties Itself

A basket now says when it's to be emptied:

```{.rust include="ch10/src/pure/models/basket.rs" anchor="basket"}
```

`#[deadline]`\index{deadline} on a field means that the database acts when that time
passes: it hands the row to a function of yours. Every change to a basket moves its deadline
on to half an hour from now:

```{.rust include="ch10/src/baskets.rs" anchor="add"}
```

1. Half an hour from now, read before the transaction.
2. The basket, new, or written over the one that was there: however long it had left, it has
   half an hour again.
3. The line, checked against the stock as in Chapter 6.
4. Decided and applied.

Taking a product out does the same. The deadline belongs to the basket, not to each line, so
the whole basket goes at once, half an hour after the last change to any of it.

When nobody has touched a basket for half an hour, this function is given it:

```{.rust include="ch10/src/background.rs" anchor="empty"}
```

One delete is all it takes. The basket's lines go with it, by the cascade of Chapter 6, and
since the stock counts what baskets hold, the products they held can be bought again. Nothing
is put back, so nothing can be forgotten, or put back twice.

It runs as a transaction like any other: it reads, it writes, and it commits everywhere or
nowhere. Deleting the row removes its deadline too. The app says which function goes with
which deadline, and won't start if one has none:

```{.rust include="ch10/src/lib.rs" anchor="deadline"}
```

::: note
`Basket` has a new field, so a shop that ran Chapter 9's code has baskets stored without
it. Start this chapter's shop with `./run.sh --fresh`. Chapter 14 shows how to change a
model while the shop runs, without losing anything.
:::

What if the customer comes back at the last moment, just as their basket is being emptied?
Two transactions then want to change the same basket's row (that's why `add` writes it, and
not only the line), and the log puts one first. If the
customer's is first, the emptying conflicts with it, looks again, and finds a basket with half
an hour left, so there's nothing to do. If the emptying is first, the customer's runs again,
finds no basket, and starts a new one with the product they chose.

No line is left naming a basket that has gone: every node checks a line's `Ref`, and the
cascade sees to it. The visitor's session cookie is another matter. It still names the
basket after it has been emptied, and nothing can stop that: the cookie is in the browser,
outside the database, so no node can check it or clear it. So the session's basket id is a
plain `String`, and every page that reads it treats a basket that has gone as an empty one.
A key that names something outside the database can't be a `Ref`, and the code that uses it
must expect it to be gone.

The test needn't wait half an hour. `run_deadlines` runs every deadline that would be due by a
time you give it:

```{.rust include="ch10/tests/background.rs" anchor="idle"}
```

1. Halfway there: nothing is due, so the basket stays.

## What If That Node Dies?

A deadline's function runs on one node, not on all three. Which one? It doesn't matter much,
because no node owns the work. The deadline is in a row, every node has the row, and every
node is watching for it.

They take turns. From the row's key, each node works out the same order for them all, leaving
out any it can't hear from. The first tries as soon as the deadline passes, the second five
seconds later if the work still isn't done, and so on.

- **If the first node died an hour ago,** it's been left out, and the next does the work at
  once.
- **If it dies before its transaction is decided,** nothing has changed, and the next node
  does the work a few seconds later.
- **If it dies after that,** the work is done, on every node.
- **If it was only slow, and two nodes try,** one transaction commits. The other conflicts,
  looks again, and finds nothing to do.
- **If most of the nodes are down,** nothing can commit, so deadlines wait. They run when a
  majority is back.

The cluster decides that a deadline has passed by agreed time, as it gave the order its time,
so every change made before the deadline has already been applied. In a quiet shop that can
make it a second or two late.

::: {.sidebar .rustaceans title="Why not a job queue?"}
Rails and Django apps usually hand background work to a queue (Sidekiq, Celery) backed by
Redis. Here the database is already replicated and already ordered by consensus, so a row
can be the job: its deadline says when, its other fields say what, and it commits together
with the change that caused it. There's no broker to run, and no worker to watch.
:::

## Work on a Schedule

Every morning at seven, the admins get an email listing the products running low. That's a
deadline too. It needs a row to be on:

```{.rust include="ch10/src/pure/models/task.rs" anchor="task"}
```

Its key is a natural one, the task's name (Chapter 3): the code that runs the task knows its
name, nothing else refers to the row, and the name never changes, so an id would add nothing.

When the task is next due is pure:

```{.rust include="ch10/src/pure/daily.rs" anchor="next"}
```

The first node to start makes the row, as the first to start fills the catalogue. And every
node gives the deadline its function:

```{.rust include="ch10/src/background.rs" anchor="schedule"}
```

This one is a closure, given to the database rather than to the app, because it needs
something the app doesn't have until it's running: the shop's messages, to write the report
in. So the shop's start-up work (Chapter 3's `on_start`) calls it, after filling the
catalogue:

```{.rust include="ch10/src/lib.rs" anchor="on_start"}
```

The report reads the products, queues the emails, and moves its own deadline on. It goes by
the stock, which counts what baskets hold, rather than by what's left to buy, since what the
staff want to know is what to order more of:

```{.rust include="ch10/src/background.rs" anchor="report"}
```

1. Queued in the outbox (Chapter 9), not sent: a transaction changes only the database.
2. The next one is due tomorrow. The emails and the new deadline commit together, so there
   can't be one without the other.

That last step is what a deadline's function must always do: delete the row, as
`empty_basket` does, or give it a later time. One that does neither would be due again at
once, and for ever, so its transaction is refused.

`next_morning` is worked out from `now`, not from yesterday's deadline. If the whole cluster
is off for a week, the admins get one report when it comes back, not seven.

The test makes all three nodes try at once, and counts the emails:

```{.rust include="ch10/tests/background.rs" anchor="daily"}
```

1. Three nodes send one report between them: the log puts one node's transaction first, and
   the others run again and find that it isn't due until tomorrow.

::: note
The report's emails go to admins who have given an email address on their account page.
Seven o'clock is in UTC, so a shop on the other side of the world gets its "morning" report
at some other time of its day.
:::

## Failures, and Doing Things Safely Twice

A deadline's function can fail: it refuses, or the cluster loses its majority halfway. Then
nothing it wrote is kept, and the deadline is tried again, after a second, then two, then
four, up to once an hour, while the others carry on. The failure is in the node's log, and
on the status page (Chapter 22), until it succeeds.

So the work may be *tried* many times, but it's *done* once, because the work and the record
that it's done are one transaction. That's the rule to hold on to for anything a cluster does
by itself: **record what was done in the same transaction that does it.**

It works only for work that is a change to the database. Sending an email isn't. A node may
send one and crash before recording it, and then no node can tell whether it went. For work
like that, the rule is the next best thing: **make it safe to do twice.** That's why the
report queues its emails rather than sending them, and why haplak-mail gives each one a
`Message-ID` that lets mail systems drop a second copy (Chapter 9).

## Summary

No node's clock can be trusted alone, so the shop asks the database: `db.now()` is the time
by the cluster's clocks, read before a transaction, for when something should happen. An
`AgreedTime` is filled in as a transaction commits, for when something did. A `#[deadline]`
on a row's field has the database hand the row to a function once its time passes: on one
node, in a transaction, with the others ready to take over if that node dies. The function
deletes the row or moves its deadline, in the same transaction as its work, so the work is
done once. A scheduled task is the same thing, with a row that always has a next time.

In the next chapter, the catalogue grows: pages of products, and a search box.
