#!/usr/bin/env bash
# Carries a fix from one stage to every later one. Later stages began as copies of earlier
# ones, so a change to the framework usually breaks the same code in several of them.
#
#   tools/forward.sh start ch05    copy ch05 before fixing it (to code/.forward/ch05)
#   ... fix ch05 by hand until it builds and its tests pass ...
#   tools/forward.sh finish ch05   apply the same change to ch06, ch07, ...; list any
#                                  stage the patch didn't fit, to fix by hand
set -eu
cd "$(dirname "$0")/../code"
usage() { echo "usage: tools/forward.sh start|finish chNN" >&2; exit 1; }
[ $# = 2 ] || usage
stage=$2
[ -d "$stage" ] || { echo "forward.sh: no stage $stage" >&2; exit 1; }
copy=.forward/$stage

case "$1" in
start)
    [ -e "$copy" ] && { echo "forward.sh: $copy exists: finish it, or delete it" >&2; exit 1; }
    mkdir -p .forward
    rsync -a --exclude .haplak "$stage/" "$copy/"
    echo "forward.sh: copied $stage to $copy; fix $stage, then: tools/forward.sh finish $stage"
    ;;
finish)
    [ -d "$copy" ] || { echo "forward.sh: no copy of $stage: run start first" >&2; exit 1; }
    patch_file=.forward/$stage.patch
    (diff -ruN --exclude=.haplak --exclude=Cargo.lock "$copy" "$stage" || true) >"$patch_file"
    if [ ! -s "$patch_file" ]; then
        echo "forward.sh: $stage hasn't changed"
    else
        by_hand=()
        for later in ch*; do
            [[ "$later" > "$stage" ]] || continue
            if patch -d "$later" -p1 --forward --batch --dry-run --quiet <"$patch_file" >/dev/null; then
                patch -d "$later" -p1 --forward --batch --quiet <"$patch_file"
                echo "forward.sh: patched $later"
            else
                by_hand+=("$later")
            fi
        done
        ((${#by_hand[@]})) && echo "forward.sh: fix by hand (the patch, $patch_file, didn't fit): ${by_hand[*]}"
    fi
    rm -rf "$copy"
    ;;
*) usage ;;
esac
