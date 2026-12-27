# Inside Haplak

You've built, deployed and secured Kettle & Crumb without needing to know how Haplak does what
it does, which is how it should be. But a framework you can't see inside is one you can't
trust in an emergency, or reason about when something surprises you. This last chapter opens
the three layers in turn: how the nodes agree on a log, how that's tested more thoroughly than
a real cluster ever could be, how a live page is kept up to date in the browser, and how the
database turns the log into the same tables on every node.

## How QuePaxa Reaches Agreement

At the bottom is a replicated **log**: a list of *slots*, each holding a batch of commands,
which every node must agree on, in the same order, even while some nodes are down and
messages are lost. Haplak's consensus layer implements **QuePaxa**, a protocol published in
2023. Like Raft or Multi-Paxos, it decides a slot in one round trip when things go well.
      Unlike them, it never waits for a timeout to decide a leader has failed, which is what
      lets the shop carry on smoothly when a node dies.

### Recorders, proposers, learners

Every node plays three parts:

- As a **recorder**, it stores, for each undecided slot, a small register: the step it has
  reached, the first value it was given at that step, and the best values of this step and
  the one before. Recorders never decide anything; they remember.
- As a **proposer**, it tries to get a value (a batch of commands) decided for a slot, by
  asking every recorder to record it, step after step, and waiting for a majority to answer.
- As a **learner**, it applies decided slots in order, and fetches any it missed from its
  peers.

### The fast path

Each slot has a **leader**, known in advance from the log itself (whoever won the slot eight
before it). The leader proposes its batch with the highest possible priority. If a majority
of recorders all report that same proposal as the first thing they saw, it's decided: one
round trip, just as with a Raft leader. Nearly every slot goes this way: in the simulator
run below, 264 of 293.

### The slow path, and why it always finishes

When the fast path fails (the leader died mid-slot, or two proposers raced), the slot goes on
in **rounds** of four steps. In each round, every proposer gives its value a fresh *random*
priority, and the proposers converge on the best value they see. A proposer that finds another
further ahead doesn't fight it, as competing Paxos proposers do: it adopts the other's value
and helps it along. With random priorities, each round decides with a probability of at least
a half, whatever the network does, so a slot needs fewer than two rounds on average. No round
ever waits for a timeout.

### Hedging instead of timeouts

What if the leader simply goes quiet? Raft waits for an election timeout, typically a second
or more, during which nothing is decided. QuePaxa's other nodes *hedge* instead: the node
next in line after the leader starts proposing for a slot once it has been quiet for one
*hedge delay* (a few round trips, measured as the cluster runs), the next node after two,
and so on. A hedge against a leader that was merely slow does no harm, since proposers
cooperate, so the delays can be short. The node that wins a slot this way leads the slot
eight later, so leadership moves away from a dead node by itself.

That's why stopping a node in Chapter 4 never held the shop up for an election: the
nodes still up carried on within a few round trips.

### What else the log carries

Around that core, the consensus layer also deduplicates commands (one submitted twice, to two
nodes, is applied once), batches many commands into one slot under load, gives every slot an
agreed time (Chapter 10), answers *read index* requests for linearisable reads (Chapter 4's
`Freshness::Latest`), compacts the log and ships snapshots (Chapter 20), and carries
blobs beside the log (Chapter 12).

## Testing Consensus with a Deterministic Simulator

A consensus protocol's bugs live in rare interleavings: a node that dies after sending one
message but before writing to disk, a message duplicated and delayed past a restart. A real
cluster almost never shows you one, and never twice. So the consensus layer is tested in a
**simulator** that runs the real protocol code (the same `NodeCore` the nodes run), with
simulated time, network and disks:

- every future event (a packet in flight, a node's next tick, a client's submission, a
  scripted fault) sits in a queue ordered by time, and the simulator takes them one at a time,
  so a run is a pure function of its *seed*;
- packets are lost (5%), duplicated (2%), delayed and reordered; clocks can be wrong;
- a killed node can die part-way through what it was doing: after sending, before its disk
  write, with half a line in its write buffer;
- and the same seed always gives the same run, so any failure can be replayed, stepped
  through and fixed.

Here is the default scenario, which kills and restarts nodes (including the leader, and
including so many that nothing can be decided for a while), with five nodes:

```console
$ haplak-consensus sim --seed 42
...
     5.005s  kill n1
     5.016s  kill n2
     6.500s  live: [0, 4] (BELOW QUORUM)
     6.504s  kill n3
     9.000s  restart n1 (log 52 entries)
     9.000s  live: [0, 1, 4] (quorum)
...
    13.103s  n3 installs a snapshot of n0 at slot 136
    30.000s  scenario over, draining

=== results (simulation, seed 42, fixed schedule) ===
log lengths:         [292, 292, 292, 292, 292]
submissions:         275 (275 acknowledged, 0 timed out, 0 failed)
decisions:           264 fast path, 29 slow path, 37 hedged proposals
compactions:         28 (every 40 slots, keeping 10), 1 snapshots installed
converged:           yes, all logs identical
faults:              5 kills (5 mid-batch, 2 buffered disk lines lost),
                     5 restarts
messages:            12786 UDP (610 lost, 250 duplicated), 330 TCP ...
safety:              OK (every decision agreed, no duplicates, all acks
                     present, one leader proposal per slot, every read
                     index covered every earlier ack)
```

Throughout the run and at the end, the simulator checks the properties that matter: no two
nodes ever decide different values for a slot (in any incarnation, including the history a
node reloads after a restart); no command is applied twice; every write a client was told
had committed is in the log where it was told; and every read index covers every write
acknowledged before it. `cargo test` runs many seeds, and random fault schedules (partitions,
a leader killed and restarted within milliseconds) find what fixed ones miss: several of the
protocol's subtler rules were added because a seed found a counterexample.

