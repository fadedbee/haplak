#!/usr/bin/env bash
# haplak-demo on three nodes on this machine: HTTP on ports 8080 to 8082. Register
# on one, log in on another: a session made on any node works on every node.
#
#   ./demo-app.sh           serve until Ctrl-C, then stop every node and compare databases
#   ./demo-app.sh --check   run the cross-node flow with curl, then stop and compare
#
# Compaction thresholds are tiny here (compact every 8 slots, keeping 4; the defaults are
# 100 000 and 10 000), so with --check a node stopped while the others write is sent a
# snapshot of a peer's database when it restarts.
#
# Environment: BASE_PORT (default 7400: node I's peer port is BASE_PORT+I), HTTP_BASE
# (default 8080), RUN (default demo-app-run), EXPORT_DB (with --check: `postgres` also loads
# the admin's export into a throwaway PostgreSQL 14 container, which needs Docker and psql).

set -u
cd "$(dirname "$0")"

CHECK=0
[ "${1:-}" = "--check" ] && CHECK=1
BASE_PORT=${BASE_PORT:-7400}
HTTP_BASE=${HTTP_BASE:-8080}
RUN=${RUN:-demo-app-run}
N=3

echo "building..."
cargo build --release -q -p haplak-demo -p haplak-db --bin haplak-demo --bin haplak-db || exit 1
TARGET="${CARGO_TARGET_DIR:-$(cd .. && pwd)/target}/release"

rm -rf "$RUN"
mkdir -p "$RUN"
(umask 077 && head -c 32 /dev/urandom | base64 >"$RUN/secret") || exit 1

peers=""
for ((i = 0; i < N; i++)); do
    peers+="      {\"id\": $i, \"addr\": \"127.0.0.1:$((BASE_PORT + i))\"}"
    ((i < N - 1)) && peers+=","
    peers+=$'\n'
done
for ((i = 0; i < N; i++)); do
    cat >"$RUN/n$i.json" <<EOF
{
  "node": {
    "id": $i,
    "cluster": "haplak-demo",
    "data_dir": "$RUN/n$i",
    "quiet": true,
    "compaction": { "keep_slots": 4, "keep_minutes": 0 },
    "peers": [
$peers    ]
  },
  "db": { "path": "$RUN/n$i.redb", "compact_every_slots": 8 },
  "http": "127.0.0.1:$((HTTP_BASE + i))",
  "mail": { "print_text": true },
  "secret_file": "$RUN/secret"
}
EOF
done

declare -a PID
start() {
    "$TARGET/haplak-demo" --config "$RUN/n$1.json" >>"$RUN/n$1.out" 2>&1 &
    PID[$1]=$!
}
for ((i = 0; i < N; i++)); do start $i; done
stop_all() {
    for ((i = 0; i < N; i++)); do kill -TERM "${PID[$i]}" 2>/dev/null; done
    for ((i = 0; i < N; i++)); do wait "${PID[$i]}" 2>/dev/null; done
}
trap 'stop_all; exit 130' INT

url() { echo "http://127.0.0.1:$((HTTP_BASE + $1))"; }
# Every node opens its database once a quorum is up; wait until each serves its pages.
serving() {
    for _ in $(seq 300); do
        curl -fs -o /dev/null "$(url $1)/login" && break
        sleep 0.1
    done
}
for ((i = 0; i < N; i++)); do serving $i; done

# The first user, an admin: one node registered them, and printed the password once.
admin_pw=""
for _ in $(seq 100); do
    admin_pw=$(sed -n 's/.*registered the first user, admin, with password \([0-9a-f]*\).*/\1/p' "$RUN"/n*.out | head -1)
    [ -n "$admin_pw" ] && break
    sleep 0.1
done
echo
if [ -n "$admin_pw" ]; then
    echo "admin: username admin, password $admin_pw (change it on the account page)"
else
    echo "admin: no node has reported registering the first user (see $RUN/n*.out)"
fi

