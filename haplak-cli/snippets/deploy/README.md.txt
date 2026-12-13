# Deploying {{package}}

Written by `haplak deploy init`, from `deploy.json`. Run again with the same
flags, it changes nothing; with others, it refuses to change a file here
that would differ, so delete those first (the nodes' configs, say). The
secrets are made once, and kept.

| File | What it is |
|---|---|
| `deploy.json` | The settings, the port block among them (kept, never changed by itself) |
| `nN/config.json` | Node N's config: `/etc/haplak/{{package}}/config.json` on its host |
| `secret`, `node-secret` | The secrets every node shares: keep them out of the repository |
| `deploy.sh` | Packages the app, then installs it on each node in turn |

`haplak package` builds the package itself, `{{package}}_<version>_<arch>.deb`
in `target/haplak/`: the binary (static, so it runs on any Debian or
Ubuntu), its systemd unit and its install scripts, nothing secret. On a
host, the node keeps its data in `/var/lib/haplak/{{package}}/`, as user
`{{package}}`.

{{form_text}}

## Before the first deployment

1. **Hosts:** Debian or Ubuntu with systemd, one node each, reachable over
   ssh by you, with sudo. Each node's peer port, {{port_base}}, listens on
   its host's address as given to `--host`, so that address must be on the
   host's own network interface (as on most virtual servers; not behind a
   cloud's NAT, as on AWS or GCP). Ports 53 (UDP and TCP), 80 and 443 must
   be reachable from the internet, and port {{port_base}} from each other.
2. **Building:** `haplak package` cross-builds with
   [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) and Zig,
   from any OS: it says how to install them if they're missing.
3. **The domain:** the nodes serve the zone's DNS themselves. Where the
   domain above it is registered, delegate it to them, with these records
   (the "glue" gives each name server's address):

{{records}}

4. **Email:** without a mail server, each node writes the emails it would
   send to its journal (`journalctl -u {{package}}`). To send them, add a
   `"mail"` object to each config: its `from`, `smtp_host`,
   `smtp_username` and `smtp_password_file` (a file beside the secrets,
   which deploy.sh doesn't copy: put it there yourself).

{{https}}

## Deploying

```console
$ deploy/{{kind}}/deploy.sh --dry-run   # what each host would run
$ deploy/{{kind}}/deploy.sh --firewall  # package, install every node
$ deploy/{{kind}}/deploy.sh check       # each node's state
```

Run `deploy/{{kind}}/deploy.sh` again for each new version: one node at a
time is upgraded, each serving again before the next, so the cluster keeps
serving.

Removing the package (`apt remove {{package}}`) stops the node; purging it
(`apt purge {{package}}`) deletes its config and secrets too, but never its
data, and says where that is.
