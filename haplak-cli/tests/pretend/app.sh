#!/bin/sh
RELEASE=1
# A pretend app, as a package and as its program. The test changes these:
CHECK=0      # what check-upgrade answers, of another release's data
SERVES=yes   # whether it can serve
FINISHES=no  # whether its migration finishes at once
# A node serves if a majority of the hosts run with the same data as it.

data=$HOST/var/lib/haplak/shop
secret=$HOST/etc/haplak/shop/node-secret
case $1 in
serve)
    # Its own ports must be free (direct form), or haplak-mux there to use them.
    if grep -q mux "$HOST/etc/haplak/shop/route.json"; then
        [ -e "$HOST/mux-on" ] || exit 0
    else
        [ ! -e "$HOST/mux-on" ] || exit 0
    fi
    mkdir -p "$data/log/tls"
    [ -e "$data/cluster" ] || cp "$secret" "$data/cluster"
    [ -e "$data/log/tls/certificate" ] || echo "issued to $RELEASE" >"$data/log/tls/certificate"
    url=$(sed -n 's/.*"directory": "\(.*\)".*/\1/p' "$HOST/etc/haplak/shop/config.json")
    if [ -n "$url" ] && [ ! -e "$HOST/no-certificate" ]; then echo "$url" >"$data/log/tls/directory"; fi
    # Data from a release whose data it can't use, or secrets of another cluster.
    cmp -s "$data/cluster" "$secret" || exit 0
    if [ $CHECK = 20 ] && [ "$(cat "$data/release" 2>/dev/null || echo $RELEASE)" != $RELEASE ]; then exit 0; fi
    echo $RELEASE >"$data/release"
    echo "$RELEASE $SERVES $FINISHES" >"$HOST/running"
    ;;
status)
    read -r _ serves _ <"$HOST/running" 2>/dev/null || exit 1
    [ "$serves" = yes ] || exit 1
    with=0
    for h in "$WORLD"/[0-9]*; do
        if [ -e "$h/running" ] && cmp -s "$h/var/lib/haplak/shop/cluster" "$data/cluster"; then with=$((with + 1)); fi
    done
    echo "serving, with $with"
    [ $with -gt $(($(ls -d "$WORLD"/[0-9]* | wc -l) / 2)) ]
    ;;
show-config) [ ! -e "$WORLD/bad-config" ] ;;
check-upgrade)
    if [ "$2" = --contents ]; then
        echo "n0 holds:"
        echo "    Product: 12 rows"
        exit
    fi
    if [ "$(cat "$data/release" 2>/dev/null || echo $RELEASE)" = $RELEASE ]; then
        [ $CHECK != 10 ] || [ $FINISHES = yes ] || exit 5
        exit 0
    fi
    echo "n: check-upgrade says $CHECK"
    exit $CHECK
    ;;
export)
    [ "$2" != --help ] || exit 0
    if [ -e "$HOST/running" ] || [ -e "$HOST/export-fails" ] || [ -e "$HOST/export-$RELEASE-fails" ]; then exit 1; fi
    echo "backup by $RELEASE" >"$5"
    ;;
esac
