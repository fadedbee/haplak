# Watching It Run

Kettle & Crumb is deployed, and its customers are shopping. Now you need to know how it's
doing without logging in to each machine: whether every node is up, whether they agree, how
full their disks are getting, and what went wrong when something did. This chapter covers the
ways a Haplak app tells you: a status page and the data itself for its admins, its logs, its
metrics for a monitoring system, and its health check. Then it looks at the trouble only a
replicated system has, a node whose database disagrees with the others', and what to do about
it; and at the errors any web app has, reported where you'll see them.

## The Status Page

Every node knows how the cluster looks from where it stands: which nodes it has heard from,
and how recently; which one is leading; how far it has got through the log; whether its
clock agrees with the others'. `haplak::status` turns that into a page, for admins, and the
shop adds it to its admin pages with one line:

```{.rust include="ch22/src/lib.rs" anchor="status"}
```

It lives at `/admin/status`, in the shop's own layout (the layout's bar gains a "Status" link
for admins), and lets only admins in, as haplak-auth's users page does. It shows:

- whether the node is **serving** (most nodes are up, and it has caught up), and if not, why;
- the **cluster**'s name and size, and how many of its nodes are **functioning**, against the
  quorum it needs ("3 of 5 nodes functioning (a quorum is 3)"), flagged when too few are;
- the **leader**, and how many changes the node has **applied** of those it knows were
  decided;
- the **log**: where it starts (after compaction, Chapter 20), its size, and how often it has
  been compacted;
