#!/usr/bin/env bash
# Checks deploy/: it's what `haplak deploy init` writes today for the hosts
# the chapter uses (the shop, and its staging- package), and deploy.sh's dry
# run shows each host's commands. (tests/deploy.rs checks that each node's
# config is one the shop accepts.)

set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fail() { echo "check-deploy.sh: $*" >&2; exit 1; }

(cd ../../.. && cargo build -q -p haplak-cli)
cp Cargo.toml "$tmp/"
init() {
    ../../../target/debug/haplak deploy init --dir "$tmp" \
        --host 192.0.2.10 --host 198.51.100.20 --host 203.0.113.30 \
        --agree-tos --contact mailto:ops@kettle-and-crumb.example "$@" >/dev/null
}
init --zone kettle-and-crumb.example
init --staging
diff -r --exclude=secret --exclude=node-secret deploy "$tmp/deploy" ||
    fail "deploy/ differs from what haplak deploy init writes"
echo "ok:   deploy/ is what haplak deploy init writes"

shown=$(cd "$tmp" && bash deploy/production/deploy.sh --dry-run 2>&1)
for line in \
    "deploy.sh: checking node 2, on 203.0.113.30" \
    "deploy.sh: upgrading node 2, on 203.0.113.30" \
    "+ haplak package --mux" \
    "+ ssh -t 192.0.2.10 sudo sh .shop-deploy/host.sh check" \
    "+ ssh -t 192.0.2.10 sudo sh .shop-deploy/host.sh install 192.0.2.10" \
    "deploy/production/n1/config.json deploy/production/secret" \
    "linux-musl.deb 198.51.100.20:.shop-deploy/app.deb"; do
    grep -qF -- "$line" <<<"$shown" || fail "no \"$line\" in:
$shown"
done
shown=$(cd "$tmp" && bash deploy/staging/deploy.sh --dry-run 0 2>&1)
grep -qF -- "+ haplak package --staging --mux" <<<"$shown" ||
    fail "staging's dry run doesn't package staging-shop: $shown"
echo "ok:   deploy.sh --dry-run, for both"
echo "check-deploy.sh: all good"
