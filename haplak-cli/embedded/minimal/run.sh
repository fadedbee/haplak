#!/usr/bin/env bash
# Runs the app on this machine: as many nodes as dev.json says, each serving its pages on
# a port of its own (8080, 8081, ...).
#
#   ./run.sh [--fresh] [--release] [FLAGS]
#                   build, then serve every node until Ctrl-C; then stop them and, with
#                   more than one, check that their databases are identical. FLAGS
#                   override dev.json's settings (--nodes 3, --http-base 9000, ...)
#   ./run.sh stop N     while it serves: stop node N
#   ./run.sh start N    start node N again
#   ./run.sh kill N     kill node N at once, as a crash would: it tells nobody it's going
#   ./run.sh status     each node's state, and the last change it applied
#   ./run.sh open N     open node N's page in the browser
#
# Those five can also be typed, without ./run.sh, in the terminal where it serves. The up
# arrow brings back earlier ones.
#
# The nodes' configs, secrets, data and logs are in .haplak/dev/ (or $HAPLAK_DEV), kept
# between runs so what the app stored is still there. --fresh deletes them first, but for the
# app's secret, so that pages already open in a browser can reconnect.

set -u
cd "$(dirname "$0")"
APP=haplak-starter-minimal
DEV=${HAPLAK_DEV:-.haplak/dev}

die() { echo "run.sh: $*" >&2; exit 1; }
# The nodes, from their configs: 0 1 2 ...
nodes() { for c in "$DEV"/n*.json; do [ -e "$c" ] && basename "$c" .json | tr -d n; done | sort -n; }
pid_of() { cat "$DEV/n$1.pid" 2>/dev/null; }
running() { local pid; pid=$(pid_of "$1") && kill -0 "$pid" 2>/dev/null; }
# The binary, as the last build left it.
bin() { cat "$DEV/bin" 2>/dev/null || die "no build yet: run ./run.sh first"; }

start() {
    [ -e "$DEV/n$1.json" ] || die "there is no node $1"
    running "$1" && die "node $1 is already running"
    "$(bin)" --config "$DEV/n$1.json" >>"$DEV/n$1.log" 2>&1 &
    echo $! >"$DEV/n$1.pid"
    disown $! # or bash prints a line of its own when the node is killed
}

stop() {
    local pid
    running "$1" || { echo "node $1 is not running"; return; }
    pid=$(pid_of "$1")
    kill -TERM "$pid"
    while kill -0 "$pid" 2>/dev/null; do sleep 0.1; done
    rm -f "$DEV/n$1.pid"
}

# Kills node N where it stands, so it can't tell its pages or the other nodes that it's going.
# (Not called `kill`: the script uses bash's own.)
crash() {
    local pid
    running "$1" || { echo "node $1 is not running"; return; }
    pid=$(pid_of "$1")
    kill -KILL "$pid"
    while kill -0 "$pid" 2>/dev/null; do sleep 0.1; done
    rm -f "$DEV/n$1.pid"
    echo "node $1 killed"
}

# One command (stop N, start N, kill N, status or open N), given to ./run.sh or typed while it
# serves.
act() {
    case "${1:-}" in
    stop | start)
        [ $# = 2 ] || die "usage: $1 N"
        "$1" "$2"
        ;;
    kill)
        [ $# = 2 ] || die "usage: kill N"
        crash "$2"
        ;;
    status)
        for i in $(nodes); do
            if running "$i"; then "$(bin)" status --config "$DEV/n$i.json"; else echo "n$i: stopped"; fi
        done
        ;;
    open)
        [ $# = 2 ] || die "usage: open N"
        url="http://$(sed -n 's/^  "http": "\(.*\)",*$/\1/p' "$DEV/n$2.json")/"
        if command -v xdg-open >/dev/null; then xdg-open "$url"; elif command -v open >/dev/null; then open "$url"; else echo "$url"; fi
        ;;
    "") ;;
    *) die "$1? The commands are stop N, start N, kill N, status and open N" ;;
    esac
}

case "${1:-}" in
stop | start | kill | status | open)
    act "$@"
    exit
    ;;
esac

# Serving: the options, then the build. (An empty list is written ${flags[@]+..}, as the bash of
# macOS, 3.2, takes it for an unset variable.)
fresh=0
cargo_flags=()
flags=()
for arg in "$@"; do
    case "$arg" in
    --fresh) fresh=1 ;;
    --release) cargo_flags+=(--release) ;;
    *) flags+=("$arg") ;;
    esac
done
for i in $(nodes); do running "$i" && die "node $i is already running (./run.sh stop $i)"; done

echo "building $APP..."
# Cargo reports each binary it built as JSON, which says where it is.
built=$(cargo build ${cargo_flags[@]+"${cargo_flags[@]}"} --bin "$APP" --message-format=json-render-diagnostics) || exit 1
binary=$(sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' <<<"$built" | tail -1)
[ -n "$binary" ] || die "cargo built no $APP binary"

# --fresh keeps the app's secret, so that pages already open can reconnect. (For a new secret,
# delete the whole directory.)
((fresh)) && [ -d "$DEV" ] && find "$DEV" -mindepth 1 -maxdepth 1 ! -name secret -exec rm -rf {} +
"$binary" cluster-config --dir "$DEV" ${flags[@]+"${flags[@]}"} | sed 's/^/run.sh: /' || exit 1
[ "${PIPESTATUS[0]}" = 0 ] || exit 1
echo "$binary" >"$DEV/bin"

# Each node's output goes to its log; the logs are shown here, each line after its node's
# name (in a colour of its own, on a terminal), including from nodes started elsewhere.
tails=()
for i in $(nodes); do
    : >"$DEV/n$i.log"
    colour="" plain=""
    [ -t 1 ] && colour=$(printf '\033[3%dm' $((i % 6 + 1))) plain=$(printf '\033[0m')
    tail -n +1 -F "$DEV/n$i.log" 2>/dev/null | while IFS= read -r line; do
        # A node starts its own lines "n0: ", which the prefix says already.
        printf '%sn%s |%s %s\n' "$colour" "$i" "$plain" "${line#"n$i: "}"
    done &
    tails+=($!)
    start "$i"
done

finish() {
    trap '' INT TERM
    echo
    for i in $(nodes); do stop "$i"; done
    sleep 0.3 # the last lines of the logs
    kill "${tails[@]}" 2>/dev/null
    # With more than one node, check that their databases are identical.
    configs=()
    for i in $(nodes); do configs+=(--config "$DEV/n$i.json"); done
    ((${#configs[@]} > 2)) && "$binary" verify "${configs[@]}"
    exit 0
}
trap finish INT TERM
echo "run.sh: serving until Ctrl-C; type stop N, start N, kill N, status or open N"
# Each typed command runs in a subshell, so a mistake in one doesn't end the serving.
if [ -t 0 ]; then
    while read -e -r line; do # -e: with readline, so the up arrow works
        read -r -a words <<<"$line"
        ((${#words[@]})) || continue
        history -s -- "$line"
        (act "${words[@]}")
    done
fi
wait
