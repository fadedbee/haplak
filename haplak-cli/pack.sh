#!/usr/bin/env bash
# Fills embedded/ from starters/: what the creator's binary embeds (see build.rs). Each
# starter is copied as it is, but for what is built or run (target/, .haplak/, Cargo.lock),
# with Cargo.toml renamed Cargo.toml.in, since `cargo package` leaves out any directory
# holding a Cargo.toml. tests/embedded.rs fails if embedded/ differs from starters/.
set -eu
cd "$(dirname "$0")"
rm -rf embedded
mkdir embedded
for starter in starters/*/; do
    name=$(basename "$starter")
    (cd "$starter" && find . -type f ! -path './target/*' ! -path './.haplak/*' ! -name Cargo.lock -print0) |
        while IFS= read -r -d '' f; do
            to="embedded/$name/${f#./}"
            [ "$(basename "$f")" = Cargo.toml ] && to="$to.in"
            mkdir -p "$(dirname "$to")"
            cp -p "$starter/$f" "$to"
        done
done
echo "pack.sh: embedded $(find embedded -type f | wc -l) files"
