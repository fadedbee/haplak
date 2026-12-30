# A Cluster on Your Laptop

So far Kettle & Crumb has run on one node, which is no more resilient than any other web
application on one machine. In this chapter you'll run it on three, stop them one at a
time, and watch what the shop does: carry on with one node gone, and refuse to change
anything with two gone. You'll make stock changes reach every open page, on every node, as
they happen. And you'll see how the nodes check that they all hold the same shop.

## Three Nodes, One Shop

`dev.json` says how many nodes `run.sh` starts. Make it three:

```{.json include="ch04/dev.json"}
```

A cluster's nodes are made together, so a one-node shop's data can't become a three-node
shop's. `run.sh` notices that the configuration has changed and refuses to touch it, so
start again from nothing with `--fresh`:

```console
$ ./run.sh --fresh
building shop...
run.sh: wrote .haplak/dev/n0.json
run.sh: wrote .haplak/dev/n1.json
run.sh: wrote .haplak/dev/n2.json
run.sh: wrote .haplak/dev/node-secret (mode 0600)
run.sh: serving until Ctrl-C; type stop N, start N, kill N, status or open N
n0 | seeded the catalogue with 8 products
n0 | serving http://127.0.0.1:8080
n1 | serving http://127.0.0.1:8081
n2 | serving http://127.0.0.1:8082
```

Each node serves the shop on its own port: <http://127.0.0.1:8080/>,
<http://127.0.0.1:8081/> and <http://127.0.0.1:8082/>. The footer of every page says which
node served it.

::: note
**Why not one port, on 127.0.0.1, 127.0.0.2 and 127.0.0.3?** The nodes could each serve
port 8080 on an address of their own. On Linux that needs no setup: every address from
127.0.0.1 to 127.255.255.254 is the machine itself. On macOS only 127.0.0.1 is, until you
add the others with `sudo ifconfig lo0 alias 127.0.0.2` (again after every restart), and
Windows differs again. Separate ports work everywhere without setting anything up, so
`run.sh` uses them. In production (Chapter 20), each node has a machine of its own.
:::

Each node opened its database once enough of the others were up to agree
on anything, then ran `seed`, as Chapter 3 described. Only node 0 says it seeded. The log
shows why:

```console
$ jq -c '{slot, key: .cmds[0].key}' .haplak/dev/n0/log/0.jsonl
{"slot":0,"key":"schema.0-42aab94b1e099ee2adfb30f5"}
{"slot":1,"key":"0-5071c19545514ee44d4caedb.1"}
{"slot":2,"key":"2-7bf66698e93ca5f15a21a63b.1"}
{"slot":3,"key":"1-55428fd29766b5d49d558f1c.1"}
{"slot":4,"key":"0-27bc1448c679782523a1266b.1"}
{"slot":5,"key":"1-e9b08746af9435ed0cc12e14.1"}
{"slot":6,"key":"2-e4ce861c69d85a6a107a2520.1"}
```

A transaction's key starts with the node that ran it, and ends with its attempt. In slots 1
to 3, each node records which models its code knows, as in Chapter 3. Then all three nodes
found an empty table and sent their eight products (slots 4 to 6). Every node checked
them in the same order: slot 4's reads still held, so it committed; slots 5 and 6 had read
a table that slot 4 had since filled, so every node rejected them. Nodes 1 and 2 then ran
their closures again, found eight products, and wrote nothing. That's the optimistic
transaction of Chapter 3, working as designed.

::: tip
The three nodes are three processes on one machine, so a cluster on a laptop survives a
crashed process, not a crashed laptop. Chapter 20 spreads the nodes over real machines.
:::

## Changes That Reach Every Page

To see a cluster at work, the shop needs something to change. Chapter 5 gives the shop's
staff a proper form; for now, each product's page gets two buttons for stock taking: one
more arrived, or one fewer is on the shelf. Stock can't go below none, which is a rule, so
it's pure code:

```{.rust include="ch04/src/pure/stock.rs" anchor="adjusted"}
```

The buttons send the event `adjust`, and the page changes the stock in a transaction:

```{.rust include="ch04/src/pages/product.rs" anchor="event"}
```