ok=1
if ((CHECK)); then
    csrf() { curl -s "$(url $1)$2" | sed -n 's/.*name="csrf-token" content="\([^"]*\)".*/\1/p' | head -1; }
    # post NODE PATH JAR FIELDS...: posts with the jar's session (and keeps the reply's), and
    # prints the redirect's location.
    post() {
        local node=$1 path=$2 jar=$3
        shift 3
        local args=(-s -o /dev/null -w '%{redirect_url}' -b "$jar" -c "$jar" -X POST --data-urlencode "_csrf_token=$(csrf "$node" /login)")
        for f in "$@"; do args+=(--data-urlencode "$f"); done
        curl "${args[@]}" "$(url "$node")$path"
    }
    expect() {
        if [ "$2" = "$3" ]; then echo "ok:   $1"; else echo "FAIL: $1 (got '$2', expected '$3')"; ok=0; fi
    }
    expect "register ann on n0" "$(post 0 /register "$RUN/n0.jar" username=ann 'password=correct horse' 'confirm=correct horse')" "$(url 0)/"
    expect "log in as ann on n2 at once" "$(post 2 /login "$RUN/n2.jar" username=ann 'password=correct horse')" "$(url 2)/"
    page=$(curl -s -b "$RUN/n0.jar" "$(url 1)/")
    if grep -q "Welcome, ann." <<<"$page" && grep -q "Served by node 1" <<<"$page"; then
        echo "ok:   n0's session works on n1"
    else
        echo "FAIL: n0's session on n1"
        ok=0
    fi
    expect "a wrong password on n1" "$(post 1 /login "$RUN/n1.jar" username=ann 'password=wrong horse')" "$(url 1)/login?problem=wrong"
    expect "ann again on n1" "$(post 1 /register "$RUN/x.jar" username=ann 'password=another one' 'confirm=another one')" "$(url 1)/register?problem=taken"
    # where NODE JAR: where the account page sends that session (nowhere while it is good).
    where() { curl -s -o /dev/null -w '%{redirect_url}' -b "$2" "$(url "$1")/account"; }
    # eventually NODE JAR EXPECTED: as where, allowing the node a moment to apply a change.
    eventually() {
        local got
        for _ in $(seq 20); do
            got=$(where "$1" "$2")
            [ "$got" = "$3" ] && break
            sleep 0.1
        done
        echo "$got"
    }
    expect "ann's n2 session is good on n1" "$(where 1 "$RUN/n2.jar")" ""
    expect "ann changes her password on n2 with n0's session" \
        "$(post 2 /account/password "$RUN/n0.jar" 'current=correct horse' 'password=battery staple' 'confirm=battery staple')" "$(url 2)/account?done=password"
    expect "which ends her n2 session, on n1" "$(eventually 1 "$RUN/n2.jar" "$(url 1)/login")" "$(url 1)/login"
    expect "the old password fails on n1" "$(post 1 /login "$RUN/n1.jar" username=ann 'password=correct horse')" "$(url 1)/login?problem=wrong"
    expect "the new one works on n1" "$(post 1 /login "$RUN/n1.jar" username=ann 'password=battery staple')" "$(url 1)/"
    expect "ann logs out everywhere on n0" "$(post 0 /account/logout-everywhere "$RUN/n1.jar")" "$(url 0)/"
    expect "which ends n0's session too, on n2" "$(eventually 2 "$RUN/n0.jar" "$(url 2)/login")" "$(url 2)/login"

    # The first user: one node registered them, and printed the password (read above).
    expect "one node registered the first user" "$(grep -l "registered the first user" "$RUN"/n*.out | wc -l)" "1"
    expect "admin logs in on n1" "$(post 1 /login "$RUN/admin.jar" username=admin "password=$admin_pw")" "$(url 1)/"
    expect "admin closes registration on n1" "$(post 1 /users/signups "$RUN/admin.jar" open=false)" "$(url 1)/users?done=signups-closed"
    expect "so n2 refuses a registration" "$(post 2 /register "$RUN/zed.jar" username=zed 'password=correct horse' 'confirm=correct horse')" "$(url 2)/register?problem=closed"
    link=$(curl -s -b "$RUN/admin.jar" "$(url 0)/invite?make=1" | sed -n 's/.*id="invite-link">\([^<]*\)<.*/\1/p' | sed 's/&amp;/\&/g')
    token=$(sed 's/.*token=//' <<<"$link" | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
    expect "zed joins on n2 with admin's invitation from n0" "$(post 2 /join "$RUN/zed.jar" "token=$token" username=zed 'password=correct horse' 'confirm=correct horse')" "$(url 2)/"
    expect "the invitation works once" "$(post 1 /join "$RUN/x.jar" "token=$token" username=yan 'password=correct horse' 'confirm=correct horse' | sed 's/.*&//')" "problem=used"
    expect "admin opens registration again" "$(post 1 /users/signups "$RUN/admin.jar" open=true)" "$(url 1)/users?done=signups-opened"

    # Email: without a mail server, each node of a cluster on this machine writes the emails
    # it sends to its journal, whole.
    # mailed WHAT: the token of the last link to WHAT (confirm-email or reset) in any journal.
    mailed() {
        local line=""
        for _ in $(seq 50); do
            line=$(grep -h "^http.*/$1?token=" "$RUN"/n*.out | tail -1)
            [ -n "$line" ] && break
            sleep 0.1
        done
        sed 's/.*token=//' <<<"$line" | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))'
    }
    expect "ann logs in on n0" "$(post 0 /login "$RUN/ann.jar" username=ann 'password=battery staple')" "$(url 0)/"
    expect "ann gives her address on n0" "$(post 0 /account/email "$RUN/ann.jar" email=ann@example.com 'current=battery staple')" "$(url 0)/account?done=email-sent"
    expect "she confirms it on n1, with the emailed link" "$(post 1 /confirm-email "$RUN/x.jar" "token=$(mailed confirm-email)")" "$(url 1)/confirm-email?done=email-confirmed"
    expect "she asks for a reset by address on n2" "$(post 2 /forgot "$RUN/x.jar" who=ann@example.com)" "$(url 2)/forgot?done=sent"
    reset_token=$(mailed reset)
    expect "and chooses a new password on n0, which logs her in" "$(post 0 /reset "$RUN/ann2.jar" "token=$reset_token" 'password=new horse!' 'confirm=new horse!')" "$(url 0)/"
    expect "the link works once" "$(post 1 /reset "$RUN/x.jar" "token=$reset_token" 'password=other one' 'confirm=other one' | sed 's/.*&//')" "problem=link"
    expect "her new password works on n1" "$(post 1 /login "$RUN/ann3.jar" username=ann 'password=new horse!')" "$(url 1)/"
    expect "one email of each kind went, by one node" "$(grep -c '^n[0-9]: mail <' "$RUN"/n*.out | awk -F: '{s += $2} END {print s}')" "2"

    # Export: only an admin may download one, from any node.
    expect "ann can't download an export" "$(curl -s -o /dev/null -w '%{http_code}' -b "$RUN/ann3.jar" "$(url 2)/admin/export")" "403"
    curl -fs -b "$RUN/admin.jar" "$(url 2)/admin/export?format=postgres" -o "$RUN/export.sql"
    expect "admin downloads a PostgreSQL snapshot from n2" "$(head -c 30 "$RUN/export.sql")" "-- haplak-db export (postgres)"

    # Compaction: n2 stops while the others write on (registrations, as the rate limits
    # allow, and admin closing and opening them) until both have compacted their logs past
    # it; restarted, it catches up from a snapshot of a peer's database.
    kill -TERM "${PID[2]}" && wait "${PID[2]}" 2>/dev/null
    n2_slot=$("$TARGET/haplak-db" verify "$RUN/n2.redb" | sed -n 's/.*next slot \([0-9]*\),.*/\1/p')
    log_base() { python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["slot"])' "$RUN/n$1/base.json" 2>/dev/null || echo 0; }
    for k in $(seq 150); do
        (($(log_base 0) > n2_slot && $(log_base 1) > n2_slot)) && break
        case $((k % 3)) in
            0) post $((k % 2)) /register "$RUN/u$k.jar" "username=user$k" 'password=correct horse' 'confirm=correct horse' ;;
            1) post $((k % 2)) /users/signups "$RUN/admin.jar" open=false ;;
            2) post $((k % 2)) /users/signups "$RUN/admin.jar" open=true ;;
        esac >/dev/null
        sleep 0.1
    done
    expect "n0 and n1 compacted their logs past n2 (at slot $n2_slot)" "$(($(log_base 0) > n2_slot && $(log_base 1) > n2_slot))" "1"
    start 2
    serving 2
    expect "n2, restarted after the others compacted, catches up from a snapshot" "$(grep -c "^n2: caught up from a snapshot" "$RUN/n2.out")" "1"
    expect "and serves ann's sessions" "$(where 2 "$RUN/ann2.jar")" ""
    if [ "${EXPORT_DB:-}" = "postgres" ]; then
        port=$((HTTP_BASE + 100))
        cid=$(docker run -d --rm -e POSTGRES_PASSWORD=pw -p "127.0.0.1:$port:5432" postgres:14)
        pg="postgresql://postgres:pw@127.0.0.1:$port/postgres"
        for _ in $(seq 120); do psql "$pg" -c 'SELECT 1' >/dev/null 2>&1 && break; sleep 0.5; done
        psql "$pg" -q -f "$RUN/export.sql" >"$RUN/psql.out" 2>&1
        expect "the export loads into PostgreSQL, with every user" "$(psql "$pg" -At -c 'SELECT string_agg(username, $$,$$ ORDER BY username) FROM "user"')" "admin,ann,zed"
        docker rm -f --volumes "$cid" >/dev/null
    fi
else
    for ((i = 0; i < N; i++)); do echo "node $i: $(url $i)/"; done
    echo "Register on one node, then log in on another. Ctrl-C to stop."
    trap 'echo; echo "stopping..."' INT
    wait "${PID[0]}" 2>/dev/null
fi

stop_all
echo
"$TARGET/haplak-db" verify "$RUN"/n*.redb || ok=0
if ((CHECK)); then
    # Each stopped node's files export the same, byte for byte.
    for ((i = 0; i < N; i++)); do
        "$TARGET/haplak-demo" --config "$RUN/n$i.json" export --format json -o "$RUN/n$i.jsonl" 2>>"$RUN/n$i.out" || ok=0
    done
    expect "every node's export is the same" "$(cat "$RUN"/n*.jsonl | sort | uniq -c | awk '$1 != '$N'' | wc -l)" "0"
fi
if ((ok)); then echo "result: OK"; exit 0; else echo "result: FAILED (output in $RUN/n*.out)"; exit 1; fi
