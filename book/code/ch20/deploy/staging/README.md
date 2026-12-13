# Deploying staging-shop

Written by `haplak deploy init`, from `deploy.json`. Run again with the same
flags, it changes nothing; with others, it refuses to change a file here
that would differ, so delete those first (the nodes' configs, say). The
secrets are made once, and kept.

| File | What it is |
|---|---|
| `deploy.json` | The settings, the port block among them (kept, never changed by itself) |
| `nN/config.json` | Node N's config: `/etc/haplak/staging-shop/config.json` on its host |
| `secret`, `node-secret` | The secrets every node shares: keep them out of the repository |
| `deploy.sh` | Packages the app, then installs it on each node in turn |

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
   which deploy.sh doesn't copy: put it there yourself).

Each node orders its own certificate from Let's Encrypt, through the
cluster's DNS: nothing is needed on port 80, and no proxy.

## Deploying

```console
$ deploy/staging/deploy.sh --dry-run   # what each host would run
$ deploy/staging/deploy.sh --firewall  # package, install every node
$ deploy/staging/deploy.sh check       # each node's state
```

Run `deploy/staging/deploy.sh` again for each new version: one node at a
time is upgraded, each serving again before the next, so the cluster keeps
serving.

Removing the package (`apt remove staging-shop`) stops the node; purging it
(`apt purge staging-shop`) deletes its config and secrets too, but never its
data, and says where that is.
