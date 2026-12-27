#!/usr/bin/env bash
# The whole shop, as its customers and admins use it, on three real nodes:
# run.sh starts a fresh cluster (in .haplak/check, on ports of its own), and
# this script drives it with curl, checking each answer. Then it stops a node,
# changes things without it, starts it again, and checks that it caught up;
# discontinues a product, and checks it has left the catalogue everywhere;
# and at the end, that every node's database is identical.
#
#   ./check.sh            exit status 0 if every check passed
#
# HTTP_BASE (default 18280) and BASE_PORT (default 17600) choose the ports.

set -u
cd "$(dirname "$0")"
HTTP_BASE=${HTTP_BASE:-18280}
BASE_PORT=${BASE_PORT:-17600}
export HAPLAK_DEV=.haplak/check
JARS=$HAPLAK_DEV-jars
failed=0

url() { echo "http://127.0.0.1:$((HTTP_BASE + $1))"; }
ok() { echo "ok:   $1"; }
fail() { echo "FAIL: $1"; failed=1; }
# expect NAME ACTUAL WANTED: whether ACTUAL contains WANTED.
expect() { if [[ "$2" == *"$3"* ]]; then ok "$1"; else fail "$1 (wanted '$3')"; fi; }

# A page's token against forgery, for a browser keeping its cookies in JAR.
token() { curl -s -b "$2" -c "$2" "$(url "$1")/" | sed -n 's/.*name="csrf-token" content="\([^"]*\)".*/\1/p' | head -1; }
# post NODE PATH JAR FIELD...: posts a form as that browser; prints where it
# was sent next.
post() {
    local node=$1 path=$2 jar=$3
    shift 3
    local args=(-s -o /dev/null -w '%{redirect_url}' -b "$jar" -c "$jar")
    args+=(--data-urlencode "_csrf_token=$(token "$node" "$jar")")
    for field in "$@"; do args+=(--data-urlencode "$field"); done
    curl "${args[@]}" "$(url "$node")$path"
}
# live NODE JAR TEST [NAME=VALUE...]: runs TEST, one of tests/real_cluster.rs,
# on that node as that browser, since curl can't drive a live page; prints
# what it prints.
live() {
    local node=$1 jar=$2 test=$3
    shift 3
    env CHECK_ADDR="127.0.0.1:$((HTTP_BASE + node))" \
        CHECK_SESSION="session=$(awk '$6 == "session" { print $7 }' "$jar")" \
        "$@" cargo test -q --test real_cluster -- --ignored --exact \
        --nocapture "$test" 2>/dev/null
}
# check_out NODE JAR: checks out on the live checkout page, as that browser;
# prints the order's path.
check_out() { live "$1" "$2" place_an_order | sed -n 's/^placed //p'; }
# gone NODE CODE: "gone" once that node's page for the product says it's no
# longer sold (waiting up to 5 s), and its sitemap leaves the product out.
gone() {
    for _ in $(seq 25); do
        [[ "$(get "$1" "/products/$2")" == *"No longer sold"* ]] && break
        sleep 0.2
    done
    [[ "$(get "$1" "/products/$2")" == *"No longer sold"* ]] &&
        [[ "$(get "$1" /sitemap.xml)" != *"/products/$2<"* ]] && echo gone
}
# get NODE PATH [JAR]: a page, as that browser.
get() { curl -s -b "${3:-/dev/null}" "$(url "$1")$2"; }
serving() {
    for _ in $(seq 600); do curl -fs -o /dev/null "$(url "$1")/up" && return; sleep 0.2; done
    fail "node $1 serves"
}

# ANCHOR: start
rm -rf "$JARS" && mkdir -p "$JARS"
./run.sh --fresh --nodes 3 --http-base "$HTTP_BASE" \
    --base-port "$BASE_PORT" >"$JARS/run.out" 2>&1 &
cluster=$!
for i in 0 1 2; do serving $i; done
# ANCHOR_END: start

# ANCHOR: visit
ann="$JARS/ann" bob="$JARS/bob"
expect "the home page on every node" \
    "$(get 0 /)$(get 1 /)$(get 2 /)" "Served by node2"
expect "ann registers on node 0" "$(post 0 /register "$ann" username=ann \
    'password=correct horse' 'confirm=correct horse')" "/"
expect "and is logged in on node 1" "$(get 1 / "$ann")" "Logged in as ann"
expect "ann puts a towel in her basket on node 1" \
    "$(post 1 /basket/add "$ann" product=8)" "/basket"
expect "her basket, on node 2" \
    "$(get 2 /basket "$ann")" "1 × Linen tea towel"
order=$(check_out 2 "$ann")
expect "ann checks out on node 2" "$order" "/orders/"
expect "her order" "$(get 2 "$order" "$ann")" "Thank you for your order"
expect "the API counts the towel sold" \
    "$(get 0 /api/products/8)" '"available":19'
sleep 2
sent=$(grep -h 'to ann@example.com' "$HAPLAK_DEV"/n*.log | wc -l)
expect "one node sent her confirmation" "$(echo $sent)" "1"
# ANCHOR_END: visit

# ANCHOR: outage
./run.sh stop 1 >/dev/null
expect "with node 1 down, bob registers on node 0" \
    "$(post 0 /register "$bob" username=bob \
        'password=correct horse' 'confirm=correct horse')" "/"
expect "and takes a towel on node 2" \
    "$(post 2 /basket/add "$bob" product=8)" "/basket"
./run.sh start 1 >/dev/null
serving 1
# Ann bought one of the twenty towels, and Bob's basket holds another.
expect "node 1 caught up" "$(get 1 /products/8)" "18 in stock"
# ANCHOR_END: outage

# ANCHOR: discontinue
book=6 # "Baking at Home": one on the shelf, and in no basket
expect "the sitemap lists the book" \
    "$(get 1 /sitemap.xml)" "/products/$book<"
# The first user, admin: the node that made it logged its password.
admin="$JARS/admin"
password=$(sed -n 's/.*first user, admin, with password \([^ ]*\).*/\1/p' \
    "$HAPLAK_DEV"/n*.log | head -1)
expect "the admin logs in on node 0" \
    "$(post 0 /login "$admin" username=admin "password=$password")" "/"
expect "and discontinues it" \
    "$(live 0 "$admin" discontinue_a_product CHECK_PRODUCT=$book \
        "CHECK_PASSWORD=$password")" "discontinued $book"
for i in 0 1 2; do
    expect "it has left the catalogue on node $i" "$(gone $i $book)" "gone"
done
# ANCHOR_END: discontinue

# ANCHOR: finish
kill -TERM "$cluster"
wait "$cluster"
expect "every node's database is the same" "$(cat "$JARS/run.out")" \
    "agree: all 3 databases"
# ANCHOR_END: finish
((failed)) && echo "check.sh: some checks FAILED (see $JARS/run.out)" || echo "check.sh: all good"
exit $failed
