# One Binary, the Whole Stack

Most web applications need half a dozen programs running before they serve their first
page, and someone to keep each of them running afterwards. A Haplak\index{Haplak}
application needs one: Haplak is a Rust framework that puts live pages, a replicated
database and the agreement between machines into a single binary. You run that binary on
three or five machines, and the application keeps working while some of them are down.

This chapter has no code. It shows what a typical stack costs, what the finished shop does,
which parts of Haplak do what, how it compares with frameworks you may know, and, most
importantly, the two limits that rule it out for some applications. Read those before you
build anything on it.

## What a Typical Web Stack Costs to Run

Picture a modest shop built the usual way. Its pages come from a Rails, Django or Express
application. Behind that sit:

- a database server, PostgreSQL or MySQL, with a replica in case the first one fails, and
  something to promote the replica when it does;
- a cache and message broker, often Redis, for sessions, background jobs and anything that
  must reach every application server;
- a worker process for background jobs: sending email, emptying abandoned baskets;
- something to push changes to open pages, if the shop shows live stock (a WebSocket
  server, or a hosted service);
- a reverse proxy or load balancer in front, and a tool to renew its TLS certificates;
- DNS, usually with a provider, pointing at the load balancer.

Each of these is a program to install, configure, upgrade, monitor and back up. Each has its
own way of failing. The application is only as available as the least available of them,
and the team needs to understand all of them to find out why the shop is down at two in
the morning.

None of this is wrong. These are mature tools, and large applications need them. But for a
shop, a booking system or a small business's records, the stack is most of the work, and
most of the risk.

## A Tour of the Finished Shop

By the end of the book, Kettle & Crumb sells teapots, kettles and books on baking. Here is
what it does, and in which chapter you build each part:

- **A catalogue that updates itself.** Customers browse the products and their stock
  (Chapter 3). When a basket on any machine takes the last teapot, every open page on every
  machine shows it at once (Chapter 4).
- **Forms that check as you type.** The admin's product form shows a problem beside a field
  while it's being filled in (Chapter 5).
- **Baskets that are never oversold.** Two customers on two machines reach for the last
  teapot at the same moment; one gets it, and the other is told, correctly (Chapter 6).
- **Customers and admins.** Registering, logging in on any machine, invitations, and closing
  registration for every machine at once (Chapters 7 and 8).
- **Checking out.** An order is one transaction, and the confirmation email is sent once, by
  one machine, after it commits (Chapter 9).
- **Pictures, personal data and forgetting.** Product pictures replicated to the cluster,
  and a customer's personal data deleted from every machine when they ask (Chapters 12
  and 13).
- **Running in production.** A five-node cluster on four continents, with its own DNS and
  its own certificates (Chapters 19 to 22).

All of it is one Rust program. Each machine runs the same binary, with a small JSON
configuration file saying which node it is and where its peers are.

## The Pieces: haplak-view, haplak-db and the Consensus

An application depends on one crate, `haplak`, which brings in the others. You'll meet
three of them constantly:

haplak-view\index{haplak-view}
:   Live pages, rendered on the server. A page is first sent as ordinary HTML. The browser
    then opens a WebSocket, and from then on the server keeps the page's state, handles its
    clicks and form changes, and sends only the parts of the HTML that changed. It speaks
    the protocol of Phoenix LiveView, so the browser runs LiveView's own JavaScript client,
    unchanged. You write the page as a Rust struct and a template.

haplak-db\index{haplak-db}
:   The database. Every node holds all of it. Your tables are Rust structs, and you read and
    write them in transactions: a closure that reads some rows and writes others. A
    transaction runs on one node, against that node's copy, and what it read and what it
    wants to write are sent to every node as one entry in a shared log. Every node checks
    the entry in the same order, and either applies it or rejects it, so every copy stays
    the same.

haplak-consensus\index{haplak-consensus}
:   The shared log. It implements QuePaxa,\index{QuePaxa} a consensus protocol: a way for
    machines to agree on the order of a log's entries, even when some of them crash or the
    network loses messages. An entry is decided once a majority of the nodes have recorded
    it. QuePaxa doesn't rely on timeouts to make progress, so a slow or failed node doesn't
    stall the others while they wait to notice that it has gone.

