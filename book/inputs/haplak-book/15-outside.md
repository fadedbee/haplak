# Talking to the Outside World

A shop isn't only pages for people. Other programs want its catalogue: a price comparison
site, a mobile app, a partner's stock checker. The shop's accountant wants its orders in a
spreadsheet or a reporting database, and search engines and feed readers want to know what's
there and what's new. In this chapter Kettle & Crumb gets a JSON API, exports of its whole
database to PostgreSQL and MariaDB, a sitemap and an Atom feed. Most of it is ordinary HTTP
routes beside the live pages; the exports come with haplak.

## A JSON API for the Catalogue

An API is a promise to programs you don't control, so it shouldn't simply serialise the
shop's own models: those change (Chapter 14 just changed `Product`), and every change would
break someone. The API has its own shape, built from the model:

```{.rust include="ch15/src/api.rs" anchor="shape"}
```

Its routes are plain axum handlers, at addresses named with the others:

```{.rust include="ch15/src/core/paths.rs" anchor="outside"}
```

```{.rust include="ch15/src/api.rs" anchor="routes"}
```

The list of products pages exactly as the catalogue does (Chapter 11), with the same cursor
and the same `still_sold`, so a program can walk every product still sold without missing
or repeating one, however the prices fall. Each page says where the next one is:

```{.rust include="ch15/src/api.rs" anchor="products"}
```

```console
$ curl -s http://127.0.0.1:8081/api/products/brown-betty-4
{"code":"brown-betty-4","name":"Brown Betty teapot, four cups","price_pence":2400,"stock":6,"description":"The classic round teapot, in red clay with a brown glaze.","discontinued":false,"url":"/products/brown-betty-4","picture":null}
```

A discontinued product (Chapter 8) is left out of the list, but asked for by its code it's
still there, with `"discontinued": true`: a program that kept its code from an old order
can still find out what became of it.

Programs ask more often than people, and less politely, so the API is rate-limited, per
client network, on each node:

```{.rust include="ch15/src/lib.rs" anchor="outside"}
```

5. A program asking more than 120 times a minute from one network gets `429 Too Many Requests`,
   with a `Retry-After`.
6. The export download, below.

```{.rust include="ch15/tests/outside.rs" anchor="api"}
```

::: note
The API reads `Freshness::Local`, as the pages do: a program asking two nodes in turn may, for
a few milliseconds, see a change on one and not the other. An API that writes would use the
plain-route pattern of Chapter 5 (check, then transact), and could return the slot its write
committed at, for the caller to ask for `AtLeast` that slot next time.
:::

## Getting Your Data Out: Exports to SQL and JSON

Haplak has no query language, and that's deliberate (Chapter 1); but the shop's owner will
want reports: sales by month, best sellers, customers who haven't ordered in a year. Those
belong in a database built for them. haplak's `export` feature writes the whole database as
PostgreSQL or MariaDB SQL, or as JSON Lines, and comes with two ways in. Turn it on beside
`auth`:

```toml
haplak = { version = "0.1", default-features = false, features = ["auth", "export"] }
```

**From the command line,** the shop's binary gains an `export` subcommand, which reads a
stopped node's database:

```console
$ ./run.sh stop 0
$ shop --config .haplak/dev/n0.json export --format postgres -o dump.sql
exported 98 rows of Product, Basket, Order, Task, Word, User, AuthSettings, InviteUsed, Email, NodeCode; every slot below 8 is included: next time, export with --since 8
$ head -24 dump.sql
-- haplak-db export (postgres): a snapshot of cluster "shop", every slot below 8 (to 2026-12-07T06:11:32.852000Z).
-- Load it into an empty database with psql: psql -d DB -f FILE.
\set ON_ERROR_STOP on
SET client_encoding = 'UTF8';
SET TIME ZONE 'UTC';
BEGIN;
...
-- Product version 2 (2bc5dff0e6dad3adfb2e14ed81f4501638a4026a71de9774efa43c4da8827e68)
CREATE TABLE "product" (
  "code" TEXT NOT NULL,
  "name" TEXT NOT NULL,
  "price_pence" NUMERIC(20,0) NOT NULL,
  "stock" BIGINT NOT NULL,
  "description" TEXT NOT NULL,
  "picture" CHAR(64),
  "added_ms" TIMESTAMPTZ NOT NULL,
  PRIMARY KEY ("code")
);
```

Every model becomes a table, with typed columns from its fields (the `#[sql(timestamp_ms)]` of
Chapter 14 made `added_ms` a timestamp), and its indexes become SQL indexes. Rows not yet
migrated are written in the current version, through the migration function. An export
records the slot it reached, so `--since 8` next time writes only the changes since: a
reporting copy can be kept up to date cheaply.

**From the browser,** admins can download an export of a running node from `/admin/export`
(the layout's "Export" link), behind the shop's own check:

```{.rust include="ch15/src/lib.rs" anchor="guard"}
```

```{.rust include="ch15/tests/outside.rs" anchor="export"}
```

::: warning
**An export is sensitive.** It holds every customer's username, every order, and every
password hash. Fields marked `#[export(skip)]` (an order's `delivery`, a user's `email`)
are left out, so addresses aren't in it unless you ask for a backup on the command line
(`--backup`), which the download never allows. Treat the file as you'd treat the database,
and remember Chapter 13: an export taken before a customer was forgotten still holds what
the export held.
:::

A JSON Lines export made with `--backup` is a backup: `shop import` loads one into a new,
empty database. Appendix D covers exports, backups (and how far restoring goes today) and
leaving Haplak altogether.

## Sitemaps and Feeds

Search engines find a site's pages from a *sitemap*: an XML list of addresses. The shop's is
built from its fixed pages and every product's, absolute, so it needs the site's address:

```{.rust include="ch15/src/feeds.rs" anchor="base"}
```

```{.rust include="ch15/src/feeds.rs" anchor="sitemap"}
```

And feed readers follow new products through an Atom feed, newest first, which Chapter 14's
`added_ms` index makes possible:

```{.rust include="ch15/src/feeds.rs" anchor="feed"}
```

1. Every product, in order of when it was added.
2. The last twenty still sold, newest first. (The sitemap leaves discontinued products out
   too: a search engine needn't send anyone to them.)
3. A time as Atom wants it: RFC 3339, in UTC.

The root layout links the feed (`<link rel="alternate" type="application/atom+xml">`), so a
browser or feed reader finds it from any page.

::: {.note title="Draft"}
Scans of a range run forwards, so the feed reads every product to take the newest twenty.
For a catalogue of thousands that's fine; a page of a reverse scan would make it cost
twenty rows at any size, and isn't built yet. (A reverse read of one row is: `last_by`
gives the newest product.)
:::

## Summary

Other programs get a JSON API with a shape of its own, paged like the catalogue and
rate-limited. The whole database goes out as PostgreSQL or MariaDB SQL, or JSON Lines, from a
stopped node's command line or from a running node's admin download, with personal data
left out unless a backup is asked for, and with each export recording where the next should start.
Search engines get a sitemap, and feed readers an Atom feed of new products, both plain
routes built from the same models as the pages.

In the next chapter, the catalogue's pages get richer: stateful components, and streams for
long lists.
