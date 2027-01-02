# Deploying a Cluster

Kettle & Crumb has run on your laptop since Chapter 2. In this chapter it moves to three
machines of its own, on the internet, under its own domain, with certificates browsers
trust. There's no load balancer, no certbot and no separate DNS provider: the shop's nodes
do each of those jobs themselves. In front of them on each machine is only haplak-mux, which
passes each connection to the right app without decrypting it, so a staging copy of the
shop (or another app entirely) can share the machines. You'll choose where the nodes go,
have the creator write the deployment, package the shop for Debian, delegate the domain to
the cluster, and deploy one node at a time, so that later deployments never take the shop
down.

## Where to Put the Nodes

A cluster of three keeps working while any one node is down, and five while any two are.
That only helps if the nodes fail one at a time, so put them where they fail independently:
different machines, in different buildings, ideally with different providers. Three virtual
servers in one data centre survive a crashed machine, but not the data centre's power cut.

Distance has a price. Every write waits for a majority of the nodes to agree, which takes at
least one round trip from the node the customer is on to the next nearest. Three nodes in
three European cities, 10 to 30 milliseconds apart, add that much to each basket change and
checkout; reads, which most pages are, add nothing. Nodes on different continents (a section
below) add 100 milliseconds or more.

Each node needs a machine running Debian or Ubuntu, with systemd, that you can reach over
ssh, with sudo. Its public address must be on its own network interface, as it is on most
virtual servers: the node listens on that address for the other nodes. (Clouds that put
their public addresses behind NAT, as AWS and GCP do, need more work than this chapter
shows.)

## Sizing a Cluster: Disk, Log Growth and Start-Up Time

Every node holds everything: the whole database, every picture, and the recent log. So each
needs the disk of the whole shop, plus room to grow:

- **The database** (`shop.redb`): the products, baskets, orders and users. A shop of
  thousands of products and orders is tens of megabytes.
- **Pictures and other blobs** (Chapter 12), beside the log: usually the largest part
  of a shop. Each node refuses a new file that would leave less than a gigabyte free
  (`node.blobs.min_free_bytes`), rather than fill its disk.
- **The log:** every change, kept until the database is compacted past it (next section).