Around those three are smaller crates you'll add as the shop needs them: haplak-auth for
users and logins, haplak-mail for email that is sent once by one node, haplak-export for
getting your data out into PostgreSQL or MariaDB, and haplak-tls for certificates from
Let's Encrypt.

## How Haplak Compares with Rails, Django and Phoenix

If you've built applications with Rails or Django, much will be familiar: models,
templates, forms with validation, sessions, an admin. The difference is underneath. Those
frameworks are stateless application servers in front of a database server, and they scale
by running more application servers against the same database. Haplak has no database
server. Each node holds the database itself, so a page reads its data from the same process
that renders it, without a network round trip.

Phoenix is the closest relative. Haplak borrows LiveView's design and its client, and like
an Elixir cluster, Haplak's nodes form a cluster of peers. But a Phoenix application still
keeps its data in PostgreSQL, while a Haplak application's data lives in the cluster.

Table 1-1 puts the main parts side by side.

Table: Table 1-1. Where each framework keeps what.

| Concern | Rails or Django | Phoenix | Haplak |
|---|---|---|---|
| Data | A database server | A database server | Every node, agreed by consensus |
| Live pages | ActionCable or channels, plus JavaScript | LiveView | LiveView's protocol, served from Rust |
| Background jobs | A queue (Redis) and workers | Processes, or a job library and the database | The database: a row says when, and one node does it |
| Sessions | Cookies, or a store such as Redis | Cookies | Signed cookies any node accepts |
| What you deploy | Several services | An application and a database | One binary, on each node |

## Two Limits to Know Before You Start

Haplak makes two choices that rule it out for whole kinds of application. They aren't
defects to be fixed later: they follow from what makes it simple to run. If either rules out
your application, it's far better to know now.

::: warning
**Every node holds everything.**

Every node holds the whole database and every file. So:

- the database must fit on the disk of every node;
- adding nodes makes the cluster more resilient, and lets it serve more readers, since each
  node answers reads from its own copy. It doesn't make the cluster bigger: five nodes hold
  five copies of the same data, and none of them can hold more than the smallest. Nor does
  it make writes faster: every change is still agreed by a majority, and applied by every
  node;
- each node also keeps the recent part of the log of changes (older parts are compacted
  into the database), so give it room for that too.

Haplak suits applications whose data fits comfortably on one machine: shops, bookings,
ledgers, case records. If yours will outgrow one machine, or produces data faster than it's
worth keeping (telemetry, logs, analytics), use a database built to be partitioned.
:::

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

You'll meet each of these again at the point where you first feel it: the first in
Chapter 3, when the catalogue is first filled, and the second in Chapter 4, when you stop
two nodes of three and watch the shop refuse to sell.

## What Haplak Is Not For

Beyond those two limits, a few kinds of application are a poor fit:

- **Analytics and reporting over large data.** Every read goes through a key or an index:
  in Rust, or in a small SQL-like language that compiles to the same reads (Appendix G), but
  with no ad hoc grouping and no query planner to rescue a read that scans a whole table.
  For reports, export the data to PostgreSQL (Chapter 15) and query it there.
- **Pages that must work offline.** Live pages are rendered on the server, so every click is
  a round trip, and a page without a connection can't change.
- **Clusters run by several organisations that don't trust each other.** The nodes of a
  cluster trust one another completely. Consensus here tolerates crashes, not lies.

Appendix F lists every limit of the design in one place, with the reason for each.

## Summary

A typical web application needs a database server, a cache, workers, a WebSocket service,
a proxy and DNS before it serves a page. Haplak replaces them with one binary per node:
haplak-view renders live pages, haplak-db holds the whole database on every node, and
haplak-consensus keeps every node's copy in the same order of changes. The price is that
every node holds everything, and every change waits for a majority.

In the next chapter, you'll create the shop's project, run it, and build its first live
page.