1. Too few to take one away: the closure refuses, with a message for the visitor. Nothing
   is sent to the log.
2. The new stock, which every node will apply.
3. A refusal's message goes to the page's *flash*, which the layout shows at the top of the
   page.
4. Any other failure: the shop couldn't reach enough of its nodes in time (more on that
   below).

The layout now shows the flash, with haplak-view's `<.flash_group>`, and the messages are
in the catalogue as usual:

```{.ini include="ch04/locales/en-GB/app.ftl" anchor="problems"}
```

Open the teapot's page on node 0 and the same page on node 2, side by side, and press "One
fewer" on node 0. Node 0's page changes, because its own event changed it. Node 2's page
changes too, at the same moment, though nobody touched it. That's a *watch*.

## Watches: Pushing Changes to Every Page on Every Node

A page can *watch*\index{watch} the rows it shows. When one of them changes, on any node, the
page reads them again, and haplak-view sends the browser whatever that changed. Every node
applies every change, so a page that watches its own node's copy hears of changes made on all
of them.

A page knows where the database is because the app says so, once. The creator wrote this in
`src/lib.rs`:

```{.rust include="ch04/src/lib.rs" anchor="has_db"}
```

So any page can watch it. The product page watches its own product:

```{.rust include="ch04/src/pages/product.rs" anchor="mount"}
```

1. A range of one key: the product's own id, from and to itself. (The first, plain HTTP render
   is sent once and done, so there `ctx.watch` does nothing.)
2. The page watches *before* it reads. A change between the two then costs a second read; the
   other way round, the page could miss it.

When the product changes, `refresh` runs, and reads it again with the same function:

```{.rust include="ch04/src/pages/product.rs" anchor="refresh"}
```

After `refresh`, as after every callback, haplak-view renders the page and sends the
browser what changed: here, a number in one paragraph. If the product changes ten times while
the page is reading it, the page reads it once more, not ten times, so a busy shop can't leave
a page behind. When the page closes, its watch goes too.

The catalogue page watches the whole table, `..`, in the same way, so every open catalogue
shows stock as it changes:

```{.rust include="ch04/src/pages/product_list.rs" anchor="products"}
```

A test runs the same scene, with all three nodes in the test's own process:

```{.rust include="ch04/tests/cluster.rs" anchor="watch"}
```

## Killing a Node, and Living with It

In `run.sh`'s terminal, type `stop 2`, then `status` (or, from another terminal, run
`./run.sh stop 2` and `./run.sh status`):

```console
stop 2
n2 | stopped
status
n0: up (200)
...
n1: up (200)
...
n2: stopped
```

Pages on nodes 0 and 1 carry on as before, and
so does stock taking: each change is recorded by nodes 0 and 1, which are two of three, a
majority. Start node 2 again:

```console
start 2
n2 | serving http://127.0.0.1:8082
```

and it catches up with the changes it missed, from the others, before it serves again.
Whatever you changed while it was down is on its pages when it comes back.

Now stop the node a page is on. Open node 0's page (`open 0`), and type `stop 0`. The page
carries on, and its footer changes from "Served by node0" to node1 or node2, whichever node 0
found quicker to reach. As it stops, node 0 tells its live pages to leave, and where to go:
the other nodes' addresses, which `run.sh` wrote into each node's config (`rehome`, Appendix
E). A node that crashes can't say goodbye, but its pages notice their connection has gone,
and try the other addresses themselves. To see that, type `kill 0` instead of `stop 0`: it
ends the node where it stands, as a crash would. While a page has no node its footer says
"Reconnecting…", though here that's gone almost before you can read it.

A page waits like that even while no node runs at all. Press Ctrl-C, leave the page on the
screen, and run `./run.sh` again: within a few seconds the page is back, with nothing for you to
do.

Now reload the page while node 0 is stopped, and it fails: the browser asks for
`127.0.0.1:8080`, node 0's own address, and nothing answers there. In production the shop has
one name, which the cluster's own DNS answers with the nodes that are up (Chapter 20). Type
`start 0` before going on.

## When the Majority Is Gone