The same harness runs with an application on top. haplak-db's own tests run a database on
every simulated node, so its transactions, compaction and snapshots are checked across the
same faults. Running *your* app's transactions there is the Draft note in Chapter 6.

## How haplak-view Speaks LiveView

Phoenix LiveView, the Elixir framework haplak-view follows, has a small JavaScript client
that does the browser's half of every live page. haplak-view serves that client unmodified,
and speaks its protocol from Rust. A page's life has three parts.

**The first render** is plain HTTP. The route mounts the view and renders it whole, inside the
layouts, so the page works (and search engines see it) before any JavaScript runs. The page
carries a signed token naming the view, and the CSRF token.

**Joining.** The client opens a WebSocket to `/live`, presenting the CSRF token; haplak-view
checks it, and that the request came from the page's own site. The session comes from the
cookie, never from the page. The client then *joins* the view: haplak-view checks the page's
token, runs the session's checks (the shop's admin check, Chapter 8, say), mounts the view
again, now connected, and replies with the whole render. Every message is a Phoenix channel
message, a JSON array:

```text
["4", "4", "lv:phx-a1b2c3", "phx_join", {"url": "...", "session": "..."}]
```

**Diffs.** This is where the work is saved. A template compiles, when the crate builds, into
*statics* (the fixed HTML between expressions, stored once in the binary) and *dynamics* (the
values of the expressions). The first render sends both. After every event, the view renders
again, and haplak-view compares the new dynamics with the last ones it sent: only those that
changed go to the browser. When a basket takes the last-but-six of a product, the catalogue
page's browser is sent something like:

```text
{"0": {"k": {"2": {"3": "6 in stock"}, "kc": 4}}}
```

(the page's first dynamic part, the list: in its third entry, the fourth dynamic part is now
"6 in stock", and the list still has four entries), not the page. Lists that have `:key`s are
matched by key, so an entry that moved is sent as the number of the place it was, and a list
that grows sends only the new entries (Chapter 16).

haplak-view's tests include a port of the client's own merge code: every diff the server
sends is merged as the browser would merge it, and must give exactly the HTML the server
would render afresh. The test client you've used since Chapter 2, `LiveClient`, merges diffs
the same way, which is why the book's tests can read a live page's HTML at all.

## How haplak-db Applies the Log: Validation, Versions and Digests

The database is where the log becomes tables. Chapter 3 said a transaction runs on one node,
and is applied on every node in the order the log gives; here's what that means.

**Running.** `db.write(|tx| ...)` runs the closure on the node the request came to, against
a snapshot of its database. Every read is recorded, with the *version* of what it read (the
position in the log of the change that last wrote the row, or "absent"); a scan records its
range, and a count or a total the number it found. Every write is recorded too. Nothing is
changed yet. The closure's result is an *envelope*: the reads, with their versions, and the
writes. That envelope, not the closure, goes into the log. (The closure may be run again,
which is why it must be a pure function of what it reads, Chapter 6.) The time it commits
isn't known yet, so where a row holds an `AgreedTime` (Chapter 10), the envelope marks the
place.

**Applying.** Every node applies each decided envelope, in log order, with the same rules:

1. **Fill in the agreed times.** The log gives each of its positions a time, never earlier
   than the one before, and it goes in every place the envelope marked.
2. **Check the writes** against the recorded schema: a write to a model or index the schema
   doesn't have makes the transaction invalid, and so does a write of an older model version
   once a migration has finished (Chapter 14).
3. **Validate the reads:** each row read must still have the version it had, and nothing in a
   scanned range may have been written since, and each count or total must still be what it
   was. If not, another transaction got there first: it's a *conflict*, the writes are
   dropped, and the submitting node runs the closure again on fresh data (up to `max_retries`
   times). That's how two of Chapter 9's orders never got the same number.
4. **Check the rules** against the state the writes would leave: unique keys, references that
   must name a row, and bounds, such as a product's stock never being below what baskets
   hold. If one is broken, the transaction is *refused*, and its writes are dropped. That's
   how Chapter 6's last copy of a book went into one basket, and not two.
5. **Apply the writes,** each row taking this transaction's position in the log as its new
   version, and each `#[sum]`'s totals moving by what the writes changed. Nothing is read to
   move a total, so two baskets taking the same teapot don't conflict.

Every node applies the same envelopes in the same order with the same rules, against the same
state, so every node reaches the same outcome (commit, conflict or refusal), and holds the
same tables.
Nothing here reads a clock (the times are in the log) or the node's own id: that's what makes
it deterministic.

**Digests.** After each slot, the database rolls a digest forward over every transaction's
outcome, and every 16 slots publishes it through the consensus layer's messages (Chapter 22).
If the rules above ever didn't hold, because of a bug, the node that went wrong is outvoted
and stops, rather than serve a database that differs from the others'.

## Summary

QuePaxa decides each slot of the log in one round trip through a known leader, and otherwise
in randomised rounds that always finish, with other nodes hedging instead of waiting for
timeouts. It's tested in a deterministic simulator that runs the real protocol code through
lost, duplicated and reordered messages, and nodes dying mid-write, checking that decisions
never differ. haplak-view renders a page over HTTP first, then keeps it live over a WebSocket,
sending only the dynamic parts that changed. haplak-db runs transactions on one node and
records their reads and writes; every node validates the reads, checks the models' rules, and
applies the writes, in log order, so all reach the same tables, and digests check that they
did.

That's the whole stack: one binary, from the consensus protocol to the page in the browser.