- the node's **clock**, against the cluster's (a node more than a minute out proposes nothing
  until its host's clock is set right, which it notices without a restart);
- whether its database **agrees** with the other nodes' (below);
- any **failing deadlines** (Chapter 10): which row, how often this node has tried it, and
  what went wrong the last time;
- the files kept beside the log, and how long the node has been up;
- with HTTPS, its **certificate**: the names it carries and how many days it has left,
  flagged with fewer than 14 (it's renewed with about 30 left, so fewer means renewing has
  failed), or while the first is still being ordered;
- how many **live pages** are open on the node (its WebSockets: roughly, browser tabs), and
  how many large messages to other nodes it has dropped because their queue was full;
- and **every node**: up or not, its address, when it was last heard from, and the round trip
  to it, the latest and the lowest seen.

The page looks again every second, so it's a live view of the cluster: stop a node and,
within a second or so (a few seconds, if it crashed), every other node's page shows it "not heard from". Each node's page is
that node's view. Open `https://node2.kettle-and-crumb.example/admin/status` to see the
cluster as node 2 does (each node's certificate carries its own name, Chapter 20, and you
log in there separately, since a cookie belongs to one name). For a moment after a failure,
two nodes may see the cluster differently.

```{.rust include="ch22/tests/watching.rs" anchor="status"}
```

The page is in French for an admin who reads French, like the rest of the shop: haplak has a
catalogue of its own now, beside haplak-view's and haplak-auth's.

## The Data Pages

The status page says how the cluster is. `haplak::data` says what's in it: the questions
Chapter 3's console answers, as pages, of a node that's running. The shop adds them with
another line, and the layout's bar gains a "Data" link:

```{.rust include="ch22/src/lib.rs" anchor="data"}
```

`/admin/data` lists every table, the framework's included, and how many rows each has. A
table's page shows its rows, the newest first, and finds others by key or by any index, typed
as the console takes them: `2400..` in the `on_sale` index is every product still sold at £24 or
more. A row's page shows its fields in full, with a link wherever one names another row, and
links to the rows that may name it: from an order to its customer, and from a customer to
their orders, or from an order to its lines, and from each line to its product.

The view has a page too, listed as "Stock (a view of Product)": the products' rows, with
what's held, available and sold beside each, worked out as the page is read. And under a
table's rows are the totals the database keeps of it, such as `BasketLine`'s
`quantity_by_product`.

They only read, and only admins get in. Even so, an admin needn't see everything: a field
marked `#[export(skip)]`, such as a user's `email` or a delivery's `street`, shows as
`(hidden)`, and one marked `#[secret]`, such as `password_hash`, as `(secret)`. Nor can rows
be looked up by an index of such a field, since trying addresses until one is found would
show it.

```{.rust include="ch22/tests/watching.rs" anchor="data"}
```

Mark your own models' fields the same way: `#[export(skip)]` for what's personal, and
`#[secret]` for what no one should ever read, such as a token. Exports leave both out
(Chapter 15).

## Logs and Metrics

### Logs

Each node writes what it has to say to standard output and standard error, one line at a time,
starting with its name (`n0:`). Under `run.sh` those lines appear in your terminal; under
systemd they go to the *journal*:

```console
$ journalctl -u shop --since today
$ journalctl -u shop -f              # as they come
```

A healthy node says little: that it's serving, that it seeded or migrated something, that it
caught up from a snapshot. Emails go there too while no mail server is configured
(Chapter 19). Anything worth a person's attention is a line of its own, saying what to do:
a migration waiting for every node to run new code (Chapter 14), a certificate order that
failed and when it will be tried again (Chapter 20), a database that disagrees with the
others (below), and every error report (the last section).

### Metrics

For graphs and alerts, every node serves its figures at `/metrics`, in the text format
Prometheus reads (and so does nearly every monitoring system):

```console
$ curl -s http://127.0.0.1:8080/metrics
# HELP haplak_up 1 if this node serves: most nodes are up, and it has
# caught up (as /up says).
# TYPE haplak_up gauge
haplak_up 1
...
haplak_node_functioning{node="0"} 1
haplak_node_functioning{node="1"} 1
haplak_node_functioning{node="2"} 1
haplak_peer_rtt_seconds{node="1"} 0.002479
haplak_peer_rtt_seconds{node="2"} 0.003231
...
haplak_applied_slots 9
haplak_known_decided_slots 9
haplak_log_bytes 68769
haplak_clock_offset_seconds 0.001
haplak_digests_agree 1
haplak_db_bytes 282624
haplak_http_responses_total{class="2xx"} 2
haplak_http_responses_total{class="5xx"} 0
haplak_live_pages 1
...
haplak_live_page_rtt_seconds_count 1
...
```

These are the status page's figures as numbers, with the database's size, the HTTP
responses the node has given, by class, and its live pages. The shop's code doesn't mention
them: `haplak::App` serves `/metrics` beside `/up`, and counts every response.

Two of the live pages' figures answer questions the status page can't:

- **How far away are the customers?** `haplak_live_page_rtt_seconds` is a histogram of the
  round trips to visitors' browsers: the node pings each live page a second after it opens,
  then every 30 seconds, and browsers answer by themselves. If many take 200 milliseconds or
  more, a node nearer them would help (Chapter 20).
- **Did pages move when a node went?** `haplak_live_pages_moved_total` counts the pages that
  came back after losing their connection, by why (`lost`, `stopping` or `cannot-serve`, as
  the page says) and by the name they came back at (`own`, a node's name, or a `fresh` one,
  Chapter 20); `haplak_live_page_move_tries_total` counts their attempts. After a
  deployment, the other nodes should count about as many `stopping` pages as the stopped node
  had open. A page that never got back can't say so, so a shortfall is the sign to look for.

`/metrics` answers only requests from the node's own machine; anyone else gets 404, as if it
weren't there. So run the collector on each host (a Prometheus agent, or Grafana's, sending to
wherever you keep your graphs), or reach it through an ssh tunnel. On a deployed host, the
collector asks through haplak-mux, at `http://127.0.0.1/metrics` with the shop's name as its
`Host` (the node's own port expects the PROXY header the mux sends, and the mux says the
request came from the host itself). The firewall (Chapter 20) needn't change.

```{.rust include="ch22/tests/watching.rs" anchor="metrics"}
```

A few alerts catch nearly everything that goes wrong:

| Alert when | For | Because |
|---|---|---|
| `haplak_up == 0` | a minute | the node isn't serving: down, cut off, or catching up |
| `haplak_nodes_functioning < haplak_nodes` | five minutes | a node is down: one more and the cluster stops |
| `haplak_digests_agree == 0` | at once | a database differs from the others' (below) |
| `haplak_clock_in_step == 0` | five minutes | the node's clock is out, so it proposes nothing |
| 5xx responses rising | five minutes | pages are failing: read the error reports |
| the disk over 80% full | an hour | a node refuses new files before its disk fills (Chapter 20) |

## Health Checks

`/up` is the shortest check of all, as Rails' is: it answers **200** when the node is serving,
and **503** when it isn't, for one of two reasons. Either too few nodes are up for anything
to be decided (writes would wait), or the node is still catching up with changes made while
it was away. (A node that can't go on at all, because its disk has failed, say, doesn't answer:
the program says why in its log and exits, so that visitors are sent elsewhere, and systemd
starts it again.) Load balancers, uptime monitors and `deploy.sh` (which waits for each node's
`/up` before restarting the next) need nothing more. Asked from the node's own machine, it
also says why, which is what `shop status` shows:

