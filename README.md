# Haplak

> [!WARNING]
> **Haplak is a new framework.** Before version 1.0.0 there is no guarantee of data format compatibility between versions and it is not suitable for production systems.

**Haplak** (Highly Available, Pragmatic Live App Kit) builds fault-tolerant web applications
in one Rust binary. Run it on three servers or five, and the application carries on so long as more than half are still working.

A web application that must keep running when a machine fails usually needs a small crowd of
systems around it: a load balancer, a reverse proxy, a database with its replicas and
failover, a job queue, a cache, a certificate renewer and a DNS provider. Each is sound on its
own, but together they're a lot to run, and each seam between two of them is a place where a
failure, or a mistake, can lose data or take the site down. Haplak puts the whole stack in the
application:

- **Live pages,** written in Rust, served to the unmodified Phoenix LiveView JavaScript
  client: no single-page app, and no API to keep in step with it.
- **A replicated type-safe database,** inside the binary: typed models, serialisable transactions,
  secondary keys, checked references, serial keys, blobs, and migrations by
  model version.
- **Consensus** (QuePaxa) deciding every change, so every node holds the same data, and any
  node serves any request.
- **Users** (registering, logging in, invitations, password resets, two-factor login),
  **email** sent once by one node, **background work** with rules for which node acts, and
  **exports** to PostgreSQL, MariaDB and JSON.
- **Production in the box:** each node serves its domain's DNS and orders its own Let's
  Encrypt certificate through it, and `haplak deploy init` and `haplak package` write a
  deployment of Debian packages, with several apps (or a staging copy) sharing hosts behind
  `haplak-mux`.

## Is Haplak right for you?

Haplak makes two choices that rule it out for whole kinds of application:

- **Every node holds everything.** The whole database must fit on each machine, and adding
  machines doesn't make room for more.
- **Every change waits for a majority, and stops without one.** Each write costs a round trip
  to the majority of the nodes.  When less than half are up, changes are refused.

For the many applications whose data fits on one machine (a shop, a booking system, an
internal tool, a club's site), that buys an application that stays up through a lost machine,
a botched deployment on one node, or a data centre's power cut.

## Getting started

Haplak needs a recent stable Rust (it's developed on 1.100, with edition 2024). Install its
command-line tool from crates.io, and create an app:

```console
$ cargo install haplak-cli
$ haplak new shop
$ cd shop
$ ./run.sh
```

This repository may be ahead of crates.io: it also has finished work that isn't released yet, whose
crates already have the coming release's version numbers. Each release has a tag (`haplak/0.8.0`).
To create an app from a checkout instead:

```console
$ git clone https://github.com/fadedbee/haplak
$ cd haplak
$ cargo run -p haplak-cli -- new shop --dir ../shop --path haplak
$ cd ../shop
$ ./run.sh
```

`./run.sh` builds the app and starts a cluster of three nodes on your machine; stop one, and
the others carry on serving.

## The crates

| Crate | What it is |
|---|---|
| `haplak` | What an app depends on: the framework's parts together, its command line, and `haplak::testing` |
| `haplak-view`, `haplak-view-macros` | Live pages for the LiveView client, HEEx-like templates checked at build time, forms, Fluent messages and ICU4X formatting |
| `haplak-db`, `haplak-db-macros` | The replicated database: `#[haplak::model]`, transactions, keys, references, blobs, migrations |
| `haplak-db-query` | The query language of `query!` and the data console: its lexer, parser and planner |
| `haplak-consensus` | QuePaxa consensus (SOSP 2023), replicating the log every node applies, and the cluster's own DNS |
| `haplak-auth` | Users: registering, logging in, account and admin pages, invitations, resets, two-factor login |
| `haplak-mail` | An outbox: each email queued in the transaction that causes it, and sent once, by one node |
| `haplak-export` | SQL (MariaDB, PostgreSQL) and JSON exports, change streams, and JSON imports |
| `haplak-tls` | Let's Encrypt certificates for each node, validated through the cluster's DNS |
| `haplak-message` | A translatable message, shared by the database and the pages |
| `haplak-config` | Every node's config file, for a cluster on one machine or on many |
| `haplak-cli` | The user project tool: `haplak new`, `haplak check-pure`, `haplak deploy init` and `haplak package` |
| `haplak-mux` | Many apps on one host: forwards ports 443, 80 and 53 to each by name, decrypting nothing |
| `haplak-smtp`, `haplak-imap`, `haplak-pop3`, `haplak-jmap` | Mail protocols, for apps that are mail servers, with storage left to the app |
| `haplak-demo` | The smallest app on Haplak, and a check of a real local cluster |

The workspace builds with a patched `clap_builder` (its `exclusive` errors name the other
arguments given), taken from a branch of a fork of clap until the change is released upstream.
Apps that depend on haplak get clap from crates.io, unpatched.

## Status

Haplak is young, and written first for its author's own applications. Its crates are
published before 1.0.0, but until 1.0.0 there is no backward compatibility: models, configs
and APIs may change between versions, and an upgrade may lose data (a new version may need a
fresh data directory). [CHANGELOG.md](CHANGELOG.md) says what changed in each release, and how to
upgrade to it.

Version numbers will obey the rules of [Semantic Versioning](https://semver.org) from 1.0.0, the
first release for production. Until then, only the minor and patch numbers change: a new minor
version (0.6 to 0.7) may break apps, configs and data, and a new patch version (0.7.0 to 0.7.1)
breaks nothing. Each crate has a version of its own, but `haplak-cli` always has `haplak`'s.

A book, *Building Fault-Tolerant Web Applications with Haplak*, builds a whole shop on it,
from its first page to a cluster on the internet. It's a draft, free to read:
[the PDF](book/haplak-book.pdf) (A4), built from [`book/`](book/), where each chapter's code
is a complete, tested app. [deploying.md](deploying.md) runs the finished shop on your
machine, then deploys it to servers of your own.

## Licence

Haplak is licensed under either of

- the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)), or
- the MIT licence ([LICENSE-MIT](LICENSE-MIT)),

at your option, as is each of its crates. Unless you explicitly state otherwise, any
contribution you intentionally submit for inclusion in Haplak, as defined in the Apache-2.0
licence, shall be dual licensed as above, without any additional terms or conditions.

Parts that come from elsewhere keep their own licences: the Phoenix and LiveView JavaScript
clients in `haplak-view/static/` (MIT, with their licence files beside them).

The book in `book/` (its text, and the PDFs and ebooks built from it) is not under these
licences: it is copyright fadedbee, all rights reserved. You may read it, but not copy, share
or adapt it without permission.

The code meant to be copied into apps is under the MIT No Attribution licence (MIT-0, in
`LICENSE-MIT-0` beside it): the book's shop (`book/code/`), and what `haplak new` and
`haplak deploy init` write (haplak-cli's `starters/`, `embedded/` and `snippets/`). Use
it however you like, without keeping a notice.
