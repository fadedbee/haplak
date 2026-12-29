# Limits of the Design

Haplak makes deliberate trade-offs. This appendix gathers every limit the book mentions, so
that if you're deciding whether to use Haplak, you can read it first. For each: why it
follows from the design, what to use instead when it rules Haplak out, and what (if anything)
will ease it.

## The Two That Rule Out Whole Kinds of Application

Chapter 1 explains both, in "Two Limits to Know Before You Start".

**Every node holds everything.** The whole database and every file must fit on each node's
disk. Adding nodes lets the cluster serve more readers, but it holds no more data, and writes
no faster. *Why:* full copies are what let any node answer any read at once, and any node
rebuild from any other. *What will ease it:* nothing will remove it; it's the design. Exports
(Appendix D) let a reporting copy keep history the cluster needn't.

**Every change waits for a majority, and stops without one.** Each write costs a round trip
to most of the nodes, and while a majority can't be reached, changes are refused. *Why:*
agreement by a majority is what makes every node's database the same, with no conflicts to
resolve later. *What will ease it:* nothing will remove it. Each node's DNS answer puts
itself first, which makes a nearby node likelier for reads (Chapter 20); answering by the
customer's own address (a Draft note there) would make it surer.

## Size and Throughput

- **One log for the whole cluster.** Every change, from every node, goes through one ordered
  log, so writes don't scale with nodes. Batching makes the log carry many small changes per
  round trip, but an application doing thousands of writes a second needs measuring first.
  *Instead:* a partitioned database. *Eases it:* nothing planned.
- **Hot rows.** Two transactions that read and change the same row conflict, and one runs
  again (Chapter 9); after `max_retries` it gives up. A single counter changed by everyone is
  a bottleneck. *Instead:* a row for each writer (a basket's line), added up by a `#[sum]`,
  since changes to a total never conflict (Chapter 6).
- **Inserts into one serial table take turns** while they overlap, since each reads and
  moves the table's counter (Chapters 3 and 9): on three nodes on one machine, about 220 a
  second, against 500 with random keys. *Eases it:* reserving blocks of numbers per node,
  which isn't built.
- **Every file on every node.** Pictures and uploads are copied to every node, and each is at
  most 100 MiB by default (Chapter 12). *Instead:* an object store, with the shop keeping only
  links. *Eases it:* nothing planned.
- **Sizing figures** for very large databases (disk per row, catch-up times) aren't yet
  measured (Chapter 20, a Draft note).

## Transactions and Time

- **A transaction's closure must be pure:** no email, payment, file or clock inside it, since
  it may run again (Chapters 3 and 6). Side effects go before or after, as checking out does
  (Chapter 9).
- **A deadline may be a second or two late** (Chapter 10), and later if its transaction has to
  be tried again. *Instead:* for anything finer, such as an auction's last second, compare
  times when the change is made, rather than waiting for a deadline.
- **A deadline's function changes only the database.** Work that calls the outside world
  needs the outbox (Chapter 9), or a thread of its own.
- **No ad hoc queries.** Reads go by key, by a declared index, or by scanning a range
  (Chapter 11). They can be written in a SQL-like language (`query!`, Appendix G, and the
  console's `select`), but each still reads a key, an index or a range of one: there's no
  subquery, no join without a reference, and no grouping but by a total the model declares,
  and a query that would read a whole table warns as it compiles. The console and the data
  pages (Chapters 3 and 22) answer the same kinds of question, without code. *Instead:*
  export to PostgreSQL for reports (Appendix D).
- **No full-text search** with stemming and ranking: the shop's search is a word index of
  its own (Chapter 11). *Instead:* a search service fed by the export stream.
- **Sums are declared, not ad hoc:** a total is kept only of a whole-number field (or of what
  a function makes of a row), grouped by at most one index, declared on the model (Chapter
  11). *Instead,* for any other total: work it out from an export.
- **A view is one table's rows with totals beside them** (Chapter 6): it holds a row of one
  model, declared sums grouped by a reference to it, and whole numbers worked out from those.
  *Instead,* for rows of two tables side by side: a join in `query!` (Appendix G), or
  `tx.follow`.
- **A bound compares a field with one total** (Chapter 6): `#[at_least(..)]` says a
  whole-number field never falls below a sum grouped by a reference to its row, and
  `#[at_most(..)]` that it never rises above one. *Instead,* for any other rule: check it in the transaction, which reads what the rule is about, and so
  runs again if that changes.
- **References inside a list are refused, never cleared:** a `Ref` inside a `Vec` or a struct
  is checked (if the struct is `#[haplak::embedded]`), but removing the row it names can only
  be refused, with no `None` to set it to and no row to cascade to, and in SQL exports it's
  part of a `JSON` column, with no foreign key (Appendix D). *Instead:* a table of its own, as
  every list of the shop's is (Appendix H).
- **Finding the rows that name a row needs one link:** `tx.belonging_to::<B>(&row)` refuses a
  model that refers to the row's model through two fields; `all_by` on the one you mean
  works (Chapter 8).
- **A cascading delete is one transaction** (Chapter 13), so a row with more rows cascading
  from it than a transaction can hold (about a megabyte of changes) isn't deleted at all.
  *Instead:* delete them a batch at a time first.

## Running a Cluster

- **Fixed membership.** A cluster's nodes are set in every node's config. Replacing a machine
  with one at a new address, or growing from three nodes to five, means new configs for every
  node, at once (Chapter 20). *Eases it:* changing membership while running, which isn't
  built.
- **A node that never comes back holds migrations up,** since a migration waits until every
  node runs code that knows the new version (Chapter 14).
- **No downgrade past a finished migration:** code that only knows an older model version
  can no longer write it (Chapter 14). `deploy.sh` refuses to deploy it (Chapter 20).
- **Until Haplak 1.0, a release may change the format of the database,** and then can't read
  data from the release before. `deploy.sh` finds out before it changes anything, and stops;
  `deploy.sh wipe` starts again with no data (Chapter 20). Until then, only the minor and patch
  numbers of its version change, and a new minor version may break things. From 1.0.0 the
  numbers obey semantic versioning.
- **Upgrades to the nodes' message format** (rare) need every node upgraded at once (Chapter
  23).
- **Restoring a backup into a cluster of three** isn't yet possible (Appendix D, a Draft
  note).
