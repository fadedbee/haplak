#!/bin/sh
# What deploy.sh does as root on one of staging-shop's hosts. It copies this
# there, into ~/.staging-shop-deploy/, with the new package and its config and
# secrets beside it, and runs it. Written by `haplak deploy init`.
#
#   check       what the new program would do with the data here
#   install IP [--firewall] [--backup] [--no-wait]
#               installs the new package, keeping the old program to put back
#   putback     puts the old program back, with its config and secrets
#   migrated    whether a migration has finished (so no going back)
#   wait        waits until the node serves, and has its certificate
#   state       the node's state, and any old data left on this host
#
# and for `deploy.sh wipe`:
#
#   contents    how many rows the node holds
#   swap IP     sets the node's data aside and installs the new package, held
#               (it won't start yet)
#   release     lets a held node start
#   moved       whether `swap` finished
#   joined      whether the node has moved, and serves
#   undo        puts everything back as it was before `swap`
#   delete-old  deletes what `swap` set aside

set -eu
P=staging-shop
FORM=mux
BIN=/usr/bin/$P
UNIT=/usr/lib/systemd/system/$P.service
ETC=/etc/haplak/$P
DATA=/var/lib/haplak/$P
# Where the new package is unpacked, to ask it things before it's installed.
NEW=/var/cache/haplak/$P/new
# The program, config and secrets from before the last install.
KEPT=/var/cache/haplak/$P/kept
# Everything from before a wipe.
ASIDE=/var/lib/haplak/$P-before-wipe
# While this file exists, systemd doesn't start the node.
HOLD=$ETC/hold
MUX_DNS=/etc/systemd/system/haplak-mux.socket.d/dns.conf
MUX_PORTS=/etc/systemd/system/haplak-mux-ports.socket

cd "$(dirname "$0")"
export DEBIAN_FRONTEND=noninteractive
say() { echo "$P: $*" >&2; }
fail() { say "$*"; exit "$failed"; }
# What to exit with if anything fails, and whether to start the node first.
failed=1 restart=0
# Whether to turn on the firewall, or keep it on.
firewall=0
ended() {
    [ "$1" != 0 ] || exit 0
    if [ $restart = 1 ]; then systemctl start "$P"; fi
    exit "$failed"
}
trap 'ended $?' EXIT
trap 'exit 1' HUP INT TERM