```console
$ shop status --config n0.json
n0: up (200)
{
  "functioning": 3,
  "known_decided": 8,
  "next_slot": 8,
  "node": 0,
  "nodes": 3,
  "state": "serving"
}
```

With HTTPS (Chapter 20), `/up` and `/metrics` are still answered on plain HTTP, port 80,
where every other request is sent to HTTPS: a monitor on the machine needs no certificate.

::: note
A node that isn't serving still answers pages: a customer can browse the catalogue on a node
whose peers are down. `/up` is for steering *new* visitors elsewhere, not for turning
visitors away; the cluster's DNS (Chapter 20) steers by whether nodes are heard from, which
is close to the same thing.
:::

## When a Node Disagrees: Digests, Outvoting and `verify`

Consensus makes every node's log the same. Each node then applies the log to its own
database, and if they all apply it the same way, their databases are the same. "If" is
doing a lot of work there: a bug in how a new version applies the log, on the one node that
runs it so far, or a disk that gives back something other than what was written to it, would
make one database differ, silently, from then on.

So the nodes check as they go. As each node applies the log, it keeps a *digest*: a short
hash, rolled forward after every change, of what happened to each transaction (committed,
with what it wrote, or refused, and why). Every 16 changes it sends its digest with its
ordinary messages to the others, so checking costs no messages of its own. Each node compares
its digests with its peers' at the same points in the log, with one of three outcomes:

- **They agree.** The usual case, and what the status page and `haplak_digests_agree` say.
- **Another node differs, but not a majority.** This node is probably right; the status page
  says so, and the other node will find out for itself.
- **This node is outvoted:** a majority agree with each other and not with it. It's the one
  that went wrong, so it stops applying changes at once, rather than serve wrong answers,
  and says what to do:

```text
n2: this database differs from a quorum's after slot 18233: stop, delete its file, and
start again to rebuild it (from a peer's snapshot, or the log)
```

Rebuilding is safe because the database can always be made again from the others: a node
started without its database file fetches a snapshot of a peer's, and carries on from the log.
The other nodes keep serving throughout.

Digests compare what the nodes *did*; they can't see a database file damaged on disk
afterwards. `verify` can: it hashes everything in each database (every row, every index
entry, the schema) and compares the hashes. `run.sh` runs it whenever you
stop a local cluster (it's the `agree: all 3 databases` line you've seen since Chapter 4), and
Chapter 18's `check.sh` ends with it. For a deployed cluster, copy the databases of stopped
nodes (or of backups) to one machine, and run `shop verify --config ...` with a config for
each. It prints each database's slot and a hash of its contents, then `agree` or `DIFFER`:
databases stopped at different slots differ too, so stop every node first.

## Error Pages and Error Reports

When a page panics, haplak-view catches it. A plain request gets an error page in the
visitor's language, with status 500; a live page is reloaded, which mounts it afresh. Either
way, the node carries on, and the panic becomes an *error report*: what went wrong and where
in the code, the path asked for (never its query, which may hold a token), the route it
matched, who was logged in, and the backtrace. Each report goes to the app's *reporter*. The
shop's writes reports to the journal, each line tagged with its node, so `run.sh` shows them
as that node's lines and `journalctl` finds them:

```{.rust include="ch22/src/lib.rs" anchor="reporter"}
```

A report from a basket page that panicked would read, for example:

```text
n0: panicked at src/pages/basket.rs:88:14: no such line
n0:   path /basket
n0:   route /basket
n0:   user ann
n0:   | ...
```

Any type implementing `haplak::view::ErrorReporter` (one method, `report`) can be the
reporter instead: one that sends reports to an error tracker, or emails the admins (with a
limit, so a page that panics a thousand times sends one email). The test client's
`MemoryReporter` keeps them, for tests that check a fault is reported.

Pages that aren't errors of the shop's (a page that doesn't exist, one the visitor may not
see) get their own pages, in the visitor's language, with the right status: Chapter 18's
table checks each.

## Summary

The status page shows admins the cluster as one node sees it, live: who's up, who leads, how
far each has got, and whether the databases agree. The data pages show them what's in it, but
for what a model marks as personal or secret. The logs say little until something needs
a person. `/metrics` gives the same figures to a monitoring system on the node's own machine,
and a handful of alerts covers most trouble. `/up` answers 200 or 503, for load balancers and
`deploy.sh`. Nodes compare digests of their databases as they go: a node outvoted by the
others stops, and is rebuilt from them. Panics become error pages for visitors and error
reports for you.

In the next and last chapter, you'll look inside Haplak: how the nodes agree, how that's
tested, how live pages work, and how the database applies the log.