Now stop nodes 1 and 2. Node 0 still serves its pages: it has everything it had, and reads
come from its own copy. But a node that's stopped tells the others as it goes, so node 0 knows
that it's alone, and a notice at the top of the page says so: "Changes can't be saved just now."
Press "One more" all the same, and the page says at once:

> That couldn't be changed just now: the shop can't reach enough of its servers. Try again
> in a moment.

and the stock on the page hasn't changed. One node of three can't decide anything, and node 0
knows it, so it doesn't try: nothing was saved.

A node that can't make changes tells its live pages to look for another. Here there isn't one,
so the page stays, and goes on looking. Start either node again: the notice goes, and changes
work once more.

Nodes that crash tell nobody. Type `kill 1` and `kill 2` instead, and node 0 finds out only from
their silence: it refuses changes after two or three seconds, and shows the notice about three
seconds after that, in case they were only slow.

So there's one exception. If the majority crashes, and you make a change before node 0 has
noticed, the change has been sent, and nobody can say whether it was saved until the servers
are back. The page waits five seconds for an answer (`write_timeout_ms` in the database's
configuration), then says the same as before, which is more than it knows. For stock taking
that's harmless: once the servers are back, look at the stock, and see. What it shows then is
what was saved, as an old change never turns up later.

::: warning
**Every change waits for a majority, and stops without one.**

A change is accepted only once most of the nodes have recorded it, so every write takes at
least one network round trip to a majority of them. On a cluster spread over four
continents, that's up to a couple of hundred milliseconds a change, wherever the user is.
And if a majority can't be reached (two nodes of three are down, or the network splits the
cluster), changes are refused until it's back. Nodes on the losing side of a split go on
showing what they had, but can't change it.

Haplak chooses being right over always accepting writes. That's the correct choice for money
and stock, but not for an application that must take writes through any outage, or that
needs thousands of writes a second to one row. For those, look at systems that accept
writes locally and reconcile them later.
:::

Why refuse? Because the alternative is worse. If node 0 accepted the change alone, nodes 1
and 2 might at the same moment be accepting a different change to the same stock, from a
customer on their side of a broken network. When the network healed, the shop would have
sold the same teapot twice, and no rule could say which sale stands. A majority can't be on
both sides of a split, so at most one side decides anything.

This test stops one node, then a second, and checks both behaviours:

```{.rust include="ch04/tests/cluster.rs" anchor="majority"}
```

## Consensus Without Timeouts, Informally

The nodes agree on the log's order with QuePaxa,\index{QuePaxa} a consensus protocol
published in 2023 by Pasindu Tennage, Cristina Băsescu, Lefteris Kokoris-Kogias, Ewa Syta,
Philipp Jovanovic, Vero Estrada-Galiñanes and Bryan Ford, in "QuePaxa: Escaping the
Tyranny of Timeouts in Consensus" (SOSP 2023, <https://doi.org/10.1145/3600006.3613150>).
You don't need its details to build the shop, but its shape explains what you've just seen.

Each slot of the log is decided separately. A node with something to propose (a batch of
transactions, often from several nodes) offers it for the next slot, and nodes record
proposals for that slot. A value is decided once a majority has recorded it in a way that
no later proposal for that slot can overturn. Since any two majorities of three share at
least one node, two different values can never both be decided for one slot, whichever
nodes have crashed and whatever messages are lost.

In the normal case, one node acts as a leader, and a slot is decided in a single round
trip from it to a majority, as in Raft or Multi-Paxos. What sets QuePaxa apart is what
happens when that leader is slow or gone. Protocols like Raft wait for a timeout before
they suspect the leader and elect another, and a timeout set too short causes needless
elections while one set too long leaves the cluster idle. QuePaxa never relies on timeouts,
for safety or for progress: other nodes may start proposing after short *hedging*
delays,\index{hedging} several proposers can work on a slot at once without undoing one
another, and a randomised core settles any contest. A slow node costs a little time, not an
election.

Chapter 23 goes inside the protocol, and the simulator that tests it.

## Fresh Enough: Local, At-Least and Latest Reads

