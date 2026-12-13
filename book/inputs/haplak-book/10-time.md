# Time and Background Work

Until now, everything Kettle & Crumb does happens because someone asked: a page loaded, a
button pressed, a form posted. A shop also has work nobody asks for. A basket left for an
hour is holding stock that other customers can't buy, so it should be emptied. Every
morning the staff want to know what's running low. In this chapter the shop does both, on
every node, without doing either twice. Along the way you'll see why a cluster has no "the"
clock, how nodes share work without a coordinator, and why the safest background task is
one that can run twice and do no harm.

## Whose Clock? Time as Data in a Transaction

Each node has its own clock, and no two agree exactly: they drift, and they're corrected
by different time servers at different moments. A transaction's closure may run on any
node, more than once, and every node must reach the same decision about it from the log
alone. So a closure must never read the clock: two nodes checking "is this basket an hour
old?" against their own clocks could disagree.

Instead, the shop reads the clock in one place, outside every transaction:

```{.rust include="ch10/src/clock.rs" anchor="now"}
```

and passes the time *into* the work as data. A basket records when it last changed, by the
clock of the node that changed it:

```{.rust include="ch10/src/models/basket.rs" anchor="basket"}
```

Putting a product in a basket now takes the time as an argument, read before the
transaction:

```{.rust include="ch10/src/baskets.rs" anchor="add"}
```

1. None left on the shelf: refused, as in Chapter 6.
2. The time, as given. Every node applies the same number, whichever node's clock it came
   from.
3. One fewer on the shelf.
4. Decided and applied.

Because the time is data in the log, every node agrees on when each basket last changed,
even though their clocks don't agree on what time it is now.

::: note
`Basket` has a new field, so a shop that ran Chapter 9's code has baskets stored without
it. Start this chapter's shop with `./run.sh --fresh`. Chapter 14 shows how to change a
model while the shop runs, without losing anything.
:::

::: {.note title="Draft"}
haplak-consensus already agrees a time for the whole cluster, carried in the log. haplak-db
doesn't yet let a transaction set a *deadline* on that agreed time ("empty this basket at
14:30"), which every node would act on at the same point in the log, with no background
thread at all. When it does, this chapter will use it for idle baskets, and keep the
background thread for work that must call the outside world, such as email.
:::

## One Node at a Time: Claims and Owners

Every node runs the same background work. If all of them emptied every idle basket, they'd
all try at once, and conflict (harmlessly, as you'll see, but wastefully). Better that each
basket has one node responsible for it, chosen in a way every node agrees on without asking
the others: its *owner*,\index{owner} from a hash of its id.

```{.rust include="ch10/src/core/idle.rs" anchor="rules"}
```

A basket's owner empties it once it's been idle half an hour. The other nodes give the
owner ten more minutes, then any of them will do it, in case the owner is down. The rules
are pure, so they're tested without a clock:

```{.rust include="ch10/src/core/idle.rs" anchor="tests"}
```

Owners are an efficiency, not a lock. Nothing stops two nodes emptying the same basket at
once (the owner, and another that thinks the owner is down). What makes that safe is the
next section.

## Emptying Idle Baskets

The sweep reads this node's baskets, and empties each one this node should:

```{.rust include="ch10/src/background.rs" anchor="sweep"}
```

1. The basket has gone: another node emptied it first, or the customer checked out.
2. The basket changed since the sweep read it: the customer is back. Leave it alone.

The check that matters happens *inside* the transaction. The sweep's read of the baskets
is a moment old by the time it acts, and another node may be acting too. The transaction
reads the basket again and checks that it's still there and still idle; if two nodes empty
the same basket, the second finds it gone, or conflicts with the first and then finds it
gone, and does nothing. Emptying is safe to do twice, and that's what lets the owners'
rule be merely a courtesy.

Each line's product goes back on the shelf with no check that it's still there: a line's
`Ref` is checked by every node, so it is. The basket itself is another matter. The
visitor's session cookie still names it after the sweep has removed it, and nothing can
stop that: the cookie is in the browser, outside the database, so no node can check it or
clear it. So the session's basket id is a plain `String`, and every page that reads it
treats a basket that has gone as an empty one. A key that names something outside the
database can't be a `Ref`, and the code that uses it must expect it to be gone.

This test drives the sweep with times of its own, so it needn't wait half an hour:

```{.rust include="ch10/tests/background.rs" anchor="idle"}
```

## Retries, Backoff, and Doing Things Safely Twice

A thread on each node does the work, every minute:

```{.rust include="ch10/src/background.rs" anchor="start"}
```

1. The thread holds the shop *weakly*, so it doesn't keep it alive: once the shop has
   stopped, the next wake finds it gone, and the thread ends.
2. After a failure (the cluster lost its majority, say) it waits twice as long, up to ten
   minutes, so a node in trouble doesn't make more of it. A success sets it back to a
   minute.

The router starts it, as it seeded the catalogue:

```{.rust include="ch10/src/lib.rs" anchor="background"}
```

Background work in a cluster comes down to one rule: **make each piece safe to do twice**.
A node may crash after doing something and before recording it; a timeout may hide a write
that committed; two nodes may each think it's their turn. The shop's work follows the rule
in two ways:

- **Check inside the transaction.** Emptying a basket rereads it and checks it's still idle,
  so a second attempt finds nothing to do.
- **Record what was done, in the same transaction.** The daily report, next, writes "done
  today" in the same transaction that queues its emails, so the record and the emails exist
  together or not at all.

::: {.sidebar .rustaceans title="Why not a job queue?"}
Rails and Django apps usually hand background work to a queue (Sidekiq, Celery) backed by
Redis. Here the database is already replicated and already ordered by consensus, so a table
can be the queue: haplak-mail's outbox (Chapter 9) is one. The patterns are the same as a
queue's (claim a job, do it, record it), but there's no broker to run, and a job and the
change that caused it commit together.
:::

## Scheduled Tasks

Every morning from seven, the admins get an email listing the products running low. Every
node checks every minute whether it's due, and the cluster must send it once a day, not
three times. The task's row says when it last ran:

```{.rust include="ch10/src/models/task.rs" anchor="task"}
```

and when it's due is pure:

```{.rust include="ch10/src/core/daily.rs" anchor="due"}
```

The task itself reads, builds the emails, and then *claims the day* in a transaction:

```{.rust include="ch10/src/background.rs" anchor="report"}
```

1. This node already knows it ran today: nothing to do, and nothing written.
2. It ran today after all: another node claimed the day between this node's read and its
   transaction (or the transaction conflicted with that node's, and ran again).
3. The day, claimed, and the emails queued, in one transaction.

When three nodes all decide at 07:00 that the report is due, all three write the task's
row; the log puts one first, and the other two conflict, run again, find today claimed, and
return without queueing anything. The test makes all three nodes try at once:

```{.rust include="ch10/tests/background.rs" anchor="daily"}
```

::: note
The report's emails go to admins who have given an email address on their account page.
The task's day is in UTC, so a shop on the other side of the world gets its "morning"
report at seven, UTC.
:::

## Summary

A transaction must never read the clock; the shop reads it once, outside, and passes the
time in as data, so every node agrees on when a basket last changed. Background work runs
on every node, every minute, from a thread that holds the shop weakly and backs off after
failures. Each idle basket has an owner node, chosen by a hash every node computes alike,
and the others step in after a grace. Every piece of work is safe to do twice: it checks
again inside its transaction, and records what it did in the same transaction it does it
in, which is how a daily task runs once for the whole cluster.

In the next chapter, the catalogue grows: pages of products, and a search box.
