# Testing the Whole Shop

Every chapter so far has added tests beside its code; by now the shop has more than sixty.
This chapter steps back and looks at them as a whole: what each kind of test is for, what it
costs, and what it can't see. Then it adds the two the shop still lacks: a table of every
page and who may see it, and a script that drives a real three-node cluster through a
customer's whole visit, outage included, the way the shop's users would.

The tests come in four kinds, from cheapest to dearest:

| Kind | Where | How many | Each takes |
|---|---|---|---|
| Pure code | `src/pure/`, `#[cfg(test)]` | 16 | microseconds |
| One node, in the test's process | `tests/*.rs` | most of 50 | a fraction of a second |
| Three nodes, in the test's process | `tests/*.rs` | a dozen | about a second (more if they wait for a majority on purpose) |
| A real cluster, from outside | `check.sh` | 19 checks | half a minute, building included |

Write as many tests as you can of the cheaper kinds, and enough of the dearer ones to know
the pieces work together.

## Pure Code, Pure Tests

Since Chapter 3 the shop has kept its rules in `src/pure/`: code that reads no files, clocks
or network, and whose results depend only on its arguments. Its tests need nothing started:

```{.rust include="ch18/src/pure/daily.rs" anchor="tests"}
```

They're where the shop's subtle logic is tested hardest, because they're cheap enough to test
every edge: the range of words a search covers (Chapter 11), the card's check digit
(Chapter 9), the last morning of the year (Chapter 10). Everything a transaction's closure
decides should be in pure functions like these, which is also what makes the closure safe to
run twice.

## Driving Live Pages over Real Sockets

`haplak::testing::cluster` starts the shop in the test's own process: real nodes, real
consensus, real databases (in a temporary directory), real HTTP and WebSockets, on ports of
their own. Its `http` makes plain requests, and its `LiveClient` speaks LiveView's protocol as
the browser's script does: it joins a page, clicks, types into forms, follows live navigation,
uploads files, and merges every diff the page sends exactly as the browser would. Chapter 2's
first live test is the pattern for all of them:

```{.rust include="ch02/tests/smoke.rs" anchor="live"}
```

The newest test is a table: every page, and what anyone, a customer and an admin get from it.

```{.rust include="ch18/tests/every_page.rs" anchor="table"}
```

The test registers a customer and an admin, asks for every page as each, and lists every
answer that differs from the table. A new page goes in the table, and the rule that should
guard it is then checked, for every kind of visitor, from then on. It's the test that would
have caught an admin page left open by mistake. Chapter 7's test that every table is in
first normal form is of the same sort: neither knows what the next chapter will add, and
both check it anyway.

## A Three-Node Cluster in One Test

`cluster(name, 3, ...)` starts three nodes, and a test can do anything a cluster's users and
operators can: write on one node and read on another (Chapter 4), race two baskets on two
nodes (Chapter 6), stop a node and carry on, or stop two and watch writes refused (Chapter 4),
send emails and count them (Chapter 9), and restart a node with newer code, one at a time, as
a rolling upgrade does (Chapter 14).

Two habits keep these tests honest:

- **Read up to date before asserting.** A write on node 0 reaches node 2 a moment later. A
  test that reads node 2 with `Freshness::Local` straight away would pass or fail by luck;
  reading `Latest` (or waiting for a page to change, with `wait_until`) makes it certain.
- **Make races, then accept either outcome.** Chapter 6's race test doesn't care *which*
  basket wins, only that exactly one does. A test that expected a particular winner would fail
  one run in two.

::: {.note title="Draft"}
haplak-db is also tested by a deterministic simulator (five simulated nodes, lost and
duplicated messages, crashes mid-write, all replayable from a seed), but only at the level of
raw log commands. When the simulator can run an application's own transactions, the shop's
races will be tested there too, across every interleaving a seed can find.
:::

## The Check Script: a Real Cluster, from Outside

