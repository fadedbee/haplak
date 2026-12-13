#!/usr/bin/env bash
# haplak-db demo: three nodes (examples/demo_node.rs), each a haplak-consensus node with a
# haplak-db database of bank accounts and writers making random transfers. Nodes are
# killed with SIGKILL and restarted, once taking the cluster below quorum. When the writing
# stops, the script waits for every node to catch up, stops them cleanly, and checks that:
#   - `haplak-db verify` finds every database at the same slot with identical contents;
#   - every node reports the same total balance, the total the accounts opened with
#     (a transfer moves money, it never makes or loses any).
#
# Environment: BASE_PORT (default 7300: node I's peer port is BASE_PORT+I), RUN (default
# demo-run), WRITE_MS (default 20000: how long the writers run), WRITERS (default 4 per
# node).

set -u
cd "$(dirname "$0")"

BASE_PORT=${BASE_PORT:-7300}
RUN=${RUN:-demo-run}
WRITE_MS=${WRITE_MS:-20000}
WRITERS=${WRITERS:-4}
N=3
ACCOUNTS=20
OPENING=1000

echo "building..."
cargo build --release -q -p haplak-db --example demo_node --bin haplak-db || exit 1
TARGET="${CARGO_TARGET_DIR:-$(cd .. && pwd)/target}/release"
NODE_BIN="$TARGET/examples/demo_node"
VERIFY_BIN="$TARGET/haplak-db"

rm -rf "$RUN"
mkdir -p "$RUN"

T0=$((${EPOCHREALTIME/./} / 1000))
now_ms() { echo $((${EPOCHREALTIME/./} / 1000 - T0)); }
say() { local t=$(now_ms); printf '%3d.%03ds  %s\n' $((t / 1000)) $((t % 1000)) "$*" | tee -a "$RUN/timeline.txt"; }

peers=""
for ((i = 0; i < N; i++)); do
    peers+="    {\"id\": $i, \"addr\": \"127.0.0.1:$((BASE_PORT + i))\"}"
    ((i < N - 1)) && peers+=","
    peers+=$'\n'
done
for ((i = 0; i < N; i++)); do
    cat >"$RUN/n$i.json" <<EOF
{
  "node": {
    "id": $i,
    "cluster": "haplak-db-demo",
    "data_dir": "$RUN/n$i",
    "quiet": true,
    "peers": [
$peers    ]
  },
  "db": { "path": "$RUN/n$i.redb", "write_timeout_ms": 3000 },
  "writers": $WRITERS,
  "accounts": $ACCOUNTS,
  "opening_balance": $OPENING,
  "write_until_ms": $((T0 + WRITE_MS)),
  "status_file": "$RUN/n$i.status",
  "stop_file": "$RUN/stop"
}
EOF
done

declare -a PID
alive() { [ -n "${PID[$1]:-}" ]; }
start() {
    "$NODE_BIN" --config "$RUN/n$1.json" >>"$RUN/n$1.out" 2>&1 &
    PID[$1]=$!
    say "start n$1"
}
kill_node() {
    alive "$1" || return
    kill -9 "${PID[$1]}" 2>/dev/null
    wait "${PID[$1]}" 2>/dev/null
    PID[$1]=""
    say "kill -9 n$1"
}
report_live() {
    local live=()
    for ((i = 0; i < N; i++)); do alive $i && live+=($i); done
    if ((${#live[@]} > N / 2)); then say "live: ${live[*]} (quorum)"; else say "live: ${live[*]} (BELOW QUORUM)"; fi
}

# ---- fault schedule (ms after the start) -----------------------------------
action() {
    case $1 in
    4000) kill_node 0 ;;
    6000) start 0 ;;
    9000) kill_node 1; kill_node 2 ;;   # 1 of 3 left: below quorum, nothing commits
    11500) start 1 ;;                   # quorum again
    12500) start 2 ;;
    15000) kill_node 2 ;;
    15100) start 2 ;;                   # a quick restart
    *) return ;;
    esac
    report_live
}
SCHEDULE=(4000 6000 9000 11500 12500 15000 15100)

for ((i = 0; i < N; i++)); do start $i; done
report_live
next=0
while (($(now_ms) < WRITE_MS)); do
    while ((next < ${#SCHEDULE[@]} && $(now_ms) >= SCHEDULE[next])); do
        action "${SCHEDULE[next]}"
        ((next++))
    done
    sleep 0.01
done

say "writing over: waiting for every node to catch up"
deadline=$(($(now_ms) + 20000))
converged=0
while (($(now_ms) < deadline)); do
    statuses=$(for ((i = 0; i < N; i++)); do cat "$RUN/n$i.status" 2>/dev/null || echo "? ?"; echo; done | sed '/^$/d')
    # Every node has applied as far as the longest log any of them knows.
    if [ "$(echo "$statuses" | awk '{print $1}' | sort -u | wc -l)" = 1 ] &&
        [ "$(echo "$statuses" | awk '{ if ($1 != $2) bad = 1 } END { print bad + 0 }')" = 0 ]; then
        converged=1
        break
    fi
    sleep 0.2
done
say "stopping every node cleanly"
touch "$RUN/stop"
for ((i = 0; i < N; i++)); do alive $i && wait "${PID[$i]}"; done

echo
echo "=== results ($RUN) ==="
ok=1
((converged)) || { echo "NOT CONVERGED within 20 s"; ok=0; }
for ((i = 0; i < N; i++)); do grep -h "transfers committed" "$RUN/n$i.out" | tail -1; done
totals=$(for ((i = 0; i < N; i++)); do grep -h "total balance" "$RUN/n$i.out" | tail -1 | sed 's/.*total balance //'; done | sort -u)
expected=$((ACCOUNTS * OPENING))
if [ "$totals" = "$expected" ]; then
    echo "balances:  every node's total is $expected, as opened"
else
    echo "BALANCES:  totals $totals, expected $expected"
    ok=0
fi
"$VERIFY_BIN" verify "$RUN"/n*.redb || ok=0
if ((ok)); then
    echo "safety:    OK (every database identical, no money made or lost)"
    echo "output:    $RUN/n*.out, timeline: $RUN/timeline.txt"
    exit 0
else
    echo "safety:    FAILED"
    exit 1
fi