Every node holds the whole shop, but each applies the log a moment after it's decided, so
for a few milliseconds after a change, one node may have it and another not yet. Chapter 3
listed the freshness a read can ask for; with three nodes, the difference is real:

- `Freshness::Local` reads what this node has. The pages in this chapter all read this way,
  and a watch brings them any change a moment later, so they're never stale for long.
- `Freshness::AtLeast(slot)` waits until this node has applied a given slot, such as the
  one a visitor's own last change committed at. Chapter 7 keeps that slot in the session,
  so a customer who changes something on one node never sees an older shop on another.
- `Freshness::Latest` asks the other nodes how far the log has been decided, and
  waits until this node has applied that much, so it sees every change acknowledged
  anywhere before the read began (a *linearisable*\index{linearisable} read, in the
  literature's term). It costs a round trip.

This test puts the three side by side. It changes the kettle's stock on node 0, then reads
it on node 2 straight away, 50 times with each freshness, counting the reads that missed the
change and timing them:

```{.rust include="ch04/tests/cluster.rs" anchor="fresh"}
```

1. `write` returns once node 0 has applied the change. What it returns says which slot the
   change committed at (`committed.slot`), and what the closure returned
   (`committed.value`: the new stock).
2. The slot is all `AtLeast` needs: node 2 waits until it has applied that far, and no
   further.
3. `AtLeast` and `Latest` reads never miss the change. A `Local` read may.

Run it, and it prints what it found:

```console
$ cargo test --test cluster how_fresh -- --nocapture
...
       Local: 31 of 50 stale, 222.2µs a read
     AtLeast:  0 of 50 stale, 472.1µs a read
      Latest:  0 of 50 stale, 1.2ms a read
```

The numbers vary from run to run and machine to machine, but their shape doesn't. Most
`Local` reads, made a moment after the change on another node, missed it. `AtLeast` never
does, and costs only a short wait for node 2 to apply a slot it was about to apply anyway,
with no messages sent. That makes it the read to use after a visitor's own change, which is
why Chapter 7 keeps the slot of their last change in the session. `Latest` never
misses either, and needs no slot from anyone, but every read costs a round trip to the other
nodes, even when nothing has changed. On a laptop that's a millisecond; between continents
it's a hundred or more.

## Every Node Checks Every Other: State Digests

Consensus makes every node's *log* the same. But each node applies that log with its own
copy of the code, to its own disk. A bug in a new release that only one node runs so far, or a
disk going bad, could make that node's *database* differ from the others' without anyone
noticing. So the nodes check.

Every 16 slots, each node's database publishes a *digest*\index{state digest} of its
contents: a short fingerprint that changes if anything in it does. Nodes carry their latest
digests on the messages they already send one another, so the check costs nothing extra.
If a node finds that a majority of the others agree on a digest that differs from its own,
it's the one that has gone wrong, and its database stops applying, with a message saying to
delete its file and start it again, to rebuild from the others.

`run.sh` makes the same check at the end. Press Ctrl-C, and once the nodes have stopped it
compares their database files:

```console
^C
n0 | stopped
n1 | stopped
n2 | stopped
.haplak/dev/n0.redb: next slot 4, next index 4, state a0a617617f2adf1f3d76...
.haplak/dev/n1.redb: next slot 4, next index 4, state a0a617617f2adf1f3d76...
.haplak/dev/n2.redb: next slot 4, next index 4, state a0a617617f2adf1f3d76...
agree: all 3 databases are at slot 4 with identical contents
```

(The `state` lines are shortened here.) The shop binary's `verify` subcommand does this for
any set of stopped nodes: `shop verify --config n0.json --config n1.json ...`.

## Summary

The shop now runs on three nodes. Each holds the whole shop, serves pages from its own
copy, and applies every change in the log's order. Stop one node and the others carry on;
start it again and it catches up. Stop two and the last one keeps showing the shop, but
refuses to change it, because one node of three can't decide anything. Watches bring every
change to every open page on every node, a read can ask to be as fresh as it needs, and the
nodes compare digests of their databases to catch any that goes astray.

In the next chapter, the shop's staff get a proper form for the catalogue, one that checks
what they type as they type it.
