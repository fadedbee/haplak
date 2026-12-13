#!/usr/bin/env bash
# What a chapter changes in the shop: the differences between two stages.
#
#   tools/stage-diff.sh ch02 ch03
set -eu
cd "$(dirname "$0")/../code"
[ $# = 2 ] || { echo "usage: tools/stage-diff.sh chNN chMM" >&2; exit 1; }
diff -ruN --exclude=target --exclude=.haplak --exclude=Cargo.lock "$1" "$2" || true
