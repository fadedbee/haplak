#!/usr/bin/env bash
# DNS demo: runs demo.sh (5 nodes, the same clients, kills, restarts, a spell
# below quorum and the same log checks) with DNS configured on every node,
# and checks the DNS answers along the way:
#
#   * shortly after the nodes start and after every scheduled kill or restart,
#     in the background so that clients keep submitting;
#   * once more when the logs have converged, before the nodes are killed.
#
# Each round asks every live node, using dig over UDP and TCP and over IPv4
# and IPv6, for:
#
#   cluster.example.com A       the IPv4 addresses of exactly the live nodes
#   www.cluster.example.com AAAA  the IPv6 addresses of exactly the live nodes
#   nodeN.cluster.example.com A for every node, dead or alive: node N's address
#   leader.cluster.example.com A  CNAME nodeL plus its address, where L leads
#                               that node's first undecided slot (from its
#                               log); SERVFAIL if L is dead
#
# Answers follow each node's own view (a dead node drops out within alive_ms,
# a leader changes as slots are decided), so a check retries for up to 2 s.
# A check is skipped, not failed, if a node is killed or restarted while it
# runs.  Any failed check fails the demo.  Results: $RUN/dns/*.txt.
#
# Environment: as demo.sh (SEED, BASE_PORT, CLIENT_BASE_PORT, RUN, default
# demo-dns-run here), plus DNS_BASE_PORT (default BASE_PORT + 50) and DNS_IPV6
# (default 1: also listen on ::1 and query over IPv6).  HEARTBEAT_MS defaults
# to 100 here, not haplak-consensus's 10 s, and alive_ms is 500, so that a killed node
# drops out of the answers within CHECK_DELAY.  Needs haplak-consensus built with the
# dns feature (the default).

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    # Run directly: start demo.sh with this file as its hooks.
    set -u
    cd "$(dirname "$0")" || exit 1
    command -v dig >/dev/null || { echo "dig is needed (Debian: the bind9-dnsutils package)"; exit 1; }
    export HOOKS="$PWD/demo-dns.sh" RUN="${RUN:-demo-dns-run}" HEARTBEAT_MS="${HEARTBEAT_MS:-100}"
    exec ./demo.sh
fi

# ---- hooks, sourced by demo.sh -----------------------------------------------

DNS_BASE_PORT=${DNS_BASE_PORT:-$((BASE_PORT + 50))}
DNS_IPV6=${DNS_IPV6:-1}
ZONE=cluster.example.com
CHECK_DELAY=0.8   # after an action: more than alive_ms (500 ms) plus a heartbeat
RETRY_MS=2000
DNS_ROUNDS=()

# The served addresses come from the documentation ranges: they are only
# data in the answers (the nodes listen on 127.0.0.1 and ::1).
v4() { echo "192.0.2.$((10 + $1))"; }
v6() { echo "2001:db8::$((10 + $1))"; }

hook_config() {
    local i=$1 j addrs="" listen="\"127.0.0.1:$((DNS_BASE_PORT + i))\""
    ((DNS_IPV6)) && listen+=", \"[::1]:$((DNS_BASE_PORT + i))\""
    for ((j = 0; j < N; j++)); do
        addrs+="${addrs:+, }{\"id\": $j, \"ip\": \"$(v4 $j)\"}, {\"id\": $j, \"ip\": \"$(v6 $j)\"}"
    done
    printf ',\n  "dns": {\n    "zone": "%s",\n    "listen": [%s],\n    "addrs": [%s],\n    "alive_ms": 500\n  }' "$ZONE" "$listen" "$addrs"
}

hook_after_action() {
    mkdir -p "$RUN/dns"
    # (live_nodes fails when the last node is dead, so its status is not used.)
    live_nodes >"$RUN/dns/live.tmp"
    mv "$RUN/dns/live.tmp" "$RUN/dns/live"
    (sleep "$CHECK_DELAY"; dns_round "$1") &
    DNS_ROUNDS+=($!)
}

hook_converged() {
    for p in "${DNS_ROUNDS[@]}"; do wait "$p" 2>/dev/null; done
    live_nodes >"$RUN/dns/live"
    dns_round final
}

hook_verify() {
    local pass fail skip rounds
    rounds=$(ls "$RUN"/dns/round-*.txt 2>/dev/null | wc -l)
    pass=$(cat "$RUN"/dns/round-*.txt 2>/dev/null | grep -c '^PASS')
    fail=$(cat "$RUN"/dns/round-*.txt 2>/dev/null | grep -c '^FAIL')
    skip=$(cat "$RUN"/dns/round-*.txt 2>/dev/null | grep -c '^SKIP')
    printf '%-21s%s\n' "dns checks:" "$rounds rounds, $pass passed, $fail failed, $skip skipped (a node was killed or restarted meanwhile)"
    if ((fail > 0)); then
        echo "DNS FAILURES:"
        grep -h '^FAIL' "$RUN"/dns/round-*.txt | sed 's/^/  /'
        return 1
    fi
    ((pass > 0))
}

