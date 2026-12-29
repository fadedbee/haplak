# Configuration, Secrets and Environments

Kettle & Crumb is built. Until now it has run from configs that `run.sh` wrote and you never
opened. Before it goes onto machines of its own (the next chapter), this chapter opens them:
what a node's config holds, how flags change it, how the shop adds settings of its own, the
two secrets every node shares, where emails go, and how development, tests and production
differ. The answer to the last is "only in their configs", which is the point of the chapter.

## One Struct, Two Ways In: JSON and the Command Line

Each node reads one JSON file, given with `--config`. Here's node 0's, as `run.sh` had the
shop's own binary write it (`shop cluster-config`):

```console
$ cat .haplak/dev/n0.json
{
  "db": {
    "path": ".haplak/dev/n0.redb"
  },
  "http": "127.0.0.1:8080",
  "node": {
    "cluster": "shop",
    "data_dir": ".haplak/dev/n0",
    "id": 0,
    "peers": [
      { "addr": "127.0.0.1:7400", "id": 0 },
      { "addr": "127.0.0.1:7401", "id": 1 },
      { "addr": "127.0.0.1:7402", "id": 2 }
    ],
    "quiet": true,
    "secret_file": ".haplak/dev/node-secret"
  },
  "secret_file": ".haplak/dev/secret"
}
```

`node` is the consensus node: its id, its peers, where it keeps its log. `db` is the
database's file; `http`, where it serves its pages; `secret_file`, the app's secret. Every
field is also a flag, and every flag a field: the config is one Rust struct,
`haplak::Config`, deriving both serde's traits (for the file) and clap's (for the command
line). `shop --help` lists every one, with its default.

A flag given on the command line overrides the file's field; a flag's default never does. So
`shop --config n0.json --http 127.0.0.1:9000` is node 0 serving on another port, and
everything else as the file says. To see what a node would actually run with, ask it:

```console
$ shop --config .haplak/dev/n0.json --low-stock 5 show-config
{
  "node": {
    "id": 0,
    "data_dir": ".haplak/dev/n0",
    "seed": 1,
    "peers": [ ... ],
    "udp_limit": 1232,
    "fsync": false,
    ...
  },
  "db": {
    "path": ".haplak/dev/n0.redb",
    "durable_every_ms": 1000,
    ...
  },
  "http": "127.0.0.1:8080",
  "secret_file": ".haplak/dev/secret",
  "mail": { ... },
  "app": {
    "low_stock": 5,
    "report_hour": 7
  }
}
```

`show-config` prints the file, the flags given before it, and every default, as JSON: the
whole of what the node would run with, and safe to paste into a bug report (the secrets are
files, so only their paths appear).

### The Shop's Own Settings

That last object, `app`, is the shop's. Chapter 10's daily report ran at seven, and
Chapter 8's stock page marked three or fewer as low, both fixed in the code. A shop's staff
want to change those without a new build, so they're now *settings*: a struct of the shop's
own, deriving the same traits as `haplak::Config`:

```{.rust include="ch19/src/pure/settings.rs" anchor="settings"}
```

1. In the file, a missing field takes its default, and a misspelt one is refused.
2. On the command line, `--report-hour 9`, with its help text from the doc comment.
3. Its defaults are its flags' defaults, written once.

The app says it has them, beside its models and messages:

```{.rust include="ch19/src/lib.rs" anchor="app"}
```

1. to 3. Who may register, as in Chapters 7 and 8.
4. The shop's settings: `Settings`' fields become flags of the shop's binary, and fields of
   the config file's `"app"` object.

and the router reads them, as the node starts, into the shop's state, where the stock page
finds them (`app.settings.low_stock`):

```{.rust include="ch19/src/lib.rs" anchor="read_settings"}
```

and for the daily report, which is scheduled for the hour they give:

```{.rust include="ch19/src/background.rs" anchor="schedule"}
```

The report's row (Chapter 10) holds its next time, so a new hour has to move it. Each node now
does that as it starts, unless the time has already passed: then a report is owed, and goes
out first.

`haplak::clap` is clap, re-exported, so the shop still depends on `haplak` alone. A test
runs the shop's own binary, to check the order things are taken in:

```{.rust include="ch19/tests/settings.rs" anchor="show"}
```

and that a mistake stops the node before it starts, saying where:

```{.rust include="ch19/tests/settings.rs" anchor="mistake"}
```

```console
$ shop --config n0.json show-config
shop: n0.json: the "app" settings: unknown field `low_stok`, expected
`report_hour` or `low_stock`
```

::: {.sidebar .rustaceans title="Why not environment variables?"}
Many frameworks read their settings from the environment (`DATABASE_URL`, `PORT`), as the
twelve-factor app advises. Haplak reads a file, because a node's config is large and
structured (a list of peers, nested timings), and because a file can be checked: unknown
fields are refused, and `show-config` prints exactly what was read. Flags cover what a file
can't: a one-off change, or a script's. If your platform hands out settings as environment
variables, a line of shell turns them into flags.
:::