A node starting up opens its database and replays the log since its last durable commit
(at most a second's worth, `db.durable_every_ms`), so it starts in moments. A node that was
away catches up from its peers' logs; one that was away too long is sent a snapshot of a
peer's database instead, which takes as long as copying the database does.

::: {.note title="Draft"}
This section will give measured figures (disk per million rows, the log's growth per
thousand writes, start-up and catch-up times for a large database) once the billion-row
benchmark's new-node case runs.
:::

## Compacting the Log

The log is how the nodes agree, but once every node's database holds a change, the log's copy
of it is only needed by a node that's behind. So each node compacts: after 100,000 changes
(`db.compact_every_slots`) or 4 GiB of log (`db.compact_every_bytes`), whichever comes
first, it tells the consensus layer that its database covers the log up to there, and the
log before that is deleted. It keeps a tail (`node.compaction`, at least 10,000 changes and an
hour), so a node that was down for a few minutes catches up from the log, and only one away
for longer needs a snapshot.

You don't need to do anything for this; `show-config` (Chapter 19) shows the settings.

::: warning
`node.compaction.archive_dir` copies each piece of log to a directory before deleting it,
as PostgreSQL archives its write-ahead log. Leave it off unless you need it: the archive
keeps what compaction would forget, including the personal data Chapter 13 deletes.
:::

## Writing the Deployment

The creator writes everything a deployment needs, from the nodes' addresses and the domain:

```console
$ haplak deploy init --host 192.0.2.10 --host 198.51.100.20 \
    --host 203.0.113.30 --zone kettle-and-crumb.example \
    --agree-tos --contact mailto:ops@kettle-and-crumb.example
wrote ./deploy/production/deploy.json
wrote ./deploy/production/n0/config.json
wrote ./deploy/production/n1/config.json
wrote ./deploy/production/n2/config.json
wrote ./deploy/production/deploy.sh
wrote ./deploy/production/host.sh
wrote ./deploy/production/README.md
wrote ./deploy/production/.gitignore
wrote ./deploy/production/secret (mode 0600)
wrote ./deploy/production/node-secret (mode 0600)

Next: read deploy/production/README.md, then run
    deploy/production/deploy.sh --dry-run
```

(The addresses are ones set aside for documentation, and `.example` is a domain reserved for
it: use your own.) Like `haplak new`, it only writes files; it never logs in anywhere. Run it
again with the same flags and it changes nothing; with different ones, it refuses to change
a file it wrote, so you never lose an edit by accident. The secrets are made once and kept.

Each node's config is a production version of the ones `run.sh` writes:

```{.json include="ch20/deploy/production/n0/config.json"}
```

Compared with development, a deployed node:

- serves its pages and its DNS on loopback ports (20411 to 20413), behind haplak-mux (next
  section), and reads the PROXY header the mux sends before each connection
  (`proxy_protocol`), with `base_url` its address for links in emails;
- keeps its files in `/var/lib/haplak/shop`, and reads its secrets from `/etc/haplak/shop`;
- writes its log through to the disk before answering (`fsync`), so a power cut loses
  nothing it acknowledged;
- encrypts what it sends the other nodes (`encrypt`, Chapter 21), on port 20410 of its
  host's address;
- serves the domain's DNS (`dns`), and orders its certificates (`tls`), both below.

A test checks the configs are ones the shop accepts, with the same checks a node makes as it
starts:

```{.rust include="ch20/tests/deploy.rs" anchor="configs"}
```

1. The node's settings, completed and checked, as when it starts.
2. The names the config gives this node's certificate: the shop's, and its own. As it starts,
   the node adds `*.live.kettle-and-crumb.example`, for live pages that move (below).
3. Let's Encrypt's production server: certificates browsers trust.
4. The route the node gives haplak-mux (`shop route`, next), with its pages on loopback.

## Many Apps on One Host: haplak-mux

A host has one port 443, one port 80 and one port 53. If the shop's node took them, nothing
else could run on its machines: not a staging copy of the shop, not a blog. So on each host,
a small program of the framework's, **haplak-mux**, owns those three ports, and each app's
node listens on a block of ten ports of its own instead:

| Port | The shop's | For |
|---|---|---|
| base | 20410 | the other nodes (UDP and TCP), on the host's address |
| base + 1 | 20411 | HTTP, on `127.0.0.1` |
| base + 2 | 20412 | HTTPS, on `127.0.0.1` |
| base + 3 | 20413 | DNS (UDP and TCP), on `127.0.0.1` |

The base comes from a hash of the app's name, and `deploy.json` keeps it, so it never changes
by itself; give `--port-base` to choose one. Apps that share a host need blocks that don't
overlap, and installing one whose block does fails, naming both.

When the shop's package is installed, it tells haplak-mux what's its, in
`/etc/haplak/shop/route.json`, written by `shop route` from the node's config:

```json
{
  "package": "shop",
  "form": "mux",
  "zone": "kettle-and-crumb.example",
  "port_base": 20410,
  "http": "127.0.0.1:20411",
  "https": "127.0.0.1:20412",
  "dns": "127.0.0.1:20413",
  "peers": [
    "192.0.2.10",
    "198.51.100.20",
    "203.0.113.30"
  ]
}
```

Every name in the zone is the shop's. haplak-mux reads the start of each connection to find
the name it's for, and passes the connection to the app that claims it:

- **HTTPS:** the name a browser asks for in its TLS hello (SNI), sent before anything is
  encrypted. The mux never decrypts: the certificate and its key stay with the node.
- **HTTP:** the request's `Host`.
- **DNS:** the name a query asks about, so a resolver asking for
  `www.kettle-and-crumb.example` reaches the shop's DNS, and so does Let's Encrypt, checking
  a challenge.

Before the connection's own bytes, the mux sends a *PROXY protocol* header saying whose
connection it is, so the shop sees each visitor's address (to limit sign-in attempts, say),
not the mux's. Only the mux can send it: the node's ports are on loopback, and refuse a
connection without one.

The mux forwards only to nodes on its own host. If the shop's node there is down, the
cluster's DNS stops sending browsers to that host within seconds (below), and until
then they're refused there and try another address. Two apps can't claim the same name: the
second install fails, naming the package that holds it (`haplak-mux check`), and
`haplak-mux status` lists what each host routes, and whether each node answers.

::: note
A web server already on the host (nginx, say) can stay: move it to other ports, and name
them in `/etc/haplak/haplak-mux/config.json`, where the mux sends every name no app claims:

```json
{"fallback": {"https": "127.0.0.1:8443", "http": "127.0.0.1:8080"}}
```
:::

## Packaging for Debian

`deploy.sh` (below) runs `haplak package`, which builds the shop for the hosts and writes a
Debian package of it:

```console
$ haplak package
haplak: cargo zigbuild --release --target x86_64-unknown-linux-musl --bin shop
--features haplak/tls
...
x86_64-unknown-linux-musl ./target/haplak/shop_0.1.0_amd64.deb
```

The binary is *static*: linked with musl rather than the host's C library, so the same
package runs on any Debian or Ubuntu, however old or new. (musl's own memory allocator is
slow when many threads allocate at once, so the shop turns on haplak's `mimalloc` feature,
as the starters do.) `haplak package` builds it with cargo-zigbuild, which uses Zig as a C
compiler for the parts of the shop's dependencies written in C, so it builds the same from
macOS, Windows or Linux, for Intel or ARM hosts (`--target aarch64-unknown-linux-musl`, or
`--host-target IP=TARGET` for a single host). If cargo-zigbuild isn't installed, it says how
to install it; it never installs anything itself. Since this deployment has certificates
(below), it also turns on haplak's `tls` feature, in case `Cargo.toml` doesn't.

The package holds only the program: the binary (`/usr/bin/shop`), its systemd unit, and
the scripts that run as it's installed and removed. Nothing in it is secret, and it's the
same for every node; `deploy.sh` copies each node's config and the secrets separately. On
a host, installing it:

- makes a user of its own, `shop`, which owns nothing but its data, in
  `/var/lib/haplak/shop`;
- installs a unit that runs the node as that user, with no privileges at all (it binds
  only high ports), the rest of the system read-only to it;
- writes its route, has haplak-mux check it fits beside the host's other apps, and has the
  mux read the routes again;
- starts the node, or restarts it with the new binary.

A package installed by hand, without a config, installs but doesn't start, saying which
files it needs. `apt remove shop` stops the node and withdraws its route; `apt purge shop`
deletes its config and secrets too, but never its data: it says where that is, and how to
delete it.

::: {.note title="Draft"}
For this draft, the packages have been installed and run (through haplak-mux) in a Debian 13
container, but `haplak package`'s cross-build hasn't been run. This section will show a real
build's output.
:::

## Delegating a Domain to Your Cluster

The nodes serve the domain's DNS themselves. Each answers for `kettle-and-crumb.example`
(and `www.`) with the addresses of the nodes it has heard from in the last 2.5 seconds, but
for any that have said they're stopping, so browsers are sent only to nodes that are up: its own address first, then the others, nearest
first (a later section says why). `node0.` to `node2.` name each node, up or not; `leader.`
names the node currently leading the cluster, for operators; and any name under `live.` is
answered as the shop's own, for live pages that move (below).

You can give a node a name of your own choosing as well, such as where it is: with
`--host 192.0.2.10,ny`, node 0 is also `ny.kettle-and-crumb.example`, the status page and
its log call it `ny`, and `deploy.sh ny` deploys it. The shop does without.

For any of these names to work, the domain above yours must send DNS queries for your domain
to your nodes. Where you registered the domain, add the records
`deploy/production/README.md` lists:

```{.text include="ch20/deploy/production/README.md" from="    kettle-and-crumb.example.  NS    node0" to="    node2."}
```

The NS records *delegate* the domain to the three nodes; the A records beside them (the
*glue*) give each name server's address, since a resolver can't look up `node0`'s address
in a domain `node0` serves. Registrars call these "custom name servers" or "glue records",
and some want the names registered as "hosts" first.

Answers carry a five-second lifetime, so a node that stops is out of the answers within
about eight seconds. Resolvers and browsers may keep an answer longer, so a customer whose
browser was talking to that node may see a failed page or two before it's sent to another.

An open live page doesn't wait for that. When its connection goes, it tries the shop's name
once, then a name no one has asked for before, such as
`t17982750123.live.kettle-and-crumb.example`. No resolver has an answer for it yet, so the
question reaches the nodes, and they answer with the ones that are up. A node that's stopping
(for a deployment, say) tells its pages to leave first, naming the other nodes. The page's
session goes with it, in a signed ticket, because the browser sends the shop's cookie only to
the shop's own name. In trials with Chromium and Firefox, a page whose node stopped was
talking to another within half a second, and one whose node vanished (its machine lost power,
or its network) within about seven. Pages move only between the shop's names, and only with a
valid ticket; `"rehome": false` in the config turns it off.

You can try the cluster's DNS on your laptop. Start three nodes with DNS on a high port, and
ask one:

```console
$ dig @127.0.0.1 -p 5300 +short kettle-and-crumb.example
127.0.0.1
127.0.0.1
127.0.0.1
$ dig @127.0.0.1 -p 5300 +short leader.kettle-and-crumb.example
node0.kettle-and-crumb.example.
127.0.0.1
$ dig @127.0.0.1 -p 5300 +short NS kettle-and-crumb.example
node0.kettle-and-crumb.example.
node1.kettle-and-crumb.example.
node2.kettle-and-crumb.example.
```

(Each node gives its own address, so on a laptop they're all `127.0.0.1`.)

## Certificates from Let's Encrypt, Without certbot

With a `tls` object in its config, each node orders its own certificate from an ACME server
(Let's Encrypt), and renews it, with no certbot and no cron job. Let's Encrypt checks that
you control the domain by asking you to publish a TXT record in it: the DNS-01 challenge. The
node that orders shares the record with every other node, so whichever one Let's Encrypt
asks (through that host's haplak-mux) gives the answer, then each node serves HTTPS with its
certificate from then on. Its plain HTTP port sends every request to HTTPS on 443 (but
`/up`, for `shop status`), and the session cookie gets `Secure`, so browsers never send it
unencrypted.

Each node's certificate names the shop (`kettle-and-crumb.example` and `www.`), the node
itself (`node0.`) and `*.live.kettle-and-crumb.example` (for the names live pages move by),
and its key never leaves the node. Renewal comes two thirds of the way
through a certificate's life, or when Let's Encrypt says (it may ask for early renewal when
it must revoke certificates).

`deploy init` asks for Let's Encrypt's production certificates, which browsers trust. While
you're experimenting (deleting nodes' data and starting again, say), `--acme staging` uses
its *ACME test server* instead, whose limits are generous, but whose certificates no browser
trusts.

## A Staging Cluster Beside Production

A shop that changes needs somewhere to try each change first, with real certificates, real
DNS and a real cluster, but not the real customers. The creator writes a second cluster
for that, the shop's `staging-` package:

```console
$ haplak deploy init --staging --host 192.0.2.10 --host 198.51.100.20 \
    --host 203.0.113.30 \
    --agree-tos --contact mailto:ops@kettle-and-crumb.example
```

It's a cluster of its own, in `deploy/staging/`: the package `staging-shop`, with its own
secrets, its own port block (43330), its own data in `/var/lib/haplak/staging-shop`, and a
cluster name of its own, so the two clusters' nodes can't mistake each other's messages.
Its domain is production's sibling, `staging-kettle-and-crumb.example`, delegated by the
domain above in the same way. (A domain inside the shop's own,
`staging.kettle-and-crumb.example`, would need the shop's DNS to hand out referrals to it,
and it would break whenever the two clusters run on different hosts.)

```{.rust include="ch20/tests/deploy.rs" anchor="staging"}
```

Here it shares production's three hosts, and haplak-mux on each sends
`staging-kettle-and-crumb.example` to its nodes. So that a staging build can't starve the
shop, its unit gets half production's share of the CPU and the disk, and at most a gigabyte
of memory (`--staging-memory-max`): a staging build that leaks slows down, then is killed
and restarted, and the shop doesn't notice. It could as well run on cheaper hosts of its own,
and nothing on production's would change. `deploy/staging/deploy.sh` deploys it, and
`deploy/staging/deploy.sh wipe` (below) empties it.

A staging cluster is as careful as production, unless you say otherwise. Two flags of `deploy
init` relax it, and only for a domain that begins `staging-`: `--print-mail-text` has its
nodes write each email whole to the journal, if they have no mail server, and
`--admins-need-2fa false` lets its admins log in without the code Chapter 21 asks for. Neither
is on just because it's a staging cluster, and for any other domain both are refused.

## The Firewall, from the Routes

Each host needs few ports open, and haplak-mux writes a firewall for exactly those, from the
routes of the apps installed there, as rules for ufw (the firewall Debian and Ubuntu usually
use). On the shop's hosts, with its staging cluster beside it:

```{.text include="ch20/firewall.ufw"}
```

Anyone may reach ssh, DNS, HTTP and HTTPS; only each app's own nodes may reach its peer port;
ufw's default drops everything else arriving. `deploy.sh --firewall` installs ufw if a host
lacks it, applies the rules, and turns ufw on, which keeps them for every boot; from then on,
every app installed or removed brings them up to date. The host's own rules are left alone:
ssh, DNS, HTTP and HTTPS are added only if they're missing, and never deleted, so updating or
removing an app can't lock you out, and the only rules replaced are those marked as an app's
(`haplak:shop`). Chapter 21 says why each rule is there.

A packet must pass every firewall on a host. If yours runs another (firewalld, nftables rules
of your own, a provider's), it must let the same ports in, or the nodes can't reach each
other: each then waits for a quorum, and says so in its log.

::: warning
The firewall lets ssh in on port 22. If your hosts' ssh listens elsewhere, put its port in
`/etc/haplak/haplak-mux/config.json` (`"ssh_port"`) before the first `deploy.sh
--firewall`, or you'll be locked out of your own machines.
:::

## Deploying, One Node at a Time

`deploy/production/deploy.sh` packages the shop (and haplak-mux) once, and copies the
packages, each node's config and the secrets to every host. Then it goes round twice: first
to ask each node what the new program would do with its data, and then, if nothing is wrong,
to install it, one node at a time. What it runs on a host, as root, is `host.sh`, beside it.
Run it with `--dry-run` first, to see every command without reaching any host:

```console
$ deploy/production/deploy.sh --dry-run 0
deploy.sh: packaging shop
+ haplak package
+ haplak package --mux
deploy.sh: checking node 0, on 192.0.2.10 (x86_64-unknown-linux-musl)
+ ssh 192.0.2.10 rm -rf .shop-deploy && mkdir -m 0700 .shop-deploy
+ scp -q deploy/production/host.sh deploy/production/n0/config.json
deploy/production/secret deploy/production/node-secret 192.0.2.10:.shop-deploy/
+ scp -q target/haplak/shop-for-x86_64-unknown-linux-musl.deb
192.0.2.10:.shop-deploy/app.deb
+ scp -q target/haplak/haplak-mux-for-x86_64-unknown-linux-musl.deb
192.0.2.10:.shop-deploy/mux.deb
+ ssh -t 192.0.2.10 sudo sh .shop-deploy/host.sh check
deploy.sh: upgrading node 0, on 192.0.2.10
+ ssh -t 192.0.2.10 sudo sh .shop-deploy/host.sh install 192.0.2.10
deploy.sh: done; deploy/production/deploy.sh check shows each node's state
```

On a host's first deployment, `host.sh install` installs haplak-mux before the shop; after
that, only a newer haplak-mux replaces it. This is the part that puts the shop there:

```{.bash include="ch20/deploy/production/host.sh" from="    install_config" to="    tidy"}
```

The first deployment starts each node in turn, and the cluster serves once two are up. Every
later one is a *rolling* upgrade: each node must serve again (with a quorum, caught up, as
its `/up` says) before the next is touched, so two nodes are always up and the shop never
stops. Other apps on the same hosts are untouched, and haplak-mux keeps running, only reading
the routes again.

```console
$ deploy/production/deploy.sh --firewall
$ deploy/production/deploy.sh check
```

`check` shows each node's state, as `shop status` does on your laptop.

A new node also needs its certificate, which takes a minute or so. The script waits for that
too, but if none comes it only says so, and goes on.

If a node doesn't serve within a minute of its upgrade, the script shows the end of its log,
puts its old program, config and secrets back, and stops, leaving the others alone. The shop
serves throughout, and you can mend the new version in your own time.

## What Happens to the Data

A deployment never deletes data. But a new version may need to migrate it (Chapter 14), or
may not be able to use it at all. It's better to know that beforehand than from a node that
won't start, which is what the first round is for. On each host, the new shop asks the
running one which models and formats it has, and compares them with its own:

```console
$ shop check-upgrade --config /etc/haplak/shop/config.json
n0: its data is kept, and will be migrated (after which the older program can't
be used)
    Product: version 1 to 2, rewriting 12 rows once every node runs the new code
```

What `deploy.sh` does next depends on the answers:

| The new program... | `deploy.sh` |
|---|---|
| keeps the data as it is | goes on |
| will migrate it | asks you first (`--yes` doesn't), and backs it up |
| can't use it | stops, saying why, with nothing changed |
| can't tell, since a node can't say what it holds | stops (`--unchecked` goes on) |

It also stops if a node is down or can't be reached, since upgrading another would leave two
down (`--allow-down` goes on). To hear the answers and change nothing, use `--check-only`.

A program *can't use* the data if a model was changed without a new version, if a new version
doesn't say how to read the older rows, if the data is from a newer release than the program,
or if Haplak's own format has changed, which it may until Haplak 1.0.

::: note
**What Haplak's version numbers promise.** From 1.0.0, the first release for production,
they'll obey the rules of *semantic versioning*\index{semantic versioning}: only a new major
version (1.0 to 2.0) may break an app. Until then, only the minor and patch numbers change. A new
minor version (0.8 to 0.9) may break your code, configs and data, so read its section of
Haplak's `CHANGELOG.md` before you upgrade. A new patch version (0.9.0 to 0.9.1) breaks
nothing. Cargo knows this rule: `haplak = "0.9.0"` in `Cargo.toml` takes a newer patch, but
never 0.10.
:::

**The backup** is made on the first node to be upgraded, just before it is, since an export
needs a stopped node. It stays on that host, in `/var/lib/haplak/shop/backups/`, and only the
newest is kept. Appendix D says what's in one, and what it can restore.

::: warning
A backup has everything in it, customers' personal data included, and deleting a customer's
account doesn't reach it (Chapter 13). Delete it once you're sure of the new version. Until
then, `deploy.sh check` reminds you that it's there.
:::

## Starting Again with No Data

Sometimes the data can go: a staging cluster has served its purpose, or the shop isn't open
yet and the new program can't use what's there.

```console
$ deploy/staging/deploy.sh wipe
```

It asks you to type the cluster's domain, so that you can't wipe the wrong one by habit, and
no flag skips that. It needs to log in as root, or to use sudo without a password, as it
changes several hosts at once.

Wiped nodes can't be mixed with the rest: one that rejoined its cluster would be sent all the
old data again by the others. So the wipe builds a *second* cluster on the same hosts, with
new secrets, and moves the nodes to it. Each cluster needs a majority to serve, and the same
three hosts can't give both one, so there's a moment when neither serves:

1. Node 0 stops, and its data is set aside. Nodes 1 and 2 serve the old data.
2. *The switch:* node 1 moves too, and the two start as the new cluster. They're a majority.
3. Node 2 moves.

Tried with five nodes, in containers on one machine, the switch left the site without any
node to answer for less than a tenth of a second, and without a majority, so unable to take
an order, for about a second. Between real hosts, expect a few seconds.

Nothing is deleted yet. Each host keeps its old data, with the old program and secrets, in
`/var/lib/haplak/staging-shop-before-wipe/`, and the certificates are copied to the new
cluster (Let's Encrypt issues only so many a week). If the new cluster doesn't serve within
half a minute or so, or anything fails before that, the old one is put back as it was. If the
wipe itself is interrupted, run it again: it puts everything back, or goes on if the new
cluster already serves. Once you're sure:

```console
$ deploy/staging/deploy.sh wipe --delete-old
```

The new secrets mean that old logins, invitations and links stop working. The first user,
`admin`, is made again, with a new password in one node's log (Chapter 8).

::: {.note title="Draft"}
`deploy.sh` has been run for this draft against containers running Debian and systemd, over
ssh: first deployments, upgrades, a migration, a broken version put back, and wipes
(interrupted ones too), with haplak-mux in front. Certificates, the firewall and real hosts
far apart weren't part of that. This section will show a real first deployment's output.
:::

## Direct Form: One App, No Mux

`haplak deploy init --direct` writes the other shape of deployment: each node binds ports 53,
80 and 443 itself, with nothing between visitors and the shop, and haplak-mux isn't
installed. It suits an app that will always have its hosts to itself: there's one process
fewer on each, and one fewer program to keep up to date.

What it costs is the hosts: no second app, and no `staging-` package, can join them, and
installing either is refused (as installing a direct-form app beside haplak-mux is). Moving
to the mux later means running `deploy init` again without `--direct` (after deleting the
nodes' configs), then deploying node by node. The cluster keeps serving throughout, though
each host's public ports change hands during its turn.

## Answering with the Nearest Nodes

Each node puts its own address first in its answer, then the other nodes that are up, nearest
first by the round trips it measures to each. Many resolvers ask the name server that answers
them quickest, and a customer's resolver is usually near the customer, so a customer in
Sydney is likelier to be sent to a node in Sydney than to one in Frankfurt. Likelier, and no
more: some resolvers ask every name server in turn, some shuffle the addresses in an answer,
and a company's resolver or a VPN may be far from the person using it. Every node that's up
stays in the answer, so a browser always has others to try.

A node that can't serve (cut off from the others, or catching up) puts itself last, and so
does one that's stopping.

::: {.note title="Draft"}
Answering by the asker's own address (the resolver's, or the client subnet it passes on)
would send each customer to the closest node more surely. This section will show it once the
cluster's DNS can.
:::

## A Five-Node Shop on Four Continents

::: {.note title="Draft"}
A shop with customers everywhere can put five nodes on four continents: any two can fail,
pages are read from a nearby node, and only writes pay for the distance. This section will
deploy one, with nearest-node answers, and measure what each kind of request costs.
:::

## Summary

Three nodes, in places that fail independently, each a Debian or Ubuntu machine with systemd.
`haplak deploy init` writes their configs, the secrets and the script that deploys them; it
never logs in anywhere itself. `haplak package` builds a static Debian package of the shop,
the same for every node, with nothing secret in it. On each host, haplak-mux owns ports 53,
80 and 443 and passes each connection to the app whose name it's for, undecrypted, so the
shop's staging cluster (or any other app) can share the machines, each in a block of ports of
its own. The nodes serve the domain's DNS, delegated to them with NS and glue records, so
customers are sent only to nodes that are up; each orders and renews its own certificate from
Let's Encrypt through that DNS. `deploy.sh` first asks every node what the new program would
do with its data, and stops if it couldn't use it. Then it deploys one node at a time, each
serving again before the next, so the shop keeps serving through every deployment after the
first, and puts back a program that doesn't serve.

In the next chapter, you'll look at what keeps the cluster secure: the nodes' signed and
encrypted traffic, the headers every page carries, and what the firewall is for.
