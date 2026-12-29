#!/usr/bin/env bash
# QuePaxa demo: runs 5 local nodes for about 30 seconds while a client submits
# strings, killing and restarting nodes (including the current leader) and
# taking the cluster below quorum for a while.  Afterwards it checks that the
# on-disk logs agree.  The schedule mirrors fixed_schedule() in src/sim/mod.rs.
#
# Environment: SEED (default 1), BASE_PORT (default 7100: node I's peer port is
# BASE_PORT+I), CLIENT_BASE_PORT (default BASE_PORT+100: node I takes clients
# on 127.0.0.1 and ::1 at CLIENT_BASE_PORT+I), RUN (default demo-run),
# HEARTBEAT_MS (default: haplak-consensus's own, 10 s), ENCRYPT (1: the nodes encrypt
# their peer frames, which are otherwise signed with a random secret made for the run),
# ADAPTIVE_HEDGING (true or false; default: haplak-consensus's own, true: the hedge
# delay is 4 round trips, between 10 and 100 ms).
#
# Extensions (demo-dns.sh uses these):
#   HOOKS    a bash file sourced at start-up, which may redefine:
#              hook_config I        extra JSON fields for node I's config, starting with a comma
#              hook_after_action L  after the nodes start (L=start) and after each scheduled action (L=its time)
#              hook_converged       once the logs have converged, before the nodes are killed
#              hook_verify          during verification; a non-zero status fails the demo

set -u
cd "$(dirname "$0")"

SEED=${SEED:-1}
BASE_PORT=${BASE_PORT:-7100}
CLIENT_BASE_PORT=${CLIENT_BASE_PORT:-$((BASE_PORT + 100))}
RUN=${RUN:-demo-run}
HEARTBEAT_MS=${HEARTBEAT_MS:-}
ADAPTIVE_HEDGING=${ADAPTIVE_HEDGING:-}
ENCRYPT=${ENCRYPT:-}
N=5
CLIENT_START_MS=500
CLIENT_STOP_MS=28000
END_MS=30000
SUBMIT_EVERY_MS=100
BIG_EVERY=10
RANDOM=$SEED

hook_config() { :; }
hook_after_action() { :; }
hook_converged() { :; }
hook_verify() { :; }
if [ -n "${HOOKS:-}" ]; then
    # shellcheck source=/dev/null
    source "$HOOKS" || exit 1
fi

echo "building..."
cargo build --release -q -p haplak-consensus || exit 1
BIN="${CARGO_TARGET_DIR:-$(cd .. && pwd)/target}/release/haplak-consensus"

rm -rf "$RUN"
mkdir -p "$RUN/submits"

# ---- config files --------------------------------------------------------
(umask 077 && head -c 32 /dev/urandom | base64 >"$RUN/secret") || exit 1
security=$',\n  "secret_file": "'"$RUN/secret"$'"'
if [ "$ENCRYPT" = 1 ]; then security+=$',\n  "encrypt": true'; fi
peers=""
for ((i = 0; i < N; i++)); do
    peers+="    {\"id\": $i, \"addr\": \"127.0.0.1:$((BASE_PORT + i))\"}"
    ((i < N - 1)) && peers+=","
    peers+=$'\n'
