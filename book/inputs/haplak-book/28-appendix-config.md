# Configuration Reference

Every setting a node reads, by where it goes in the config file, with its command-line flag,
its default, and what it does. A flag given on the command line overrides the file's field;
a default never does (Chapter 19). `shop --config FILE show-config` prints every setting a
node would run with, and `shop --help` describes each one.

`make check` checks that every flag `shop --help` lists is in this appendix.

## The Command Line

```text
shop --config FILE [FLAGS]                serve one node (the default)
shop --config FILE [FLAGS] show-config    the config it would run with, as JSON
shop --config FILE status                 the node's state, from its /up
shop --config FILE check-upgrade          what this program would do with the node's data
shop --config FILE route                  its route.json, for haplak-mux (Chapter 20)
shop --config FILE console [COMMAND]      look at a stopped node's data (Chapter 3)
shop verify --config FILE...              whether stopped nodes' databases are identical
shop cluster-config --dir DIR [FLAGS]     configs and secrets for a cluster on this machine
shop --config FILE export [OPTIONS]       export a stopped node's database (Appendix D)
shop --config FILE import FILE            restore a JSON export into an empty database
```

`--config` names a node's config file; `verify` takes one per node. Flags for the node go
before a subcommand. `console` with no command gives a prompt; with `--show-hidden` it shows
the fields marked `#[export(skip)]` too, though never those marked `#[secret]`.

## The Top Level

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `http` | `--http` | `127.0.0.1:8080` | Where to serve the pages. With `tls`, it only sends visitors to HTTPS, and answers `/up` and `/metrics` |
| `https` | `--https` | `[::]:443` | Where to serve HTTPS, with `tls` |
| `secret_file` | `--app-secret-file` | `secret` | The file holding the secret every node signs cookies and forms with (the same on every node), of at least 32 bytes |
| `base_url` | `--base-url` | none | The site's address, for links in emails. Without it, links can be made only for a browser on the node's own machine (at `localhost`, say): set it if you open `run.sh`'s pages from another |
| `proxy_protocol` | `--proxy-protocol` | off | Every HTTP and HTTPS connection starts with a PROXY protocol header giving the client's address, as haplak-mux sends; one without is refused. `http`, `https` and every port in `ports` must then be on a loopback address |
| `rehome` | `--rehome` | `auto` | Whether a live page whose node has gone may move to another node: `auto` (with `node.dns` and `tls`), `true` (with `node.dns`, with or without HTTPS), `false`, or a list of every node's address (a cluster on one machine). With DNS, the certificate also carries `*.live.<zone>` |
| `app` | the app's own | the app's defaults | The app's own settings (below) |

## `node`: The Node and Its Peers

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `id` | `--id` | `0` | This node's id, which must be in `peers` |
| `peers` | `--peer` | five nodes on `127.0.0.1:7000` to `7004` | Every node, this one included: `ID=HOST:PORT`, or `ID=HOST:PORT,NAME` for a name besides `nodeN`; repeat the flag for each |
| `cluster` | `--cluster` | `haplak` | The cluster's name; frames from another cluster are dropped |
| `data_dir` | `--data-dir` | `haplak-consensus-data/n{id}` | The log, the recorder's state and the blobs |
| `secret_file` | `--secret-file` | none: this or `secret` is needed | The file holding the node secret, which signs every frame (the same on every node), of at least 32 bytes |
| `secret` | `--secret` | none: this or `secret_file` is needed | The node secret itself (visible in `ps`: prefer `secret_file`) |
| `encrypt` | `--encrypt` | off | Encrypt frames, with keys agreed every two minutes (Chapter 21) |
| `fsync` | `--fsync` | off | Write the log through to the disk before answering, surviving power cuts |
| `quiet` | `--quiet` | off | Don't print the protocol's events |
| `udp_limit` | `--udp-limit` | `1232` | Frames shorter than this many bytes go by UDP, longer ones by TCP |
| `seed` | `--seed` | `1` | The seed of the node's random numbers |
| `client_port` | `--client-port` | none | Accept test clients' submissions on this port, on loopback only |