# Whether the node here is in direct form: it has ports 53, 80 and 443 itself.
is_direct() { grep -q '"form": *"direct"' "$ETC/route.json" 2>/dev/null; }
# Whether the node serves.
up() { "$BIN" status --config "$ETC/config.json" >/dev/null 2>&1; }
wait_up() {
    for _ in $(seq 60); do
        if up; then return 0; fi
        sleep 1
    done
    return 1
}
# Whether the node has its certificate (from the ACME server its config names),
# if it's to have one.
certified() {
    local from=$DATA/log/tls/directory
    grep -q '"tls"' "$ETC/config.json" || return 0
    [ -s "$from" ] || return 1
    ! grep -q '"directory"' "$ETC/config.json" ||
        grep -qF "\"$(cat "$from")\"" "$ETC/config.json"
}
# Waits for it, for a while: a node's first takes a minute or so. The node
# serves without it, so if none comes, this only says so.
wait_certified() {
    if certified; then return 0; fi
    say "it serves, and is waiting for its certificate"
    for _ in $(seq 90); do
        if certified; then return 0; fi
        sleep 1
    done
    not_certified
}
not_certified() {
    say "it has no certificate yet, so HTTPS fails here. It goes on asking for" \
        "one: see journalctl -u $P"
}
# Unpacks the new package, without installing it, and sets $new to its program.
unpack() {
    rm -rf "$NEW"
    install -d -m 0755 "$(dirname "$NEW")"
    install -d -m 0755 "$NEW"
    dpkg-deb -x app.deb "$NEW"
    new=$NEW/usr/bin/$P
    "$new" show-config --config config.json >/dev/null ||
        fail "the new program can't run here with its new config (see above)"
}
# The config to find the node with: its own, or if it has none that the new
# program can read, the new one.
its_config() {
    if "$new" show-config --config "$ETC/config.json" >/dev/null 2>&1; then
        echo "$ETC/config.json"
    else
        echo config.json
    fi
}
# Copies the program, config and secrets to $1.
keep() {
    install -d -m 0755 "$(dirname "$1")"
    rm -rf "$1"
    install -d -m 0700 "$1"
    cp -a "$BIN" "$1/program"
    cp -a "$UNIT" "$1/unit"
    cp -a "$ETC" "$1/etc"
    touch "$1/whole"
}
# Puts back what `keep` copied to $1, and starts it.
restore() {
    cp -a "$1/program" "$BIN.old"
    mv -f "$BIN.old" "$BIN" # in one step, though it may be running
    cp -a "$1/unit" "$UNIT"
    rm -rf "$ETC"
    cp -a "$1/etc" "$ETC"
    # Back in direct form, it needs the ports that haplak-mux took.
    if is_direct && [ "$FORM" = mux ]; then
        for unit in haplak-mux-ports.socket haplak-mux.socket haplak-mux.service; do
            systemctl disable --now --quiet $unit 2>/dev/null || true
        done
        rm -f "$MUX_PORTS"
    fi
    systemctl daemon-reload
    if [ "$FORM" = mux ]; then systemctl reload haplak-mux || true; fi
    systemctl reset-failed "$P" 2>/dev/null || true
    systemctl restart "$P"
}
# haplak-mux, in front of every Haplak app here: port 53 on this host's own
# address ($1) only, so it never clashes with a local resolver's. A node still in
# direct form is stopped first, as haplak-mux needs its ports (`keep` has what it
# was, to put back); its firewall stays on, kept by haplak-mux from now on.
install_mux() {
    [ "$FORM" = mux ] || return 0
    local ip=$1
    if is_direct; then
        say "changing from direct form to haplak-mux, which takes its ports"
        if [ -f "$ETC/firewall.ufw" ] || [ -f "$ETC/firewall.nft" ]; then firewall=1; fi
        systemctl stop "$P"
        rm -f "$ETC/route.json" "$ETC/firewall.ufw" "$ETC/firewall.nft"
    fi
    case $ip in *:*) ip="[$ip]" ;; esac
    if [ ! -f "$MUX_DNS" ]; then
        install -d "$(dirname "$MUX_DNS")"
        printf '%s\n' '[Socket]' 'ListenStream=' 'ListenDatagram=' \
            'ListenStream=443' 'ListenStream=80' \
            "ListenStream=$ip:53" "ListenDatagram=$ip:53" >"$MUX_DNS"
    fi
    apt-get install -y -q ./mux.deb
    # (Already installed, it may have been stopped, by `restore`.)
    systemctl enable --now --quiet haplak-mux.socket haplak-mux.service
}
# The firewall, from the routes of every app here.
need_ufw() { command -v ufw >/dev/null || apt-get install -y -q ufw; }
mux_firewall() {
    if [ $firewall = 1 ] && [ "$FORM" = mux ]; then
        need_ufw
        haplak-mux firewall --apply
    fi
}
# Its config and secrets, readable by it and by root only. (Others may pass
# through the directory, though not list it: haplak-mux reads its route.)
install_config() {
    install -d -m 0755 "$(dirname "$ETC")"
    install -d -m 0751 "$ETC"
    install -m 0640 config.json secret node-secret "$ETC/"
}
# The copies this directory no longer needs, the secrets among them.
tidy() { rm -f app.deb mux.deb config.json secret node-secret; }
# Writes a backup, with the old program, or the new one if that can't (since a
# newer one, since put back, had begun to migrate the data). The node must be
# stopped for it, and stays so unless this fails. Only the newest is kept.
backup() {
    local need free to program saved=0
    need=$(du -sk "$DATA" | cut -f1)
    free=$(df -Pk "$DATA" | awk 'NR == 2 { print $4 }')
    [ "$free" -gt "$need" ] ||
        fail "a backup needs $need KB, and the disk has $free KB free"
    unpack
    "$new" export --help >/dev/null 2>&1 ||
        fail "the new program has no export command to back up with (haplak's" \
            "\"export\" feature); deploy.sh --no-backup goes on without"
    to=$DATA/backups/$(date -u +%Y-%m-%dT%H%M%SZ)
    say "stopping it, and backing up to $to"
    restart=1
    systemctl stop "$P"
    install -d -o "$P" -g "$P" -m 0700 "$DATA/backups" "$to"
    for program in "$BIN" "$new"; do
        if runuser -u "$P" -- "$program" export --backup --gzip \
            --output "$to/backup.jsonl.gz" --config "$ETC/config.json"; then
            saved=1
            break
        fi
        [ "$program" = "$new" ] || say "trying again with the new program"
    done
    if [ $saved = 0 ]; then
        rm -rf "$to" "$NEW"
        fail "the backup failed, so nothing was changed"
    fi
    rm -rf "$NEW"
    for old in "$DATA"/backups/*; do
        [ "$old" = "$to" ] || rm -rf "$old"
    done
    restart=0
}
# Says what is left here from before: it holds personal data.
left() {
    local f
    for f in "$DATA"/backups/*; do
        [ ! -e "$f" ] || say "a backup from before a migration is in $f" \
            "($(du -sh "$f" | cut -f1)): delete it when you're sure you won't need it"
    done
    [ ! -d "$ASIDE" ] || say "the data from before a wipe is in $ASIDE" \
        "($(du -sh "$ASIDE" | cut -f1)): deploy.sh wipe --delete-old deletes it"
}

command=${1:-}
[ $# = 0 ] || shift
case "$command" in
check)
    # check-upgrade's code, with 40 added if the node doesn't serve; 90 if
    # there's nothing here yet.
    unpack
    if [ ! -e "$BIN" ] && [ ! -e "$DATA" ]; then
        say "nothing is installed here yet"
        exit_code=90
    else
        exit_code=0
        "$new" check-upgrade --config "$(its_config)" || exit_code=$?
        case $exit_code in
        0 | 5 | 10 | 20 | 30) ;;
        *) fail "check-upgrade failed, with $exit_code" ;;
        esac
        if ! up; then
            say "it isn't serving now"
            exit_code=$((exit_code + 40))
        fi
        left
    fi
    rm -rf "$NEW"
    trap - EXIT
    exit $exit_code
    ;;
install)
    # It exits with 3 if it fails with nothing changed, or 4 after that.
    failed=3
    ip=$1 backup=0 wait=1
    shift
    for arg in "$@"; do
        case "$arg" in
        --firewall) firewall=1 ;;
        --backup) backup=1 ;;
        --no-wait) wait=0 ;;
        esac
    done
    rm -rf "$KEPT"
    if up; then keep "$KEPT"; fi
    if [ $backup = 1 ]; then backup; fi
    failed=4
    install_mux "$ip"
    install_config
    if [ $firewall = 1 ]; then
        need_ufw
        if [ "$FORM" = direct ]; then install -m 0644 firewall.ufw "$ETC/"; fi
    fi
    apt-get install -y -q --reinstall --allow-downgrades \
        ./app.deb
    mux_firewall
    tidy
    if [ $wait = 1 ] && ! wait_up; then
        journalctl -u "$P" -n 20 --no-pager >&2 || true
        fail "it doesn't serve with the new program"
    fi
    if [ $wait = 1 ]; then wait_certified; fi
    ;;
putback)
    [ -e "$KEPT/whole" ] || fail "there is no earlier program here to put back"
    say "putting the old program back"
    restore "$KEPT"
    wait_up || fail "it doesn't serve with the old program either: see journalctl -u $P"
    say "it serves again, with the old program"
    ;;
migrated)
    # Asked of a node that has the new program: 5 is "still migrating".
    code=0
    "$BIN" check-upgrade --config "$ETC/config.json" >/dev/null 2>&1 || code=$?
    [ $code != 5 ] || exit 1
    ;;
wait)
    wait_up || fail "it doesn't serve: see journalctl -u $P"
    wait_certified
    ;;
state)
    code=0
    "$BIN" status --config "$ETC/config.json" || code=$?
    certified || not_certified
    left
    exit $code
    ;;

contents)
    unpack
    "$new" check-upgrade --contents --config "$(its_config)" || true
    rm -rf "$NEW"
    [ ! -d "$DATA" ] || say "its data is in $DATA ($(du -sh "$DATA" | cut -f1))"
    ;;
swap)
    [ ! -e "$ASIDE" ] || fail "$ASIDE is in the way: it has the data from before a wipe"
    keep "$ASIDE"
    install_mux "$1"
    # The new program goes beside the old one while that still runs, so the
    # node is stopped for no longer than it must be.
    touch "$HOLD"
    dpkg --unpack ./app.deb
    systemctl stop "$P"
    if [ -d "$DATA" ]; then mv "$DATA" "$ASIDE/data"; fi
    install -d -o "$P" -g "$P" -m 0700 "$DATA"
    # Its certificate, since only so many are issued in a week.
    if [ -d "$ASIDE/data/log/tls" ]; then
        install -d -o "$P" -g "$P" -m 0700 "$DATA/log"
        cp -a "$ASIDE/data/log/tls" "$DATA/log/"
    fi
    install_config
    dpkg --configure "$P"
    mux_firewall
    rm -rf "$KEPT"
    touch "$ASIDE/done"
    tidy
    ;;
release)
    rm -f "$HOLD"
    systemctl start "$P"
    ;;
moved) [ -e "$ASIDE/done" ] ;;
joined) [ -e "$ASIDE/done" ] && [ ! -e "$HOLD" ] && up ;;
undo)
    [ -d "$ASIDE" ] || exit 0
    if [ -e "$ASIDE/whole" ]; then
        systemctl stop "$P"
        if [ -d "$ASIDE/data" ]; then
            rm -rf "$DATA"
            mv "$ASIDE/data" "$DATA"
        fi
        restore "$ASIDE"
    fi
    rm -f "$ASIDE/whole"
    rm -rf "$ASIDE"
    say "its old program and data are back"
    ;;
delete-old)
    rm -rf "$ASIDE" "$KEPT"
    say "its data from before the wipe is deleted"
    ;;
*) fail "unknown command \"$command\"" ;;
esac