done
for ((i = 0; i < N; i++)); do
    cat >"$RUN/n$i.json" <<EOF
{
  "id": $i,
  "cluster": "demo",
  "client_port": $((CLIENT_BASE_PORT + i)),
  "data_dir": "$RUN/data/n$i",
  "seed": $SEED,
  "peers": [
$peers  ],
  "timing": { "hedge_delay_ms": 100${HEARTBEAT_MS:+, \"heartbeat_ms\": $HEARTBEAT_MS}${ADAPTIVE_HEDGING:+, \"adaptive_hedging\": $ADAPTIVE_HEDGING} }$security$(hook_config $i)
}
EOF
done

# ---- helpers ---------------------------------------------------------------
T0=$((${EPOCHREALTIME/./} / 1000))
now_ms() { echo $((${EPOCHREALTIME/./} / 1000 - T0)); }
say() { local t=$(now_ms); printf '%3d.%03ds  %s\n' $((t / 1000)) $((t % 1000)) "$*" | tee -a "$RUN/timeline.txt"; }

declare -a PID
alive() { [ -n "${PID[$1]:-}" ]; }
live_nodes() { for ((i = 0; i < N; i++)); do alive $i && printf '%s ' $i; done; }
report_live() {
    local live=($(live_nodes))
    if ((${#live[@]} > N / 2)); then say "live: ${live[*]} (quorum)"; else say "live: ${live[*]} (BELOW QUORUM)"; fi
}
# Node I's log lines, from its segments in order (log/<first slot>.jsonl).
log_lines() {
    local d="$RUN/data/n$1/log" f
    [ -d "$d" ] || return 0
    for f in $(ls "$d" | sort -n); do cat "$d/$f"; done
}
start() {
    "$BIN" node --config "$RUN/n$1.json" >>"$RUN/n$1.out" 2>&1 &
    PID[$1]=$!
    local len=0
    len=$(log_lines "$1" | wc -l)
    say "start n$1 (log $len entries)"
}
kill_node() {
    alive "$1" || return
    kill -9 "${PID[$1]}" 2>/dev/null
    wait "${PID[$1]}" 2>/dev/null
    PID[$1]=""
    say "kill n$1"
}
log_len() { log_lines "$1" | wc -l; }
leader() {
    # The leader of the next slot is the proposer ("by") of the last decided entry.
    local best=0 bestlen=-1
    for i in $(live_nodes); do
        local l=$(log_len $i)
        ((l > bestlen)) && best=$i && bestlen=$l
    done
    local by=$(log_lines "$best" | tail -n1 | sed -n 's/.*"by":\([0-9]*\).*/\1/p')
    echo "${by:-0}"
}

# ---- fault schedule (as in src/sim/mod.rs) ----------------------------------
action() {
    case $1 in
    2000) kill_node 0 ;;                 # the initial leader dies
    3500) start 0 ;;
    5000) kill_node 1; kill_node 2 ;;    # 3 of 5 left: exactly a quorum
    6500) kill_node 3 ;;                 # 2 of 5 left: below quorum
    9000) start 1 ;;                     # quorum restored
    10000) start 2; start 3 ;;
    11500) local l=$(leader); say "leader is n$l"; kill_node "$l" ;;
    13000) for ((i = 0; i < N; i++)); do alive $i || start $i; done ;;
    *) return ;;
    esac
    report_live
    hook_after_action "$1"
}
SCHEDULE=(2000 3500 5000 6500 9000 10000 11500 13000)

# ---- run ------------------------------------------------------------------
for ((i = 0; i < N; i++)); do start $i; done
report_live
hook_after_action start