### `node.timing`

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `tick_ms` | `--tick-ms` | `5` | How often retries, heartbeats and hedging are checked |
| `retry_ms` | `--retry-ms` | `50` | When to send an unanswered request again |
| `heartbeat_ms` | `--heartbeat-ms` | `1000` | A heartbeat goes to a node sent nothing else for this long; DNS counts a node as up for 2.5 times this |
| `hedge_delay_ms` | `--hedge-delay-ms` | `100` | The base hedging delay (Chapter 23), and with adaptive hedging its upper bound |
| `adaptive_hedging` | `--adaptive-hedging` | `true` | Follow the measured round trip (four of them, down to a tenth of `hedge_delay_ms`) |
| `fetch_batch` | `--fetch-batch` | `64` | The most log entries one catch-up reply carries |
| `floor_margin_ms` | `--floor-margin-ms` | `1000` | How far agreed time lags cluster time (Chapter 10); 0 turns floor promises off |

### `node.blobs`

Blobs are the files beside the log, such as pictures (Chapter 12).

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `max_bytes` | `--blobs-max-bytes` | `104857600` (100 MiB) | The largest file a node accepts |
| `incoming_hours` | `--blobs-incoming-hours` | `24` | An upload no change names is deleted after this long |
| `min_free_bytes` | `--blobs-min-free-bytes` | `1073741824` (1 GiB) | Refuse a file that would leave less free disk than this |
| `orphan_grace_minutes` | `--blobs-orphan-grace-minutes` | `60` | Delete a blob no row names once it has been so for this long |

### `node.compaction`

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `keep_slots` | `--keep-slots` | `10000` | Keep at least this many changes below the compaction point |
| `keep_minutes` | `--keep-minutes` | `60` | And at least this many minutes of them |
| `keep_bytes` | `--keep-bytes` | `34359738368` (32 GiB) | But never more than this much log |
| `keep_max_minutes` | `--keep-max-minutes` | `1440` (a day) | And never reaching back further than this, so a deleted value leaves the log within about this long (Chapter 13) |
| `segment_bytes` | `--segment-bytes` | `67108864` (64 MiB) | The size at which a log segment is closed |
| `segment_max_minutes` | `--segment-max-minutes` | `60` | Or once it has been open this long, however small, so compaction can delete it |
| `archive_dir` | `--archive-dir` | none | Copy each segment here before deleting it (it keeps personal data: Chapter 20) |
| `snapshot_keep_minutes` | `--snapshot-keep-minutes` | `10` | Keep a snapshot made for a node this long, for others behind too |

### `node.dns`

DNS is served only when the config has a `dns` object (`"dns": {}` for every default), or
the command line has `--dns`.

| Key | Flag | Default | Meaning |
|---|---|---|---|
| (the object) | `--dns` | absent | Serve the cluster's DNS (Chapter 20) |
| `zone` | `--dns-zone` | `cluster.example.com` | The domain delegated to the nodes |
| `aliases` | `--dns-alias` | `www` | Names answered like the zone itself (the nodes that are up); repeat for several |
| `node_name` | `--dns-node-name` | `node{id}` | The label naming each node |
| `leader_name` | `--dns-leader-name` | `leader` | The name that points at the current leader |
| `hostmaster` | `--dns-hostmaster` | `hostmaster` | The mailbox in the zone's SOA record |
| `addrs` | `--dns-addr` | each node's peer address | An address served for a node, as `ID=IP`; repeat for several |
| `port` | `--dns-port` | `53` | The port served when `listen` isn't given |
| `listen` | `--dns-listen` | `port` on each of the node's addresses | Where this node serves DNS, as `HOST:PORT`; repeat for several |
| `ttl` | `--dns-ttl` | `5` | Seconds resolvers may keep answers that follow the cluster's state |
| `node_ttl` | `--dns-node-ttl` | `300` | Seconds they may keep node names and NS records |
| `alive_ms` | `--dns-alive-ms` | 2.5 times `heartbeat_ms` | A node counts as up if heard from within this long |

