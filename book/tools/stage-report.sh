#!/usr/bin/env bash
# For each stage: the files it changes from the stage before, and whether the book's text
# includes each (by an include="..." listing). A changed file the text never shows may be
# a change the chapter doesn't explain. Appendix G's stage (appG) comes last, against ch22.
#
#   tools/stage-report.sh
set -eu
cd "$(dirname "$0")/.."
included=$(grep -oh 'include="[^"]*"' inputs/haplak-book/*.md 2>/dev/null | sed 's/include="\(.*\)"/\1/' | sort -u)
prev=""
for stage in $(cd code && ls -d ch* | sort) appG; do
    echo "$stage:"
    if [ -z "$prev" ]; then
        files=$(cd "code/$stage" && find . \( -name target -o -name .haplak \) -prune -o -type f ! -name Cargo.lock -print | sed 's|^\./||' | sort)
    else
        files=$(diff -rqN --exclude=target --exclude=.haplak --exclude=Cargo.lock "code/$prev" "code/$stage" | sed -n "s|^Files code/$prev/\(.*\) and code/$stage/.* differ$|\1|p" | sort)
    fi
    for f in $files; do
        if grep -qx "$stage/$f" <<<"$included"; then echo "  shown     $f"; else echo "  not shown $f"; fi
    done
    prev=$stage
done