The in-process tests can't see some things: the real binary, started from its real config by
`run.sh`; a node that really stops and starts as a separate process; the logs a node writes;
the databases on disk at the end. `check.sh` covers those. It's a Bash script beside `run.sh`,
and it uses `run.sh` itself, in a directory of its own (`HAPLAK_DEV`) and on ports of its own,
so it never touches your development data:

```{.bash include="ch18/check.sh" anchor="start"}
```

Then it drives the shop with `curl`, as customers' browsers would: forms posted with their
tokens, cookies kept between requests, each answer checked:

```{.bash include="ch18/check.sh" anchor="visit"}
```

`curl` can post a plain form, but it can't drive a live page, and checking out happens on
the checkout page, over its WebSocket. So for that step, `check_out` runs a test of the
shop's own, by name, with `cargo test --ignored`, pointed at node 2 and carrying Ann's
session cookie from `curl`'s cookie jar:

```{.rust include="ch18/tests/real_cluster.rs" anchor="order"}
```

A plain `cargo test` leaves it out (`#[ignore]`), since it needs `check.sh`'s cluster
running. It uses the same `check_out` helper as the in-process checkout tests.

It stops a node, does business without it, starts it again, and checks it caught up. The
eighteen it looks for come from two tables: Ann's order
left nineteen towels in the shop, and Bob's basket holds one of them, so node 1 must have
caught up with both:

```{.bash include="ch18/check.sh" anchor="outage"}
```

It discontinues a product. That needs an admin: the first user, `admin`, which the cluster
made when it started, and whose password the node that made it logged. And it happens on the
live stock page, so it's a test run by name too:

```{.bash include="ch18/check.sh" anchor="discontinue"}
```

```{.rust include="ch18/tests/real_cluster.rs" anchor="discontinue"}
```

`gone` waits for each node's page for the book to say it's no longer sold, then checks that
node's sitemap leaves it out: every node applied the same change, in the same place in the
log.

And at the end, it stops the cluster, which compares the three databases:

```{.bash include="ch18/check.sh" anchor="finish"}
```

```console
$ ./check.sh
ok:   the home page on every node
ok:   ann registers on node 0
ok:   and is logged in on node 1
ok:   ann puts a towel in her basket on node 1
ok:   her basket, on node 2
ok:   ann checks out on node 2
ok:   her order
ok:   the API counts the towel sold
ok:   one node sent her confirmation
ok:   with node 1 down, bob registers on node 0
ok:   and takes a towel on node 2
ok:   node 1 caught up
ok:   the sitemap lists the book
ok:   the admin logs in on node 0
ok:   and discontinues it
ok:   it has left the catalogue on node 0
ok:   it has left the catalogue on node 1
ok:   it has left the catalogue on node 2
ok:   every node's database is the same
check.sh: all good
```

Its exit status is 0 only if every check passed, so it can gate a release. The book's own
`make check` runs it after the stage's Rust tests.

## Tests in a Real Browser

Everything so far tests the shop's side of the conversation. The browser's side (LiveView's
script patching the page, a file input's preview, the keyboard reaching every button) is only
tested where haplak-view's test client imitates it.

::: {.note title="Draft"}
haplak-view's tests drive the real LiveView client from Node, but not in a browser, and the
shop has no browser tests. This section will drive the shop in a headless browser (through the
WebDriver protocol) once the framework can start one from a test.
:::

## Summary

The shop is tested at four levels: pure rules in `pure`, tested in microseconds at every edge;
pages, driven over real sockets by a client that speaks LiveView; clusters of three nodes in
the test's own process, raced, stopped and upgraded; and a real cluster from outside, by a
script that uses the shop as its customers do and checks every node agrees at the end. A table
of every page and who may see it guards the rules no single test thinks about. What none of
them sees yet is a real browser.

The shop is built, and tested. The rest of Part III runs it in production, starting with its
configuration, its secrets and its environments.