## `db`: The Database

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `path` | `--db-path` | `db.redb` | The database file |
| `durable_every_ms` | `--db-durable-every-ms` | `1000` | The longest between durable commits; after a crash, the rest is replayed from the log |
| `write_timeout_ms` | `--db-write-timeout-ms` | `5000` | How long a write may take, retries included, before it gives up (Chapter 4) |
| `max_retries` | `--db-max-retries` | `5` | How often a write is run again after a conflict (Chapter 6) |
| `open_timeout_ms` | `--db-open-timeout-ms` | `30000` | How long starting may wait for a majority and to catch up (without progress) |
| `compact_every_slots` | `--db-compact-every-slots` | `100000` | Compact the log after this many changes (Chapter 20); 0 by bytes only |
| `compact_every_bytes` | `--db-compact-every-bytes` | `4294967296` (4 GiB) | Or after this much log, whichever comes first; 0 never by bytes |
| `compact_every_minutes` | `--db-compact-every-minutes` | `60` | Or after this long, even when quiet, so deleted values leave the log (Chapter 13) |
| `cache_bytes` | `--db-cache-bytes` | `1073741824` (1 GiB) | The database's page cache: give a large database most of the machine's memory |

## `mail`: Email

Without `smtp_host`, each email is a line in its node's journal (Chapter 19).

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `from` | `--mail-from` | the app's name at `localhost` | Who emails are from: `Shop <shop@example.com>` |
| `smtp_host` | `--mail-smtp-host` | none | The mail server |
| `smtp_port` | `--mail-smtp-port` | by `smtp_security` | The mail server's port: 587, 465 or 25 |
| `smtp_security` | `--mail-smtp-security` | `starttls` | `starttls` (port 587), `tls` (465) or `none` (25, for a server on the same machine) |
| `smtp_username` | `--mail-smtp-username` | none | The name to log in to the server with |
| `smtp_password_file` | `--mail-smtp-password-file` | none | The file holding its password |
| `print_text` | `--mail-print-text` | off | Without a mail server, write each email's whole text to the journal: only for a cluster that no other machine can reach, or one whose `base_url` begins `staging-` |

## `auth`: What a Cluster Changes of the App's Users

The app sets haplak-auth's settings in its code (below). A config may change one of them:

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `admins_need_2fa` | `--admins-need-2fa` | as the app's code says | Whether admins must log in with a code (Chapter 21): `false` only for a cluster that no other machine can reach, or one whose `base_url` begins `staging-` |

## `tls`: HTTPS

HTTPS is served only when the config has a `tls` object, or the command line has `--tls`
(with the `tls` feature). It needs `node.dns` (Chapter 20).

| Key | Flag | Default | Meaning |
|---|---|---|---|
| (the object) | `--tls` | absent | Serve HTTPS, with certificates from an ACME server |
| `agree_tos` | `--tls-agree-tos` | off (required) | Agree to the ACME server's terms of service |
| `names` | `--tls-name` | none | A name on every node's certificate; repeat for several |
| `node_name` | `--tls-no-node-name` | on | Put the node's own names (`node0.` and its name) on its certificate; the flag leaves them off |
| `directory` | `--tls-directory` | Let's Encrypt's staging server | The ACME server; production is `https://acme-v02.api.letsencrypt.org/directory` |
| `contact` | `--tls-contact` | none | `mailto:` addresses for the account; repeat for several |
| `state_dir` | `--tls-state-dir` | `tls/` in `data_dir` | The account key and the certificate's files |
| `deploy_hook` | `--tls-deploy-hook` | none | A shell command run after each new certificate |
| `ca_file` | `--tls-ca-file` | none | Extra root certificates to trust for the ACME server (a test server) |
| `dns_wait_ms` | `--tls-dns-wait-ms` | `30000` | How long to wait for every node to serve a challenge |
| `retry_ms` | `--tls-retry-ms` | `600000` | How long after a failed order to try again, doubling up to a day |
| `names_delay_ms` | `--tls-names-delay-ms` | `600000` | How long after the app changes the certificate's names to order one with them, so that several changes make one order |

## `app`: The Shop's Own Settings

An app's settings are its own (Chapter 19); these are Kettle & Crumb's.

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `report_hour` | `--report-hour` | `7` | The hour of the day (UTC) the low-stock report is sent at |
| `low_stock` | `--low-stock` | `3` | So few in stock is low: marked on the stock page, and reported |

## `dev.json`: A Cluster on This Machine

`run.sh` passes these to `shop cluster-config`, which writes each node's config and the
secrets into `.haplak/dev/` (Chapters 2 and 4).

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `nodes` | `--nodes` | `3` | How many nodes: 3 survive one failure, 5 two; 1 is a single node |
| `base_port` | `--base-port` | `7400` | Node I's peer port is this plus I |
| `http_base` | `--http-base` | `8080` | Node I serves its pages on this plus I |
| `host` | `--host` | `127.0.0.1` | The address every node listens on |
| `print_mail_text` | `--print-mail-text` | `true`, if only this machine can reach `host` | Whether the nodes write emails' whole text to the journal (`mail.print_text`) |
| `admins_need_2fa` | `--admins-need-2fa` | as the app's code says | Whether admins must log in with a code (`auth.admins_need_2fa`): `false` only if only this machine can reach `host` |