- **Hosts behind NAT** (AWS, GCP) can't run a deployed node as `deploy init` writes it, since
  a node listens on the address its peers use (Chapter 20).
- **Secrets can't be changed gradually:** a new app secret logs everyone out, and a new node
  secret needs the whole cluster stopped (Chapter 19).
- **A backup or a wipe leaves data on the hosts:** `deploy.sh` backs up before a migration,
  and a wipe sets the old data aside. Both stay until you delete them, with everyone's
  personal data in them; `deploy.sh check` says so (Chapter 20).
- **DNS answers are steered by distance only loosely** (each node puts itself first, and
  resolvers may ignore the order), and resolvers may keep an answer after its node stops, so
  a page load may fail once or twice. Open live pages move by names no resolver has cached
  (Chapter 20).
- **The status page shows one node's view** (Chapter 22), and **`/metrics` answers only its
  own machine**.

## Security

- **Crashes, not lies.** The consensus protocol survives nodes that stop, lose messages or
  restart, but not one that lies. Every node holding the node secret is trusted completely,
  so one host broken into compromises the cluster (Chapter 21). *Instead:* a Byzantine
  fault-tolerant system, at a large cost in speed and complexity; for nearly every
  application, guarding the hosts is the better answer.
- **Deleting isn't immediate everywhere.** A deleted value stays in each node's log for up
  to about a day and two hours (Chapter 13). A shorter `keep_max_minutes` shortens that,
  but a node down for longer than it can't catch up from the log, and is sent a snapshot of
  the whole database instead, which for a large database is slow. The value's old page in
  each node's database file stays until it's written over, or until `haplak-db
  compact-file` rewrites a stopped node's file.
- **Deleting doesn't reach copies:** exports, backups and log archives keep what they held
  (Chapters 13, 20 and Appendix D).
- **Exports hold password hashes** and every row, unless you choose models (Chapter 15).
- **Two-factor login is codes only,** from an authenticator app, which a convincing fake
  page can still phish (though each code works once, within 30 seconds). A wrong code locks
  that user's code step for 15 minutes after five, on every node, and a login waits five
  minutes for its code (Chapter 21). *Eases it:* passkeys (WebAuthn), which can't be phished,
  aren't built yet.
- **Changing the app's secret** loses every user's two-factor login (its secret is sealed
  under a key from it), until an admin removes it for them (Chapter 21).
- **A live page's ticket,** which carries its session when it moves to another node, opens
  connections as its visitor from anywhere, until it expires (ten minutes), if someone copies
  it from the page (Chapter 20). It's the price of leaving the session cookie to the shop's
  own name.

## Pages

- **No stateful components or streams** in haplak-view yet (Chapter 16).
- **No browser tests:** the test client imitates the browser, but no test runs a real one
  (Chapter 18).
- **Some resolvers and security filters distrust never-seen names,** such as those a live
  page moves by. A page behind one moves only by the shop's own name, once the browser's copy
  of DNS lets it; `haplak_live_pages_moved_total` (Chapter 22) shows how pages came back.
- **Content isn't translated,** only messages (Chapter 17).
- **No right-to-left translation of the shop** has been tried (Chapter 17).

## What Isn't a Limit

A few things that look like limits aren't:

- **The database isn't "eventually consistent".** Every write is decided, by a majority, at
  one place in one log before anyone's told it committed, and every node applies the log in
  that order; a read can ask to be as fresh as any write acknowledged before it began
  (`Freshness::Latest`, Chapter 4).
- **There's no failover.** Nothing has to notice a dead node and promote another: the nodes
  still up carry on within a few round trips (Chapter 23).
- **A node can lose its disk.** It's rebuilt from the others (Chapter 22).
