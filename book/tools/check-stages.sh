#!/usr/bin/env bash
# Checks the book's stages (code/chNN and code/appG): each passes Clippy and `haplak
# check-pure`, then its tests, then its check*.sh, if it has any (check.sh drives a real
# cluster with curl).
#
#   tools/check-stages.sh [--again] [--test STAGE] STAGE...
#
# --test STAGE   run only that stage's tests and check*.sh (`make check-quick`): the others
#                get Clippy, which still type-checks their tests, and check-pure
# --again        check every stage, even those unchanged since they last passed
#
# A stage is skipped if nothing it's built from has changed since it passed: its own files,
# the framework's crates, the locked dependencies, the toolchain and this script. What passed
# is recorded in the workspace's target/book-checks/, which is safe to delete.
#
# AT_ONCE (default 4) is how many of a stage's test programs run at a time. They mostly wait,
# for clusters and timeouts, so it's memory that limits it: some take 250 MB.
set -euo pipefail
cd "$(dirname "$0")/../code"
AT_ONCE=${AT_ONCE:-4}
root=$(cd ../.. && pwd)
passed=$root/target/book-checks

again=0 only=""
while [[ "${1:-}" == --* ]]; do
    case "$1" in
    --again) again=1 ;;
    --test)
        only=${2:?--test needs a stage}
        shift
        ;;
    *)
        echo "check-stages: $1? See the top of $0" >&2
        exit 2
        ;;
    esac
    shift
done
stages=("$@")
[ ${#stages[@]} -gt 0 ] || { echo "check-stages: which stages?" >&2; exit 2; }
for s in "${stages[@]}" $only; do
    [ -f "$s/Cargo.toml" ] || { echo "check-stages: there's no stage $s" >&2; exit 2; }
done

fail() { echo "check-stages: $*" >&2; exit 1; }

# The framework's crates that a stage, or the haplak command, is built from.
crates=$({
    cargo tree --workspace -e normal,build,dev --prefix none
    cargo tree --manifest-path "$root/Cargo.toml" -p haplak-cli -e normal,build --prefix none
} | sed -n 's|.*(\(/[^)]*\)).*|\1|p' | grep -v "^$PWD/" | sort -u)
[ -n "$crates" ] || fail "cargo tree names none of the framework's crates"
toolchain=$(rustc -Vv && cargo clippy -V)

# fingerprint STAGE: a hash of everything the stage is built from, as it is now. (A crate's
# own tests/ aren't part of what a stage is built from. A file deleted but still in Git's
# index is left out.)
fingerprint() {
    {
        echo "$toolchain"
        # shellcheck disable=SC2086
        git ls-files -z --cached --others --exclude-standard -- "$1" Cargo.toml Cargo.lock \
            .cargo "$root/Cargo.toml" "$root/Cargo.lock" "$root/clippy.toml" \
            ../tools/check-stages.sh $crates |
            grep -zvE '^(\.\./)+haplak[^/]*/tests/' | sort -zu |
            while IFS= read -r -d '' f; do [ ! -f "$f" ] || printf '%s\0' "$f"; done |
            xargs -0 sha256sum
    } | sha256sum | cut -d' ' -f1
}
# unchanged STAGE KIND: whether it's as it was when it last passed KIND, "lint" or "all".
unchanged() {
    ((!again)) && [ -f "$passed/$1.$2" ] &&
        [ "$(cat "$passed/$1.$2")" = "${now[$1]}" ]
}
# record STAGE KIND: that it passed, unless its files changed meanwhile.
record() {
    if [ "$(fingerprint "$1")" = "${now[$1]}" ]; then
        mkdir -p "$passed"
        echo "${now[$1]}" >"$passed/$1.$2"
    else
        echo "$1: passed, but files changed meanwhile, so it will be checked again next time"
    fi
}

# run_tests STAGE: builds its tests, then runs its test programs, AT_ONCE at a time, each in
# the stage's directory (as `cargo test` does). Prints what a failed one printed. (One that
# exits with 0 but doesn't say how its tests went, stopped early: that's a failure too.)
run_tests() {
    local s=$1 out=$logs/$1 programs count
    mkdir "$out"
    programs=$(cargo test -q --no-run -p "shop-$s" --message-format=json-render-diagnostics |
        sed -n '/"profile":{[^}]*"test":true}/s/.*"executable":"\([^"]*\)".*/\1/p') ||
        fail "$s: its tests don't build"
    [ -n "$programs" ] || fail "$s: cargo built no test programs"
    count=$(wc -l <<<"$programs")
    if ! (cd "$s" && xargs -d '\n' -P "$AT_ONCE" -I '{}' bash -c '
        log=$2/$(basename "$1").txt
        "$1" --quiet >"$log" 2>&1 && grep -q "^test result: ok" "$log" ||
            { mv "$log" "$log.failed"; exit 1; }
    ' _ '{}' "$out" <<<"$programs"); then
        for f in "$out"/*.failed; do
            echo "--- $s: $(basename "$f" .txt.failed)"
            cat "$f"
        done >&2
        fail "$s: tests failed"
    fi
    cargo test -q --doc -p "shop-$s" >"$out/doc" 2>&1 ||
        { cat "$out/doc" >&2; fail "$s: its documentation's tests failed"; }
    echo "$s: $(cat "$out"/*.txt "$out/doc" |
        awk '/^test result/ { n += $4 } END { print n }') tests passed, in $count programs"
}

logs=$(mktemp -d)
trap 'rm -r "$logs"' EXIT
declare -A now
to_lint=() to_test=()
for s in "${stages[@]}"; do
    now[$s]=$(fingerprint "$s")
    if unchanged "$s" all; then
        echo "$s: unchanged since it passed on $(date -r "$passed/$s.all" +'%-d %B at %H:%M')"
        continue
    fi
    unchanged "$s" lint || to_lint+=("$s")
    [ -n "$only" ] && [ "$s" != "$only" ] || to_test+=("$s")
done

if [ ${#to_lint[@]} -gt 0 ]; then
    cargo clippy -q --all-targets "${to_lint[@]/#/-pshop-}" -- -D warnings
    cargo run -q --manifest-path "$root/haplak-cli/Cargo.toml" -- check-pure "${to_lint[@]}"
    for s in "${to_lint[@]}"; do
        record "$s" lint
        # Its build output isn't needed again, unless its tests are next.
        [[ " ${to_test[*]-} " == *" $s "* ]] || cargo clean -q -p "shop-$s"
    done
    echo "Clippy and check-pure passed: ${to_lint[*]}"
fi

# One stage at a time: every stage's binary is called shop, so two built together would write
# the same file. Each stage's own build output (its many test programs) is removed once it
# passes, keeping the shared dependencies: every stage's at once don't fit on the disk.
for s in ${to_test[@]+"${to_test[@]}"}; do
    run_tests "$s"
    for c in "$s"/check*.sh; do
        [ ! -x "$c" ] || "$c" || fail "$c failed"
    done
    record "$s" all
    cargo clean -q -p "shop-$s"
done
