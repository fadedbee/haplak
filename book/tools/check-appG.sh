#!/usr/bin/env bash
# Checks that Appendix G's stage (appG) is ch22's shop with `query!` in place of some of its
# reads, and nothing else: each file that differs from ch22's uses `query!` (but Cargo.toml,
# which differs only in the package's name), and no query needs `#[allow(deprecated)]`.
#
#   tools/check-appG.sh
set -eu
cd "$(dirname "$0")/../code"
bad=0
changed=$(diff -rqN --exclude=target --exclude=.haplak --exclude=Cargo.lock ch22 appG |
    sed -n 's|^Files ch22/\(.*\) and appG/.* differ$|\1|p')
for f in $changed; do
    case "$f" in
    Cargo.toml)
        if ! diff -q <(sed 's/^name = "shop-ch22"$/name = "shop-appG"/' ch22/Cargo.toml) appG/Cargo.toml >/dev/null; then
            echo "check-appG: appG/Cargo.toml differs from ch22's in more than its name" >&2
            bad=1
        fi
        ;;
    *)
        if ! grep -q 'query!' "appG/$f"; then
            echo "check-appG: appG/$f differs from ch22's, but has no query!" >&2
            bad=1
        fi
        ;;
    esac
done
if grep -rn --include='*.rs' 'allow(deprecated)' appG/src; then
    echo "check-appG: a query in appG needs #[allow(deprecated)]" >&2
    bad=1
fi
((bad)) && exit 1
echo "check-appG: appG is ch22 with query! in $(grep -rl --include='*.rs' 'query!' appG/src | wc -l) files"
