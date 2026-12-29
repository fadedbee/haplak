# Running and deploying the book's shop

The book builds a whole app, a shop, one chapter at a time. Its final stage,
`book/code/ch22`, is a complete app with its tests. This guide runs it on your own machine,
then deploys it to five servers of your own. Chapter 20 of the book explains each step.

## 1. Build and run it locally

You need git, Rust 1.85 or later (`rustup update`), and a C compiler (`build-essential` on
Debian or Ubuntu), because two of the shop's dependencies (zstd and mimalloc) are partly
written in C.

```sh
git clone https://github.com/fadedbee/haplak.git
cd haplak/book/code/ch22
./run.sh
```

- **What happens:** `run.sh` builds the shop (the first build takes a few minutes), then
  starts a cluster of three nodes on your machine, as `dev.json` says. Their pages are at
  <http://127.0.0.1:8080>, <http://127.0.0.1:8081> and <http://127.0.0.1:8082>.
- **Your admin login:** on first start, node 0 creates the first user, `admin`, with a
  random password, and `run.sh` prints it ("registered the first user, admin, with password
  … (change it on the account page)"). Log in with it to reach the stock, users and
  invitation pages.
- **While it serves,** type `stop 1` or `start 1` to stop or restart a node, `kill 1` to
  end one without warning, as a crash would, `status` to see each node's state, or `open 2`
  to open node 2 in a browser. Ctrl-C stops them all, and checks that their databases are
  identical.
- **Data:** the nodes keep their data in `.haplak/dev/` between runs. `./run.sh --fresh`
  starts again empty.

## 2. Deploy to five servers, in direct form

"Direct" form means each node binds ports 53, 80 and 443 itself, with no haplak-mux in
front. It suits hosts the shop will always have to itself: no second app, and no
`staging-` cluster, can join them later without redeploying in mux form (Chapter 20,
"Direct Form: One App, No Mux"). Five nodes keep serving with any two of them down.

### What you need first

- **Five servers:** Debian or Ubuntu with systemd, reachable by ssh as a user with sudo.
  Each server's public IP address must be on its own network interface, as on most virtual
  servers. It must not be behind a cloud provider's NAT, as on AWS or GCP.
- **Open ports:** 53 (UDP and TCP), 80 and 443 from anywhere, and each node's peer port
  from the other four. The peer port is `port_base` in `deploy.json` (20410 for the package
  `shop`). `deploy.sh --firewall` does this with ufw: it installs ufw if a host lacks it,
  adds these rules (keeping the host's own; ssh's is never removed), and turns it on.
- **No other firewall in the way:** if a host also runs another (firewalld, nftables rules
  of its own, a provider's), it must allow the same ports. A packet must pass every firewall
  on the host, so one that drops the peer port leaves the nodes unable to form a quorum:
  each then waits, saying in `journalctl -u shop` how many nodes it has heard from.
- **A domain you control,** delegated to the cluster: the nodes serve its DNS themselves,
  and order their own certificates from Let's Encrypt through it.

### Write the deployment

On your build machine, starting in the clone (replace `YOUR_IP_0` to `YOUR_IP_4`,
`shop.example.com`, the contact address and the ssh user with your own):

```sh
# Haplak's creator, built from this checkout so it matches the framework exactly
cargo install --path haplak-cli

# The cross-building tools `haplak package` uses (once)
cargo install --locked cargo-zigbuild
rustup target add x86_64-unknown-linux-musl     # aarch64-unknown-linux-musl for ARM hosts
pip3 install ziglang                             # or Zig from https://ziglang.org/download/

# The shop as an app of your own, beside the clone: deploy from there, never from the book's
# stage, whose deploy/ is the book's example (and is published with the repository)
cp -r book/code/ch22 ../shop
cd ../shop
rm -rf target .haplak deploy tests/deploy.rs check-deploy.sh   # the book's example deployment
sed -i 's/^name = "shop-ch22"/name = "shop"/; s|path = "../../../haplak"|path = "../haplak/haplak"|' Cargo.toml
printf '\n[workspace]\n' >> Cargo.toml          # a project of its own
cp ../haplak/book/code/Cargo.lock .              # the versions the book's stages are tested with

haplak deploy init --direct \
    --host YOUR_IP_0 --host YOUR_IP_1 --host YOUR_IP_2 --host YOUR_IP_3 --host YOUR_IP_4 \
    --zone shop.example.com \
    --agree-tos --contact mailto:you@example.com \
    --ssh-user YOUR_SSH_USER
```

- **Your own copy:** `../shop` uses the framework from the clone (its `haplak` dependency is
  the path `../haplak/haplak`), so keep the two side by side. The tests that check the
  book's example deployment are left out; the rest pass as they do in the book.
- **What `deploy init` writes:** `deploy/production/`, holding each node's config, the secrets
  every node shares (`secret` and `node-secret`, mode 0600 and git-ignored: keep them out of
  any repository), `deploy.sh`, `host.sh` (what it runs on each host), and a README specific
  to your hosts. If you keep the shop in git, `git init` in `../shop`: the secrets stay out,
  and your hosts' addresses stay in your own repository, not the book's.
- **Node order:** node 0 is the first `--host`, and so on.
- **Node names (optional):** `--host YOUR_IP_0,ny` also names node 0 `ny`. It's then
  `ny.shop.example.com` in DNS and `ny` on the status page, and `deploy.sh ny` deploys it.
- **ARM hosts:** add `--target aarch64-unknown-linux-musl`.

### Delegate the domain

At your domain's registrar, delegate the zone to the five nodes: one `NS` record and one
`A` record (the "glue") for each node. The README that `deploy init` wrote lists them with
your addresses:

```text
shop.example.com.        NS  node0.shop.example.com.
node0.shop.example.com.  A   YOUR_IP_0
shop.example.com.        NS  node1.shop.example.com.
node1.shop.example.com.  A   YOUR_IP_1
...and the same for node2, node3 and node4
```

### Deploy

```sh
deploy/production/deploy.sh --dry-run      # what each host will run, as root
deploy/production/deploy.sh --firewall     # package once, then install node by node
deploy/production/deploy.sh --check-only   # what a new version would do with the data
deploy/production/deploy.sh check          # each node's state
```

- **What `deploy.sh` does:** it builds one static package (`shop_<version>_amd64.deb`, with
  `haplak package`), copies it and each node's config and secrets over ssh, and installs on
  one host at a time. Each node is serving again before the next one starts.
- **On each host:** the config and secrets are in `/etc/haplak/shop/`, the data in
  `/var/lib/haplak/shop/`, and the service runs as the user `shop`. Its log is
  `journalctl -u shop`.
- **Your admin password:** node 0 prints the first user's password to its log:
  `journalctl -u shop | grep 'first user'`.
- **Upgrading:** run `deploy/production/deploy.sh` again for each new version. It upgrades
  one node at a time, so the shop keeps serving. It first asks every node what the new version
  would do with its data: it stops if that can't be used, and asks you before migrating it
  (after a backup, on one host). A version that doesn't serve is put back.
- **Starting again with no data:** `deploy/production/deploy.sh wipe`, for data that a new
  version can't use (Haplak's own format may change until 1.0). It asks for the domain, and
  sets the old data aside on each host until `deploy.sh wipe --delete-old`. It needs
  `--ssh-user root`, or sudo without a password.

### Email (optional)

Without a mail server, each node writes the emails it would send to its log. To send them,
add a `"mail"` object to each `deploy/production/nN/config.json` (`from`, `smtp_host`,
`smtp_username` and `smtp_password_file`), put the password file beside the secrets on each
host yourself (`deploy.sh` doesn't copy it), and deploy again.

### Changing the settings later

To name the nodes of a running cluster, say, or to change another of `deploy init`'s
settings. It never overwrites a file that would differ, so delete what it wrote first, but
**never** `secret` or `node-secret`:

```sh
cp -r deploy/production ../production-before   # keep what you added by hand
cd deploy/production
rm -f deploy.json deploy.sh host.sh .gitignore README.md firewall.ufw n*/config.json
cd ../..
haplak deploy init --direct --host YOUR_IP_0,ny ...   # every flag, not only the new ones
diff -r ../production-before deploy/production
```

- **Put back what you added by hand,** before deploying: the `"mail"` object in each
  `nN/config.json`, and any changes to `deploy.sh` or `host.sh`. Without `"mail"`, the
  nodes would stop sending emails, and only write them to their logs. The `diff` shows
  what's missing.
- **Give the hosts in the same order:** it numbers the nodes, and a node started with
  another's number would join as the wrong member.
- **Then deploy:** `deploy/production/deploy.sh`, as for an upgrade. A node with a new name
  orders a new certificate, and until the last node is deployed, some nodes don't know the
  new names yet. Every other name answers throughout.
- **Delete `../production-before`** once it's done: it has a copy of the secrets.

### Your first deployment

`deploy.sh` has been tried against containers running Debian and systemd, behind haplak-mux,
but without certificates or a firewall, and not across real hosts. So treat your first
deployment as a first:

- **Start with Let's Encrypt's test server:** add `--acme staging` to `deploy init`. Its
  limits are generous, but no browser trusts its certificates. Once everything works,
  run `deploy init` again without `--acme staging`, as in "Changing the settings later"
  above, and deploy again.
- **Read the dry run's output** before deploying for real.
- **Uninstalling:** `apt remove shop` on a host stops its node. `apt purge shop` also
  deletes its config and secrets, but never its data, and says where that is.
