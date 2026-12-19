#!/bin/sh
# Pretends to be each program that deploy.sh and host.sh run, for hosts that
# are directories: $WORLD/<address>/ has its usr/, etc/ and var/, and home/.
# Linked to by each program's name. A package is the app itself (app.sh).

set -e
name=$(basename "$0")
echo "${HOST:+$(basename "$HOST"): }$name $*" >>"$WORLD/log"

# Notes how many nodes serve the old data and the new, after each change.
note() {
    old=0 new=0
    for h in "$WORLD"/[0-9]*; do
        if HOST=$h sh "$WORLD/app.sh" status >/dev/null 2>&1; then
            if [ "$(cat "$h/var/lib/haplak/shop/cluster")" = "$(cat "$WORLD/first-cluster")" ]; then
                old=$((old + 1))
            else
                new=$((new + 1))
            fi
        fi
    done
    echo "$old $new $(basename "$HOST") $*" >>"$WORLD/trace"
}
put_in_place() {
    mkdir -p "$HOST/usr/bin" "$HOST/usr/lib/systemd/system"
    cp "$1" "$HOST/usr/bin/shop.new"
    mv "$HOST/usr/bin/shop.new" "$HOST/usr/bin/shop"
    chmod +x "$HOST/usr/bin/shop"
    echo "unit of $(sed -n 's/^RELEASE=//p' "$1")" >"$HOST/usr/lib/systemd/system/shop.service"
}

case $name in
haplak)
    case "$*" in *--mux*) echo mux >"$WORLD/mux.deb"; deb=$WORLD/mux.deb ;; *) deb=$WORLD/app.deb ;; esac
    echo "x86_64-unknown-linux-musl $deb"
    ;;
ssh)
    while :; do case $1 in -t | -n) shift ;; *) break ;; esac done
    HOST=$WORLD/${1#*@}
    [ ! -e "$HOST/unreachable" ] || exit 255
    shift
    mkdir -p "$HOST/home"
    cd "$HOST/home"
    export HOST
    exec sh -c "$*"
    ;;
scp)
    [ "$1" = -q ] && shift
    for to in "$@"; do :; done
    HOST=$WORLD/${to%%:*}
    [ ! -e "$HOST/unreachable" ] || exit 255
    to=$HOST/home/${to#*:}
    while [ $# -gt 1 ]; do
        cp "$1" "$to"
        # Its paths are in that host's directory.
        if [ "$(basename "$1")" = host.sh ]; then
            sed "s#=/\(usr\|etc\|var\)/#=$HOST/\1/#" "$1" >"$to/host.sh"
        fi
        shift
    done
    ;;
sudo)
    if [ "$1" = -n ]; then
        [ ! -e "$HOST/asks-password" ] || exit 1
        shift
    fi
    exec "$@"
    ;;
dpkg-deb) # -x app.deb new
    mkdir -p "$3/usr/bin"
    cp "$2" "$3/usr/bin/shop"
    chmod +x "$3/usr/bin/shop"
    ;;
apt-get)
    case "$*" in *mux.deb) exit ;; esac
    [ ! -e "$HOST/apt-fails" ] || exit 100
    put_in_place ./app.deb
    systemctl restart shop
    ;;
dpkg)
    case $1 in
    --unpack) put_in_place "$2" ;;
    --configure) systemctl restart shop ;;
    esac
    ;;
systemctl)
    case $1 in
    stop) rm -f "$HOST/running" ;;
    start | restart)
        [ "$2" = shop ] || exit 0
        [ "$1" = start ] || rm -f "$HOST/running"
        if [ -e "$HOST/etc/haplak/shop/hold" ]; then exit; fi
        "$HOST/usr/bin/shop" serve
        ;;
    *) exit 0 ;;
    esac
    note "$1"
    ;;
runuser) # -u shop -- COMMAND
    shift 3
    exec "$@"
    ;;
install) # whose files they are doesn't matter here
    for arg in "$@"; do
        shift
        case "$skip$arg" in
        -o | -g) skip=skip ;;
        skip*) skip= ;;
        *) set -- "$@" "$arg" ;;
        esac
    done
    exec /usr/bin/install "$@"
    ;;
journalctl) echo "shop: why it doesn't serve" ;;
sleep) ;;
esac
