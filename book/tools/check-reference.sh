#!/usr/bin/env bash
# Checks that Appendix E (the configuration reference) names every flag of the
# last stage's binary, of its `cluster-config`, and of `haplak deploy init`,
# each in backticks, so the appendix can't fall behind the code.

set -eu
cd "$(dirname "$0")/.."
appendix=inputs/haplak-book/28-appendix-config.md
last=$(basename "$(ls -d code/ch* | sort | tail -1)")
(cd code && cargo build -q -p "shop-$last" --bin shop)
(cd .. && cargo build -q -p haplak-cli)
shop=../target/debug/shop haplak=../target/debug/haplak

flags=$({
    "$shop" --help
    "$shop" cluster-config --help
    "$haplak" deploy init --help
} | grep -oE '^ +(-[a-zA-Z], )?--[a-z0-9-]+' | grep -oE -- '--[a-z0-9-]+' | sort -u)
missing=0
for flag in $flags; do
    [ "$flag" = --help ] && continue
    if ! grep -qF -- "\`$flag\`" "$appendix"; then
        echo "check-reference: Appendix E doesn't name $flag" >&2
        missing=1
    fi
done
((missing)) && exit 1
echo "check-reference: Appendix E names all $(wc -w <<<"$flags") flags of $last's shop"
