# Deploying staging-shop

Written by `haplak deploy init`, from `deploy.json`. Run again with the same
flags, it changes nothing; with others, it refuses to change a file here
that would differ, and lists them: delete those, and run it again with every
flag, the hosts in the same order (it numbers the nodes). Anything you added
to them by hand, such as `"mail"` (below), is deleted too: keep a copy, and
put it back before deploying. The secrets are made once, and kept: never
delete them.

| File | What it is |
|---|---|
| `deploy.json` | The settings, the port block among them (kept, never changed by itself) |
| `nN/config.json` | Node N's config: `/etc/haplak/staging-shop/config.json` on its host |
| `secret`, `node-secret` | The secrets every node shares: keep them out of the repository |
| `deploy.sh` | Packages the app, then installs it on each node in turn |
| `host.sh` | What `deploy.sh` copies to each host and runs there, as root |

`haplak package` builds the package itself, `staging-shop_<version>_<arch>.deb`
in `target/haplak/`: the binary (static, so it runs on any Debian or
Ubuntu), its systemd unit and its install scripts, nothing secret. On a
host, the node keeps its data in `/var/lib/haplak/staging-shop/`, as user
`staging-shop`.

These nodes run behind **haplak-mux**, which deploy.sh installs on each host
the first time. It owns ports 53, 80 and 443, and forwards each connection
or query to the Haplak app on the host that claims its name, so other apps
(and a `staging-` package) can share these hosts: give each its own
`--port-base`. The nodes listen only on loopback, but for their peer port.

## Before the first deployment

1. **Hosts:** Debian or Ubuntu with systemd, one node each, reachable over
   ssh by you, with sudo. Each node's peer port, 43330, listens on
   its host's address as given to `--host`, so that address must be on the
   host's own network interface (as on most virtual servers; not behind a
   cloud's NAT, as on AWS or GCP). Ports 53 (UDP and TCP), 80 and 443 must
   be reachable from the internet, and port 43330 from each other.
2. **Building:** `haplak package` cross-builds with
   [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) and Zig,
   from any OS: it says how to install them if they're missing.
3. **The domain:** the nodes serve the zone's DNS themselves. Where the
   domain above it is registered, delegate it to them, with these records
   (the "glue" gives each name server's address):

    staging-kettle-and-crumb.example.  NS    node0.staging-kettle-and-crumb.example.
    node0.staging-kettle-and-crumb.example.  A  192.0.2.10
    staging-kettle-and-crumb.example.  NS    node1.staging-kettle-and-crumb.example.
    node1.staging-kettle-and-crumb.example.  A  198.51.100.20
    staging-kettle-and-crumb.example.  NS    node2.staging-kettle-and-crumb.example.
    node2.staging-kettle-and-crumb.example.  A  203.0.113.30

4. **Email:** without a mail server, each node writes the emails it would
   send to its journal (`journalctl -u staging-shop`). To send them, add a
   `"mail"` object to each config: its `from`, `smtp_host`,
   `smtp_username` and `smtp_password_file` (a file beside the secrets,
   which deploy.sh doesn't copy: put it there yourself, readable only by
   the group `staging-shop`).

Each node orders its own certificate from Let's Encrypt, through the
cluster's DNS: nothing is needed on port 80, and no proxy.

## Deploying

```console
$ deploy/staging/deploy.sh --dry-run     # what each host would run
$ deploy/staging/deploy.sh --firewall    # package, install every node
$ deploy/staging/deploy.sh --check-only  # what would happen to the data
$ deploy/staging/deploy.sh check         # each node's state
```

Name nodes after it to deploy only those: by number (`0`), or by name if
`--host` gave them one (`--host IP,NAME`).

Run `deploy/staging/deploy.sh` again for each new version: one node at a
time is upgraded, each serving again before the next, so the cluster keeps
serving. Before it changes anything, it copies the new program to every host
and asks it what it would do with the data there:

| What it finds | What it does |
|---|---|
| The data is kept as it is | Goes on |
| The data will be migrated | Asks first (`--yes` doesn't), then backs it up on one host (`--no-backup` doesn't) |
| The new program can't use the data | Stops, saying why |
| A node can't say what it holds | Stops (`--unchecked` goes on) |
| A node is down, or can't be reached | Stops (`--allow-down` goes on) |

If a node doesn't serve within a minute of its upgrade, its old program,
config and secrets are put back, and `deploy.sh` stops, unless a migration
may have finished, since the old program couldn't read the data then.

A backup holds everything, personal data too. It stays on its host, in
`/var/lib/haplak/staging-shop/backups/`, until you delete it or the next one
replaces it. `deploy.sh check` mentions it.

### Starting again with no data

```console
$ deploy/staging/deploy.sh wipe
```

This replaces the data with none: for a staging cluster you're done with, or
for data the new program can't use. It asks you to type the domain first, and
makes new secrets, so that old logins and links stop working. It needs to log
in as root, or sudo without a password. The site is down for a few seconds,
and the first user, `admin`, is made again, with a new password in one node's
journal.

Each host keeps its old data, in `/var/lib/haplak/staging-shop-before-wipe/`,
until you're sure, and run:

```console
$ deploy/staging/deploy.sh wipe --delete-old
```

If a wipe is interrupted, run it again: it puts everything back if the new
cluster hadn't served yet, and goes on if it had.

Removing the package (`apt remove staging-shop`) stops the node; purging it
(`apt purge staging-shop`) deletes its config and secrets too, but never its
data, and says where that is.