## The Cluster's Shared Secret

`cluster-config` wrote two files beside the configs, readable by you alone:

```console
$ ls -l .haplak/dev
-rw-rw-r-- 1 you you 492 Dec  7 07:23 n0.json
-rw-rw-r-- 1 you you 492 Dec  7 07:23 n1.json
-rw-rw-r-- 1 you you 492 Dec  7 07:23 n2.json
-rw------- 1 you you  64 Dec  7 07:23 node-secret
-rw------- 1 you you  64 Dec  7 07:23 secret
```

Each is 32 random bytes from the operating system, as 64 hexadecimal digits, and every node
has the same two:

- **`secret`** is the app's. Every node signs with it what it hands to browsers: session
  cookies (Chapter 7) and the tokens in forms (Chapter 6). Any node can check what any other
  signed, which is why a customer who logged in on node 0 is logged in on node 2.
- **`node-secret`** is the nodes'. Every message one node sends another is signed with it
  (and in production, encrypted: Chapter 21). A message that isn't signed with it is
  dropped, so a machine without it can't take part in the cluster, or forge a vote.

A node won't start without both, or with one shorter than 32 bytes, which could be guessed.

They're separate keys so that neither use can be turned against the other: nothing a
browser sees is signed with the key the nodes trust each other by.

A config holds the secrets' *paths*, never the secrets, so configs can go into your
repository and into bug reports. The secrets themselves never should: `deploy init`
(Chapter 20) writes a `.gitignore` for them.

::: warning
**Changing a secret has consequences.** A new `secret` makes every session cookie and every
open form invalid: every customer is logged out, and loses their basket (Chapter 6 keeps its
id in the session). A new `node-secret` must reach every node at once, since nodes with
different ones can't hear each other: stop the cluster, change it everywhere, start it
again. Haplak can't yet accept an old secret beside a new one while they change over.
:::

## Mail Servers, and the Journal When There Is None

Since Chapter 9, the shop's emails have gone to each node's *journal*: its standard error,
which `run.sh` shows. That's the default whenever no mail server is configured, so a new app
never needs one to run. Each email is still sent once, by one node, exactly as in
production; only its last step differs.

On your own machine the journal shows each email whole, so you can follow the links in it:
`cluster-config` writes `"mail": {"print_text": true}` into the configs of a cluster that no
other machine can reach. Elsewhere a node without a mail server writes only a line for each
email, saying who it was to and its subject, since a link to choose a new password is as good
as the password to whoever reads the log. A node refuses to start with `print_text` on
anywhere but on your own machine, or on a domain that begins `staging-` (Chapter 20).

To send real email, give the config a `mail` object:

```{.rust include="ch19/tests/settings.rs" anchor="mail"}
```

The server is reached on port 587 with STARTTLS unless `smtp_security` says `tls` (port 465)
or `none` (port 25, for a server on the same machine). Its password is in a file, as the
cluster's secrets are, and for the same reasons.

Any mail provider with SMTP will do. Choose one that signs your mail with DKIM for your
domain, and add the SPF and DMARC records it asks for: without them, order confirmations go
to spam.

## Development, Test and Production

There's no "environment" setting in Haplak, and no code in the shop asks which one it's in.
The same binary runs everywhere; what differs is its configs:

| | Development | Tests | Production |
|---|---|---|---|
| Configs from | `run.sh` (`cluster-config`) | `haplak::testing`; `check.sh` | `haplak deploy init` (Chapter 20) |
| Nodes | 3 processes, one machine | in the test's process; or 3 processes | one per machine |
| Data | `.haplak/dev/`, kept | a temporary directory; `.haplak/check/` | `/var/lib/haplak/shop/` |
| Secrets | made by `cluster-config` | a fixed test secret; made | made by `deploy init` |
| Email | the journal, whole | kept in memory, for asserting | an SMTP server |
| Pages | HTTP on 8080 to 8082 | HTTP on free ports | HTTPS on 443, through haplak-mux |

Keeping the code the same is what makes the tests worth having: the shop that passed them is
the shop that runs. Where production must differ (a mail server, certificates), it's a
setting, and a setting is something `show-config` can show you.

::: tip
**Developer experience:** resist adding a `production: true` setting that code checks.
Each such check is a path the tests and your laptop never take. Give the shop a setting for
the thing that actually differs (`report_hour`, a mail server), with a default that suits
development.
:::

## Summary

A node's config is one JSON file, and one Rust struct: every field is a flag, flags given
override the file, and `show-config` prints the result. The shop adds settings of its own in
the same way, in the config's `"app"` object. Two secrets, made once and kept out of the
configs, let the nodes trust each other and the browsers' cookies. Email goes to the journal
until a mail server is configured. Development, tests and production run the same binary,
with different configs.

In the next chapter, you'll write production's configs, and put the shop on machines of its
own.
