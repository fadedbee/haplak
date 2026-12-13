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
2. The names on this node's certificate: the shop's, and its own.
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
- **DNS:** the name a query asks about, so a resolver asking for `www.kettle-and-crumb.example`
  reaches the shop's DNS, and so does Let's Encrypt, checking a challenge.

Before the connection's own bytes, the mux sends a *PROXY protocol* header saying whose
connection it is, so the shop sees each visitor's address (to limit sign-in attempts, say),
not the mux's. Only the mux can send it: the node's ports are on loopback, and refuse a
connection without one.

The mux forwards only to nodes on its own host. If the shop's node there is down, the
cluster's DNS stops sending browsers to that host within half a minute (below), and until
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
to install it; it never installs anything itself.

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
(and `www.`) with the addresses of the nodes it has heard from in the last 25 seconds, so
browsers are sent only to nodes that are up; `node0.` to `node2.` name each node, up or not;
and `leader.` names the node currently leading the cluster, for operators.

For that, the domain above yours must send DNS queries for your domain to your nodes. Where
you registered the domain, add the records `deploy/production/README.md` lists:

```{.text include="ch20/deploy/production/README.md" from="    kettle-and-crumb.example.  NS    node0" to="    node2."}
```

The NS records *delegate* the domain to the three nodes; the A records beside them (the
*glue*) give each name server's address, since a resolver can't look up `node0`'s address
in a domain `node0` serves. Registrars call these "custom name servers" or "glue records",
and some want the names registered as "hosts" first.

Answers carry a five-second lifetime, so a node that stops is out of the answers within
half a minute. Resolvers and browsers may keep an answer longer, so a customer whose browser
was talking to that node may see a failed page or two before it's sent to another; an open
live page keeps trying to reconnect, and does once the browser's lookup gives it a node that's
up.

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

Each node's certificate names the shop (`kettle-and-crumb.example` and `www.`) and the node
itself (`node0.`), and its key never leaves the node. Renewal comes two thirds of the way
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
and nothing on production's would change. `deploy/staging/deploy.sh` deploys it.

## The Firewall, from the Routes

Each host needs few ports open, and haplak-mux writes a firewall for exactly those, from the
routes of the apps installed there. On the shop's hosts, with its staging cluster beside it:

```{.text include="ch20/firewall.nft"}
```

Anyone may reach ssh, DNS, HTTP and HTTPS; only each app's own nodes may reach its peer port.
Everything else is dropped. It's one table for the whole host, since a table per app would
drop the other apps' traffic. `deploy.sh --firewall` turns it on, and has it loaded at every
boot; from then on, every app installed or removed brings it up to date. Chapter 21 says why
each rule is there.

::: warning
The firewall lets ssh in on port 22. If your hosts' ssh listens elsewhere, put its port in
`/etc/haplak/haplak-mux/config.json` (`"ssh_port"`) before the first `deploy.sh
--firewall`, or you'll be locked out of your own machines.
:::

## Deploying, One Node at a Time

`deploy/production/deploy.sh` packages the shop (and haplak-mux) once, then for each node
copies the packages, the node's config and the secrets to its host, and installs them as
root. Run it with `--dry-run` first, to see everything it would run on your machines, as
root included:

```console
$ deploy/production/deploy.sh --dry-run 0
deploy.sh: packaging shop
+ haplak package
+ haplak package --mux
deploy.sh: node 0, on 192.0.2.10 (x86_64-unknown-linux-musl)
+ ssh 192.0.2.10 rm -rf .shop-deploy && mkdir -m 0700 .shop-deploy
+ scp -q target/haplak/shop-for-x86_64-unknown-linux-musl.deb
deploy/production/n0/config.json deploy/production/secret
deploy/production/node-secret target/haplak/install-shop-n0.sh
target/haplak/haplak-mux-for-x86_64-unknown-linux-musl.deb
192.0.2.10:.shop-deploy/
+ ssh -t 192.0.2.10 sudo sh .shop-deploy/install-shop-n0.sh
    | #!/bin/sh
    | # Installs shop on this host, as root. Written by deploy.sh.
    | ...
    | apt-get install -y -q ./haplak-mux-for-x86_64-unknown-linux-musl.deb
    | # Its config and secrets, readable by it and by root only.
    | install -d -m 0755 /etc/haplak
    | install -d -m 0750 /etc/haplak/shop
    | install -m 0640 config.json secret node-secret /etc/haplak/shop/
    | apt-get install -y -q --reinstall ./shop-for-x86_64-unknown-linux-musl.deb
deploy.sh: done; deploy/production/deploy.sh check shows each node's state
```

On a host's first deployment, the script installs haplak-mux before the shop; after that,
only a newer haplak-mux replaces it. The loop that does this, one node at a time:

```{.bash include="ch20/deploy/production/deploy.sh" from='for i in "${nodes' to="done"}
```

The first deployment starts each node in turn, and the cluster serves once two are up. Every
later one is a *rolling* upgrade: a node that was serving must serve again (with a quorum,
caught up, as its `/up` says) before the next is touched, so two nodes are always up and the
shop never stops. Other apps on the same hosts are untouched, and haplak-mux keeps running,
only reading the routes again. If a node doesn't come back, the script stops, leaving the
others alone, and tells you where to look.

```console
$ deploy/production/deploy.sh --firewall
$ deploy/production/deploy.sh check
```

`check` shows each node's state, as `shop status` does on your laptop.

::: {.note title="Draft"}
The deployment above hasn't yet been run on real hosts for this draft: `deploy.sh`'s dry run
is tested, the packages have been installed in a container, and each piece (the configs,
haplak-mux in front of two apps, HTTPS with certificates ordered through it) is tested on
its own. This section will show a real first deployment's output.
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

::: {.note title="Draft"}
The cluster's DNS answers with every node that's up, so a customer in Sydney may be sent to a
node in Frankfurt. Answering with the nodes nearest the asker (by the resolver's address, or
the client subnet it passes on) would send each customer to the closest node. This section
will show it once the cluster's DNS can.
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
Let's Encrypt through that DNS. `deploy.sh` deploys one node at a time, each serving again
before the next, so the shop keeps serving through every deployment after the first.

In the next chapter, you'll look at what keeps the cluster secure: the nodes' signed and
encrypted traffic, the headers every page carries, and what the firewall is for.