`cluster-config` also takes `--dir` (where to write), `--dev-config` (the file, `dev.json` by
default) and `--cluster` (the cluster's name, by default the binary's).

## `deploy/production/deploy.json`: A Cluster on Hosts of Its Own

`haplak deploy init` writes `deploy/production/` (or, with `--staging`, `deploy/staging/`)
from these (Chapter 20), and keeps them in its `deploy.json`.

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `hosts` | `--host` | (required) | Each node's host, node 0 first: `IP`, or `IP,NAME` for a name besides `nodeN`; repeat for each |
| `zone` | `--zone` | (required; with `--staging`, production's sibling) | The domain the cluster serves |
| `staging` | `--staging` | off | The `staging-` package: a cluster of its own, with its own zone, secrets and ports |
| `form` | `--direct` | `mux` | `mux`: behind haplak-mux; `direct`: the nodes bind ports 53, 80 and 443 themselves |
| `port_base` | `--port-base` | from a hash of the package's name | The first of the app's ten ports (twenty with `--ports`): its peer port, then HTTP, HTTPS and DNS on loopback |
| `ports` | `--ports` | none | Public TCP ports the app serves whole, beside 53, 80 and 443 (a mail server's `25,110,143,465,587,993,995`); behind haplak-mux, only one app on a host may claim a port |
| `acme` | `--acme` | `production` | Certificates from Let's Encrypt (`production`), its ACME test server (`staging`), or `none` |
| `agree_tos` | `--agree-tos` | off | Agree to Let's Encrypt's terms, as certificates need |
| `contact` | `--contact` | none | `mailto:` addresses Let's Encrypt may write to |
| `ssh_user` | `--ssh-user` | ssh's own | Who `deploy.sh` logs in as |
| `target` | `--target` | `x86_64-unknown-linux-musl` | The hosts' kind of machine: `x86_64-` or `aarch64-unknown-linux-musl` |
| `host_targets` | `--host-target` | none | `IP=TARGET`: a host of another kind than `target` |
| `staging_memory_max` | `--staging-memory-max` | `1G` | The most memory a `staging-` node may use |
| `print_mail_text` | `--print-mail-text` | off | Have the nodes write emails' whole text to the journal (`mail.print_text`): only if the zone begins `staging-` |
| `admins_need_2fa` | `--admins-need-2fa` | as the app's code says | Whether admins must log in with a code (`auth.admins_need_2fa`): `false` only if the zone begins `staging-` |

`deploy init` also takes `--app` (the binary's name, by default from `Cargo.toml`) and
`--dir` (the app's directory). `haplak package` reads `deploy.json` (`--staging` for
staging's), and takes `--mux` (haplak-mux's package), `--target`, `--binary` (a binary
already built, to package as it is), `--app` and `--dir`.

## `pure.json`: What `haplak check-pure` Lets Pass

`haplak check-pure` (Chapter 3) knows which common libraries are pure. An app that needs more
than that has this file beside its `Cargo.toml`. The shop has none.

| Key | Default | Meaning |
|---|---|---|
| `allow` | none | Libraries, or paths in them, that code in `src/pure/` may name |
| `outside` | none | Files outside `src/pure/` that could move in, but are to stay, with no hint |

Each entry has a reason, for whoever reads it next:

```json
{
  "allow": { "some-parser": "takes text apart; no files" },
  "outside": { "src/seeds.rs": "beside the code that writes them" }
}
```

`clippy.toml`, from `haplak new`, lists what the standard library and Haplak have that pure code
may not use. `src/pure/mod.rs` switches those checks on, for itself and everything below it.

## `/etc/haplak/haplak-mux/config.json`: haplak-mux

Each host's haplak-mux reads this file, if it's there; each field is also a flag.

| Key | Flag | Default | Meaning |
|---|---|---|---|
| `fallback.https` | `--fallback-https` | none (closed) | Where TLS connections for names no app claims go |
| `fallback.http` | `--fallback-http` | none (`421`) | Where HTTP requests for names no app claims go |
| `fallback.dns` | `--fallback-dns` | none (`REFUSED`) | Where DNS queries for names no app claims go |
| `fallback_proxy_protocol` | `--fallback-proxy-protocol` | off | Send the fallbacks a PROXY protocol header too |
| `sniff_timeout_ms` | `--sniff-timeout-ms` | `5000` | How long a connection may take to say which name it's for |
| `dns_timeout_ms` | `--dns-timeout-ms` | `2000` | How long an app's DNS may take to answer over UDP |
| `max_connections` | `--max-connections` | `10000` | The most connections open at once, in all: the next are closed. Each takes two open files, so the service's `LimitNOFILE` (65,536) must be over twice this |
| `max_per_network` | `--max-per-network` | `500` | The most connections open at once from one network: an IPv4 address, or an IPv6 /64 |
| `idle_timeout_ms` | `--idle-timeout-ms` | `3600000` | How long a connection may say nothing, either way, before it's closed (an hour). Live pages say something every 30 seconds |
| `max_dns_queries` | `--max-dns-queries` | `1000` | The most DNS queries over UDP waiting for an app's answer at once: more are dropped, and resolvers ask again |
| `routes_dir` | `--routes-dir` | `/etc/haplak` | Where each app's `route.json` is |
| `state_dir` | `--state-dir` | `/run/haplak-mux` | Where it keeps the last refused set of routes, for `status` |
| `listen_https`, `listen_http`, `listen_dns` | `--listen-...` | `[::]:443`, `[::]:80`, `[::]:53` | Where to listen, unless systemd passes the sockets |
| `ssh_port` | `--ssh-port` | `22` | The host's ssh port, which the firewall lets in |

`haplak-mux check FILE` says whether a route fits beside the host's others, `haplak-mux
status` lists each route and whether its node answers, and `haplak-mux firewall [--apply]`
prints (or applies, with ufw) the host's firewall rules.

## `SocketLimits`: Live Pages, Set in Code

How much the pages' sockets may ask of each node. An app that needs other limits sets them
where it makes its `Live`: `.socket_limits(SocketLimits { message_bytes: 4 << 20,
..Default::default() })`. A socket that goes past one is closed (or, for the last, refused). Its
page connects again, waiting longer each time if that goes on, and the node's journal says which
limit it was.

| Field | Default | Meaning |
|---|---|---|
| `message_bytes` | 1 MiB | The largest message a page may send, and so the most text in a form (Chapter 5). Uploads are sent in small pieces, so their size doesn't matter |
| `views` | `100` | The most live views on one socket |
| `waiting` | `256` | The most messages waiting for a browser that reads them slowly, or has stopped |
| `per_network` | `200` | The most sockets open from one network (an IPv4 address, or an IPv6 /64): an office behind one address shares them. Those from the node's own machine aren't limited |

## `AuthConfig`: Users, Set in Code

haplak-auth's settings aren't in a node's config file: the app sets them in code, as
Chapters 7, 8 and 21 show (`haplak::App::auth`).

| Field | Default | Meaning |
|---|---|---|
| `login_with` | `LoginWith::Username` | What people register and log in with: a username, an email address (`Email`), or either (`Either`); see Chapter 13 |
| `open_signup` | `true` | Whether anyone may register, until an admin opens or closes it |
| `first_user` | `Some("admin")` | The first user, an admin, with a random password logged once |
| `users_register`, `invitations` | `false` | Whether every user, not just admins, may register others, or make invitation links |
| `admins_need_2fa` | `false` | Whether admins must log in with a code from an authenticator app (needs `auth-totp`; Chapter 21) |
| `signup_budget` | 25 at once, then 100 a day | Self-registrations across the whole cluster |
| `base_url` | the config's `base_url` | The site's address, for links in emails |
| `app_name` | `Haplak` | The site's name, in emails and authenticator apps |
| `login_rates`, `register_rates`, `email_rates` | 10 a minute; 5 an hour; 2 an hour and 10 a day | Rate limits per client network, on each node |
| `lockout_failures`, `lockout_ms` | 5; an hour | Failed logins from one network before it's locked out, and for how long |
| `account_failures` | 20 | Failed logins to one account in an hour, from networks that haven't logged in to it before, until only one a minute from such networks is looked at |