declare -a SUBPIDS
next_action=0
next_submit=$CLIENT_START_MS
k=0
while (($(now_ms) < END_MS)); do
    t=$(now_ms)
    while ((next_action < ${#SCHEDULE[@]} && t >= SCHEDULE[next_action])); do
        action "${SCHEDULE[next_action]}"
        ((next_action++))
    done
    if ((t >= next_submit && next_submit < CLIENT_STOP_MS)); then
        live=($(live_nodes))
        if ((${#live[@]} > 0)); then
            target=${live[RANDOM % ${#live[@]}]}
            if ((k % BIG_EVERY == BIG_EVERY - 1)); then
                text="big-$k-$(printf 'x%.0s' {1..1500})"   # over udp_limit (1232 bytes): forces TCP
            else
                text="cmd-$k"
            fi
            (
                printf '%s\n' "$text" >"$RUN/submits/$k"
                t_submit=${EPOCHREALTIME/./}
                "$BIN" submit --to "127.0.0.1:$((CLIENT_BASE_PORT + target))" --timeout-ms 5000 "$text" >>"$RUN/submits/$k" 2>&1
                # How long the client waited (as the simulator measures acks).
                printf 'elapsed_us %d\n' $((${EPOCHREALTIME/./} - t_submit)) >>"$RUN/submits/$k"
            ) &
            SUBPIDS+=($!)
            ((k++))
        fi
        ((next_submit += SUBMIT_EVERY_MS))
    fi
    sleep 0.01
done

say "scenario over: waiting for clients and for the logs to converge"
deadline=$(($(now_ms) + 6000))
while (($(now_ms) < deadline)); do
    busy=0
    for p in "${SUBPIDS[@]}"; do kill -0 "$p" 2>/dev/null && busy=1 && break; done
    lens=$(for ((i = 0; i < N; i++)); do log_len $i; done | sort -u | wc -l)
    ((busy == 0 && lens == 1)) && break
    sleep 0.1
done
hook_converged
for ((i = 0; i < N; i++)); do kill_node $i; done

# ---- verification -----------------------------------------------------------
echo
echo "=== results ($RUN) ==="
longest=""
maxlen=-1
lens=()
for ((i = 0; i < N; i++)); do
    log_lines $i >"$RUN/n$i.log"
    l=$(log_len $i)
    lens+=("$l")
    ((l > maxlen)) && maxlen=$l && longest="$RUN/n$i.log"
done

ok=1
for ((i = 0; i < N; i++)); do
    f="$RUN/n$i.log"
    l=$(log_len $i)
    if ! cmp -s <(head -n "$l" "$f") <(head -n "$l" "$longest"); then
        echo "INCONSISTENT: n$i is not a prefix of the longest log"
        ok=0
    fi
done
[ "$(log_len 0)" = "$maxlen" ] && converged=1 || converged=0
for ((i = 1; i < N; i++)); do [ "$(log_len $i)" = "$maxlen" ] || converged=0; done

# Every command applied at most once.  A slot holds a batch of commands, and
# a command can be decided into two slots (it is then applied once, and the
# later copy is flagged in the line's "dup" array), so list the applied ids.
applied_ids() {
    awk '{
        n = 0; s = $0
        while (match(s, /"id":\{[^}]*\}/)) { n++; id[n] = substr(s, RSTART, RLENGTH); s = substr(s, RSTART + RLENGTH) }
        split("", flag)
        if (match($0, /"dup":\[[^]]*\]/)) split(substr($0, RSTART + 7, RLENGTH - 8), flag, ",")
        for (k = 1; k <= n; k++) if (flag[k] != "true") print id[k]
    }' "$1"
}
dups=$(applied_ids "$longest" | sort | uniq -d | wc -l)
if ((dups > 0)); then
    echo "DUPLICATES: $dups commands were applied more than once"
    ok=0
fi

committed=0 missing=0 timed_out=0 failed=0 ack_us=()
for f in "$RUN"/submits/*; do
    line=$(sed -n 2p "$f")
    if [[ $line =~ ^committed\ slot\ ([0-9]+)\ id\ ([0-9]+)\.([0-9]+)\.([0-9]+)$ ]]; then
        ((committed++))
        ack_us+=("$(sed -n 's/^elapsed_us //p' "$f")")
        slot=${BASH_REMATCH[1]}
        want="\"id\":{\"node\":${BASH_REMATCH[2]},\"inc\":${BASH_REMATCH[3]},\"seq\":${BASH_REMATCH[4]}}"
        if ! sed -n "$((slot + 1))p" "$longest" | grep -qF "$want"; then
            echo "MISSING: acknowledged $(head -c 20 <<<"$(head -n1 "$f")") not at slot $slot"
            ((missing++))
            ok=0
        fi
    elif [[ $line == *"timed out"* ]]; then
        ((timed_out++))
    else
        ((failed++))
    fi
done

# Every command applied, the large ones among them, and the later copies of
# a repeated command (flagged in the line's "dup" array, and not applied).
applied_large() {
    awk '{
        n = 0; s = $0
        while (match(s, /"id":\{[^}]*\}(,"key":"[^"]*")?,"text":"/)) { n++; s = substr(s, RSTART + RLENGTH); big[n] = (substr(s, 1, 4) == "big-") }
        split("", flag)
        if (match($0, /"dup":\[[^]]*\]/)) split(substr($0, RSTART + 7, RLENGTH - 8), flag, ",")
        for (k = 1; k <= n; k++) if (flag[k] != "true" && big[k]) c++
    } END { print c + 0 }' "$1"
}
superseded=$(grep -o '"dup":\[[^]]*\]' "$longest" | grep -o true | wc -l)

# The totals the simulator prints too (demo-sim.sh), with the same labels, in
# the same order.
row() { printf '%-21s%s\n' "$1:" "$2"; }
row "log lengths" "[$(IFS=,; echo "${lens[*]}" | sed 's/,/, /g')]"
row "submissions" "$k ($committed acknowledged, $timed_out timed out, $failed failed)"
if ((committed > 0)); then
    row "ack latency" "$(printf '%s\n' "${ack_us[@]}" | awk '{ t += $1; if ($1 > m) m = $1 } END { printf "mean %.1f ms, max %d ms", t / NR / 1000, m / 1000 }')"
fi
row "decisions" "$(cat "$RUN"/n*.out | grep -c 'fast path') fast path, $(cat "$RUN"/n*.out | grep -c 'slow path') slow path, $(cat "$RUN"/n*.out | grep -c '(hedging') hedged proposals"
row "commands" "$(applied_ids "$longest" | wc -l) applied in $maxlen slots, $(applied_large "$longest") of them large (over 1232 bytes), $superseded repeats superseded"
row "empty slots" "$(grep -c '"cmds":\[\]' "$longest") of $maxlen (gap fills, no commands)"
if ((converged)); then row "converged" "yes, all logs identical"; else row "converged" "no (logs differ in length; still consistent prefixes)"; fi
# The demo's own.
hook_verify || ok=0
if ((ok)); then
    row "node output" "$RUN/n*.out, timeline: $RUN/timeline.txt"
    row "safety" "OK (logs prefix-consistent, no duplicates, every acknowledged string present)"
    exit 0
else
    row "safety" "FAILED"
    exit 1
fi