# ask SERVER PORT NAME TYPE [dig options]: "STATUS TYPE DATA TYPE DATA ...",
# the answer's records sorted.
ask() {
    local out status rrs
    out=$(dig @"$1" -p "$2" "$3" "$4" +norec +time=1 +tries=1 +noall +comments +answer "${@:5}" 2>&1)
    status=$(sed -n 's/.*status: \([A-Z]*\).*/\1/p' <<<"$out")
    rrs=$(grep -v '^;' <<<"$out" | awk 'NF >= 5 { print $4 " " $5 }' | sort | paste -sd ' ')
    echo "${status:-NO-REPLY}${rrs:+ $rrs}"
}

# records TYPE ADDR-FUNCTION IDS...: what ask prints for those nodes' addresses.
records() {
    local type=$1 fn=$2 id
    shift 2
    for id in "$@"; do echo "$type $($fn "$id")"; done | sort | paste -sd ' '
}

# The leader of node I's first undecided slot: the proposer of slot len - 8.
expected_leader() {
    local len
    len=$(log_len "$1")
    if ((len < 8)); then echo 0; else log_lines "$1" | sed -n "$((len - 7))p" | sed -n 's/.*"by":\([0-9]*\).*/\1/p'; fi
}

# check DESC COMMAND...: runs COMMAND (which sets GOT and WANT and succeeds
# when they agree) until it succeeds, the live set changes, or RETRY_MS pass.
check() {
    local desc=$1 deadline=$(($(now_ms) + RETRY_MS))
    shift
    while :; do
        if "$@"; then
            echo "PASS $desc" >>"$OUT"
            return
        fi
        if [ "$(cat "$RUN/dns/live")" != "$SNAPSHOT" ]; then
            echo "SKIP $desc" >>"$OUT"
            return
        fi
        if (($(now_ms) >= deadline)); then
            echo "FAIL $desc: got \"$GOT\", wanted \"$WANT\"" >>"$OUT"
            say "DNS FAIL $desc: got \"$GOT\", wanted \"$WANT\""
            return
        fi
        sleep 0.1
    done
}

# The server addresses for node I: IPv4, and IPv6 if enabled (else IPv4).
srv4() { echo 127.0.0.1; }
srv6() { if ((DNS_IPV6)); then echo ::1; else echo 127.0.0.1; fi; }

check_zone() {      # node I: the zone's A records are the live nodes' IPv4 addresses
    GOT=$(ask "$(srv4)" $((DNS_BASE_PORT + $1)) "$ZONE" A)
    WANT="NOERROR $(records A v4 "${LIVE[@]}")"
    [ "$GOT" = "$WANT" ]
}

check_www() {       # node I, over IPv6: www's AAAA records are the live nodes' IPv6 addresses
    GOT=$(ask "$(srv6)" $((DNS_BASE_PORT + $1)) "www.$ZONE" AAAA)
    WANT="NOERROR $(records AAAA v6 "${LIVE[@]}")"
    [ "$GOT" = "$WANT" ]
}

check_node() {      # node I, over TCP: node J's name gives its address, dead or alive
    GOT=$(ask "$(srv4)" $((DNS_BASE_PORT + $1)) "node$2.$ZONE" A +tcp)
    WANT="NOERROR A $(v4 "$2")"
    [ "$GOT" = "$WANT" ]
}

check_leader() {    # node I, over IPv6 and TCP: the leader per its own log
    local before after leader
    before=$(log_len "$1")
    leader=$(expected_leader "$1")
    GOT=$(ask "$(srv6)" $((DNS_BASE_PORT + $1)) "leader.$ZONE" A +tcp)
    after=$(log_len "$1")
    if [[ " ${LIVE[*]} " == *" $leader "* ]]; then
        WANT="NOERROR A $(v4 "$leader") CNAME node$leader.$ZONE."
    else
        WANT="SERVFAIL"
    fi
    # The log moved on during the query: the answer may be for either length.
    ((before == after)) && [ "$GOT" = "$WANT" ]
}

dns_round() {
    local label=$1 i j t0
    SNAPSHOT=$(cat "$RUN/dns/live")
    read -r -a LIVE <<<"$SNAPSHOT"
    OUT="$RUN/dns/round-$(printf '%05d' "$(now_ms)")-$label.txt"
    : >"$OUT"
    t0=$(now_ms)
    for i in "${LIVE[@]}"; do
        check "after $label: n$i $ZONE A" check_zone "$i"
        check "after $label: n$i www.$ZONE AAAA" check_www "$i"
        for ((j = 0; j < N; j++)); do
            check "after $label: n$i node$j.$ZONE A" check_node "$i" "$j"
        done
        check "after $label: n$i leader.$ZONE" check_leader "$i"
    done
    local pass fail skip
    pass=$(grep -c '^PASS' "$OUT")
    fail=$(grep -c '^FAIL' "$OUT")
    skip=$(grep -c '^SKIP' "$OUT")
    say "dns check after $label (live: ${LIVE[*]}): $pass passed, $fail failed, $skip skipped in $(($(now_ms) - t0)) ms"
}
