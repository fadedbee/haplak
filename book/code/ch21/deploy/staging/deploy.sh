#!/usr/bin/env bash
# Deploys staging-shop to its hosts: packages it once for each kind of host
# (`haplak package`), then installs it on one node at a time, each serving
# again before the next, so the cluster keeps serving throughout. Written by
# `haplak deploy init`; change it to suit your hosts.
#
#   deploy/staging/deploy.sh [--dry-run] [--firewall] [N...]
#                   every node, or nodes N...; --dry-run prints the commands
#                   instead, and what each host runs as root; --firewall
#                   turns on each host's firewall
#                   (nftables), which every install keeps up to date after
#   deploy/staging/deploy.sh check    each node's state, from its /up
#
# It logs in with ssh (as SSH_USER, or as ssh's config says) and installs
# with sudo, which may ask for your password.

set -euo pipefail
cd "$(dirname "$0")/../.."
DIR=deploy/staging
PACKAGE=staging-shop
FORM=mux
STAGING=--staging
SSH_USER=
# Node N's host is HOSTS[N], a machine of kind TARGETS[N].
HOSTS=(192.0.2.10 198.51.100.20 203.0.113.30)
TARGETS=(
    x86_64-unknown-linux-musl # 192.0.2.10
    x86_64-unknown-linux-musl # 198.51.100.20
    x86_64-unknown-linux-musl # 203.0.113.30
)

die() { echo "deploy.sh: $*" >&2; exit 1; }
dry=0
# Runs a command, or with --dry-run, shows it.
run() { if ((dry)); then echo "+ $*"; else "$@"; fi; }
# How ssh and scp name node N's host.
host() {
    local h=${HOSTS[$1]}
    [[ $h == *:* ]] && h="[$h]" # an IPv6 address
    echo "${SSH_USER:+$SSH_USER@}$h"
}
# Whether node N serves, with a quorum, caught up (and its figures).
up() {
    local config=/etc/haplak/$PACKAGE/config.json
    ssh "$(host "$1")" "$PACKAGE status --config $config"
}

if [ "${1:-}" = check ]; then
    for i in "${!HOSTS[@]}"; do up "$i" || true; done
    exit
fi

firewall=0 nodes=()
for arg in "$@"; do
    case "$arg" in
    --dry-run) dry=1 ;;
    --firewall) firewall=1 ;;
    [0-9]*)
        [ -n "${HOSTS[$arg]:-}" ] || die "no node $arg"
        nodes+=("$arg")
        ;;
    *) die "unknown argument $arg" ;;
    esac
done
((${#nodes[@]})) || nodes=("${!HOSTS[@]}")
for f in "$DIR/secret" "$DIR/node-secret"; do
    [ -f "$f" ] || die "no $f: run haplak deploy init again to make it"
done

# The packages, for each kind of host: haplak package prints "TARGET PATH"
# lines. (Plain arrays only: macOS's bash is version 3.)
packages() {
    if ((dry)); then
        local name=$PACKAGE
        [[ " $* " == *" --mux "* ]] && name=haplak-mux
        echo "+ haplak package${*:+ $*}" >&2
        for t in "${TARGETS[@]}"; do
            echo "$t target/haplak/$name-for-$t.deb"
        done
        return
    fi
    haplak package "$@" || die "haplak package $* failed"
}
# The path for target $1 in the lines $2.
deb_for() {
    local t path
    while read -r t path; do
        if [ "$t" = "$1" ]; then echo "$path"; return; fi
    done <<<"$2"
    die "haplak package made nothing for $1"
}
echo "deploy.sh: packaging $PACKAGE"
debs=$(packages $STAGING)
mux_debs=""
if [ "$FORM" = mux ]; then
    mux_debs=$(packages $STAGING --mux)
fi

# What node N's host runs, as root, from the files beside it.
install_script() {
    local ip=${HOSTS[$1]} deb mux_deb
    deb=$(basename "$(deb_for "${TARGETS[$1]}" "$debs")")
    [[ $ip == *:* ]] && ip="[$ip]"
    cat <<SCRIPT
#!/bin/sh
# Installs $PACKAGE on this host, as root. Written by deploy.sh.
set -eu
cd "\$(dirname "\$0")"
export DEBIAN_FRONTEND=noninteractive
SCRIPT
    if [ "$FORM" = mux ]; then
        mux_deb=$(basename "$(deb_for "${TARGETS[$1]}" "$mux_debs")")
        cat <<SCRIPT
# haplak-mux, in front of every Haplak app here: port 53 on this host's own
# address only, so it never clashes with a local resolver's.
if [ ! -f /etc/systemd/system/haplak-mux.socket.d/dns.conf ]; then
    install -d /etc/systemd/system/haplak-mux.socket.d
    printf '%s\n' '[Socket]' 'ListenStream=' 'ListenDatagram=' \\
        'ListenStream=443' 'ListenStream=80' \\
        'ListenStream=$ip:53' 'ListenDatagram=$ip:53' \\
        >/etc/systemd/system/haplak-mux.socket.d/dns.conf
fi
apt-get install -y -q ./$mux_deb
SCRIPT
    fi
    cat <<SCRIPT
# Its config and secrets, readable by it and by root only.
install -d -m 0755 /etc/haplak
install -d -m 0750 /etc/haplak/$PACKAGE
install -m 0640 config.json secret node-secret /etc/haplak/$PACKAGE/
SCRIPT
    if ((firewall)) && [ "$FORM" = direct ]; then
        echo "install -m 0644 firewall.nft /etc/haplak/$PACKAGE/"
    fi
    echo "apt-get install -y -q --reinstall ./$deb"
    if ((firewall)) && [ "$FORM" = mux ]; then
        echo "haplak-mux firewall --apply"
    fi
}

mkdir -p target/haplak
for i in "${nodes[@]}"; do
    h=$(host "$i")
    t=${TARGETS[$i]}
    echo "deploy.sh: node $i, on ${HOSTS[$i]} ($t)"
    # Was it serving? Then the next node waits until it serves again.
    was_up=0
    ((dry)) || ! up "$i" >/dev/null 2>&1 || was_up=1
    script=target/haplak/install-$PACKAGE-n$i.sh
    install_script "$i" >"$script"
    files=("$(deb_for "$t" "$debs")" "$DIR/n$i/config.json" "$DIR/secret"
        "$DIR/node-secret" "$script")
    [ "$FORM" = mux ] && files+=("$(deb_for "$t" "$mux_debs")")
    ((firewall)) && [ "$FORM" = direct ] && files+=("$DIR/firewall.nft")
    run ssh "$h" "rm -rf .$PACKAGE-deploy && mkdir -m 0700 .$PACKAGE-deploy"
    run scp -q "${files[@]}" "$h:.$PACKAGE-deploy/"
    run ssh -t "$h" "sudo sh .$PACKAGE-deploy/$(basename "$script")"
    ((dry)) && sed 's/^/    | /' "$script"
    ((was_up)) || continue
    for _ in $(seq 60); do up "$i" >/dev/null 2>&1 && break; sleep 1; done
    up "$i" >/dev/null 2>&1 ||
        die "node $i isn't up: see journalctl -u $PACKAGE on ${HOSTS[$i]}"
done
echo "deploy.sh: done; $DIR/deploy.sh check shows each node's state"
