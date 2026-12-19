#!/usr/bin/env bash
# Deploys staging-shop to its hosts: packages it once for each kind of host
# (`haplak package`), asks every node what the new program would do with its
# data, then installs it on one node at a time, each serving again before the
# next, so the cluster keeps serving throughout. Written by `haplak deploy
# init`, with host.sh, which is what it runs on each host; change them to suit
# your hosts.
#
#   deploy/staging/deploy.sh [OPTION...] [NODE...]
#                   every node, or those given, each by its number or its
#                   name. It stops before changing anything if the new
#                   program can't use the data, and asks if it will migrate it
#       --check-only    only says what would happen to the data
#       --dry-run       prints the commands instead, and reaches no host
#       --yes           doesn't ask before migrating data
#       --no-backup     doesn't back up the data before migrating it
#       --allow-down    goes on though a node is down or can't be reached
#       --unchecked     goes on though a node can't say what it holds
#       --firewall      turns on each host's firewall (ufw, installed if
#                       missing), which every install keeps up to date after
#   deploy/staging/deploy.sh check    each node's state, from its /up, and
#                   any old data left on its host
#   deploy/staging/deploy.sh wipe     replaces the data with none, once you've
#                   typed the domain; the old is set aside on each host
#                   (--allow-down and --dry-run as above)
#   deploy/staging/deploy.sh wipe --delete-old    deletes what was set aside
#
# It logs in with ssh (as SSH_USER, or as ssh's config says) and installs
# with sudo, which may ask for your password.

set -euo pipefail
cd "$(dirname "$0")/../.."
DIR=deploy/staging
PACKAGE=staging-shop
DOMAIN=staging-kettle-and-crumb.example
FORM=mux
STAGING=--staging
SSH_USER=
# Node N's host is HOSTS[N], a machine of kind TARGETS[N]; NAMES[N] is its
# name, if it has one.
HOSTS=(192.0.2.10 198.51.100.20 203.0.113.30)
NAMES=("" "" "")
TARGETS=(
    x86_64-unknown-linux-musl # 192.0.2.10
    x86_64-unknown-linux-musl # 198.51.100.20
    x86_64-unknown-linux-musl # 203.0.113.30
)

say() { echo "deploy.sh: $*"; }
die() { echo "deploy.sh: $*" >&2; exit 1; }
dry=0 firewall=0 yes=0 allow_down=0 unchecked=0 backup=1 check_only=0
# Runs a command, or with --dry-run, shows it.
run() { if ((dry)); then echo "+ $*"; else "$@"; fi; }
# What messages call node N: "node 0", or "node 0 (ev)".
called() { echo "node $1${NAMES[$1]:+ (${NAMES[$1]})}"; }
# Sets $node to the number of the node $1 gives, by name or number. Names come
# first, since one may start with a digit.
find_node() {
    local name
    name=$(tr '[:upper:]' '[:lower:]' <<<"$1")
    for node in "${!NAMES[@]}"; do
        if [ -n "$name" ] && [ "${NAMES[$node]}" = "$name" ]; then return; fi
    done
    for node in "${!HOSTS[@]}"; do
        if [ "$node" = "$1" ]; then return; fi
    done
    die "no node $1"
}
# How ssh and scp name node N's host.
host() {
    local h=${HOSTS[$1]}
    [[ $h == *:* ]] && h="[$h]" # an IPv6 address
    echo "${SSH_USER:+$SSH_USER@}$h"
}
SUDO="sudo "
[ "$SSH_USER" = root ] && SUDO=""
# Runs host.sh on node N's host, as root: remote N COMMAND [ARG...]
remote() {
    local h
    h=$(host "$1")
    shift
    run ssh -t "$h" "${SUDO}sh .$PACKAGE-deploy/host.sh $*"
}
# The same, where sudo can't ask for a password (so several can run at once).
quick() {
    local h
    h=$(host "$1")
    shift
    run ssh -n "$h" "${SUDO:+sudo -n }sh .$PACKAGE-deploy/host.sh $*"
}
# Asks a question at the terminal, and sets $answer.
ask() {
    ((dry)) && { echo "+ (asks: $1)"; answer=""; return; }
    [ -t 0 ] || die "can't ask \"$1\" without a terminal"
    read -r -p "$1 " answer || die "no answer"
}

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
debs="" mux_debs=""
package() {
    say "packaging $PACKAGE"
    debs=$(packages $STAGING)
    if [ "$FORM" = mux ]; then mux_debs=$(packages $STAGING --mux); fi
}
# Copies host.sh to node N's host, with the package, config and secrets (from
# the directory $2) that it installs. It fails if the host can't be reached.
copy() {
    local h t=${TARGETS[$1]} to=".$PACKAGE-deploy" files code=0
    h=$(host "$1")
    files=("$DIR/host.sh" "$DIR/n$1/config.json" "$2/secret" "$2/node-secret")
    if ((firewall)) && [ "$FORM" = direct ]; then
        files+=("$DIR/firewall.ufw")
    fi
    run ssh "$h" "rm -rf $to && mkdir -m 0700 $to" || code=$?
    ((code != 255)) || return 1 # what ssh says if it can't log in
    ((code == 0)) || die "couldn't make ~/$to on ${HOSTS[$1]}"
    run scp -q "${files[@]}" "$h:$to/" &&
        run scp -q "$(deb_for "$t" "$debs")" "$h:$to/app.deb" ||
        die "couldn't copy to ${HOSTS[$1]}"
    [ "$FORM" != mux ] ||
        run scp -q "$(deb_for "$t" "$mux_debs")" "$h:$to/mux.deb" ||
        die "couldn't copy to ${HOSTS[$1]}"
}
# Copies to each of the nodes given, and asks what the new program would do
# with its data: codes[N] is host.sh check's answer, or "unreachable".
codes=()
check_nodes() {
    local secrets=$1 i code
    shift
    for i in "$@"; do
        say "checking $(called "$i"), on ${HOSTS[$i]} (${TARGETS[$i]})"
        codes[$i]=unreachable
        copy "$i" "$secrets" || { say "can't reach ${HOSTS[$i]}"; continue; }
        code=0
        remote "$i" check || code=$?
        case $code in
        0 | 5 | 10 | 20 | 30 | 40 | 45 | 50 | 60 | 70 | 90) codes[$i]=$code ;;
        *) die "couldn't check $(called "$i") (see above): nothing was changed" ;;
        esac
    done
}
# Whether node N was serving when it was checked.
served() { [ "${codes[$1]}" != unreachable ] && ((${codes[$1]} < 40)); }
# What check-upgrade said of node N: 0, 5, 10, 20 or 30.
verdict() {
    case ${codes[$1]} in
    unreachable | 90) echo 0 ;;
    *) echo $((codes[$1] % 40)) ;;
    esac
}

deploy() {
    local i other serving=0 migrate=0 hosts_with_data=0 backup_on="" order=()
    local todo=() args code
    for f in "$DIR/secret" "$DIR/node-secret"; do
        [ -f "$f" ] || die "no $f: run haplak deploy init again to make it"
    done
    [ ! -e "$DIR/wipe" ] ||
        die "a wipe was interrupted: $DIR/deploy.sh wipe goes on with it first"
    package
    mkdir -p target/haplak
    check_nodes "$DIR" "${nodes[@]}"

    # What was found, before anything is changed.
    for i in "${nodes[@]}"; do
        served "$i" && serving=$((serving + 1))
        case $(verdict "$i") in
        10) migrate=1 ;;
        20) die "the new program can't use the data $(called "$i") holds (see" \
            "above): nothing was changed. If that data can go," \
            "$DIR/deploy.sh wipe replaces it" ;;
        30) ((unchecked)) || die "$(called "$i") can't say what it holds (see" \
            "above): nothing was changed. If you know that the new program can" \
            "use its data, --unchecked goes on; if its data can go," \
            "$DIR/deploy.sh wipe replaces it" ;;
        esac
    done
    for i in "${nodes[@]}"; do
        case ${codes[$i]} in
        unreachable)
            ((allow_down)) || die "can't reach $(called "$i"): nothing was" \
                "changed. --allow-down goes on without it"
            say "leaving out $(called "$i"), which can't be reached"
            continue
            ;;
        90) ;;
        *)
            # (If none serves, there is nothing to keep serving.)
            served "$i" || ((allow_down || serving == 0)) ||
                die "$(called "$i") is down, and upgrading another would leave" \
                    "two down: nothing was changed. --allow-down goes on" \
                    "(with those that are down first), or name the nodes to" \
                    "upgrade"
            hosts_with_data=$((hosts_with_data + 1))
            ;;
        esac
        # Those that don't serve first: no one misses them.
        if served "$i"; then todo+=("$i"); else order+=("$i"); fi
    done
    order+=(${todo[@]+"${todo[@]}"})
    ((${#order[@]})) || die "no node can be reached"
    if ((migrate)); then
        say "the new program will change the data of the models listed above." \
            "Once every node has done so, the old program can't be used again."
        # On a node that serves, with the old program if one still has it.
        for i in "${order[@]}"; do
            served "$i" && [ "$(verdict "$i")" = 10 ] && backup_on=$i && break
        done
        for i in "${order[@]}"; do
            [ -n "$backup_on" ] || [ "${codes[$i]}" = 90 ] || backup_on=$i
        done
        if ((backup)); then
            say "$(called "$backup_on") will be backed up first, on its host"
        else
            say "there will be no backup"
        fi
    else
        backup_on=""
        ((dry || hosts_with_data == 0)) || say "the data is kept as it is"
    fi
    ((backup)) || backup_on=""
    if ((check_only)); then
        say "nothing was changed (--check-only)"
        return
    fi
    if ((migrate && !yes)); then
        ((dry)) || [ -t 0 ] || die "there's no terminal to ask at: nothing was" \
            "changed. --yes goes on without asking"
        ask "Go on? [y/N]"
        case "$answer" in y | Y | yes) ;; *) ((dry)) || die "nothing was changed" ;; esac
    fi

    # The backup is made before any node has the new program.
    if [ -n "$backup_on" ]; then
        todo=("$backup_on")
        for i in "${order[@]}"; do [ "$i" = "$backup_on" ] || todo+=("$i"); done
        order=("${todo[@]}")
    fi
    upgraded=()
    for i in "${order[@]}"; do
        say "upgrading $(called "$i"), on ${HOSTS[$i]}"
        args=("${HOSTS[$i]}")
        ((firewall)) && args+=(--firewall)
        [ "$i" = "$backup_on" ] && args+=(--backup)
        # With none serving, one node alone can't: they're awaited at the end.
        ((serving || dry)) || args+=(--no-wait)
        code=0
        remote "$i" install "${args[@]}" || code=$?
        case $code in
        0) upgraded+=("$i") ;;
        3) die "$(called "$i") wasn't changed (see above)" ;;
        4) put_back "$i" ;;
        *) die "lost $(called "$i") while upgrading it: $DIR/deploy.sh check" \
            "shows each node's state; run this again once it can be reached" ;;
        esac
    done
    if ((!serving && !dry)); then
        for i in "${order[@]}"; do
            say "waiting for $(called "$i") to serve"
            remote "$i" wait || die "$(called "$i") isn't up: see" \
                "journalctl -u $PACKAGE on ${HOSTS[$i]}"
        done
    fi
    say "done; $DIR/deploy.sh check shows each node's state"
}
# Node N doesn't serve with the new program: puts the old one back, if it
# served with that, and if the data hasn't gone too far for it. Then stops.
put_back() {
    local why=""
    if ! served "$1"; then
        why="it didn't serve before either"
    elif [ -n "${migrate:-}" ] && ((migrate)) && ! old_can_read "$1"; then
        why="the data may have been migrated, which the old one can't read"
    fi
    [ -z "$why" ] || die "$(called "$1") isn't serving. Its old program wasn't" \
        "put back, since $why. Fix the new one, and deploy again"
    remote "$1" putback || die "$(called "$1") isn't serving (see above)"
    die "$(called "$1") has its old program back, and serves. The new one" \
        "doesn't (see above), and is on ${#upgraded[@]} other nodes"
}
# Whether no migration can have finished, as node N fails: it waits for every
# node to have the new program, and goes on for a while after that.
old_can_read() {
    local i
    for i in "${order[@]}"; do
        [ "$i" = "$1" ] && continue
        [[ " ${upgraded[*]-} " == *" $i "* ]] || return 0 # still the old one
    done
    ((${#upgraded[@]})) || return 1
    ! remote "${upgraded[0]}" migrated
}

# Deletes the cluster's data, by starting a new one in its place. A wiped node
# can't join those that still have the old data, so each node moves from the
# old cluster to the new, and the site with them once the new one has a
# majority. Every host keeps its old data, to undo this until then.
wipe() {
    local n=${#HOSTS[@]} majority first=() held=() others=() i
    local down=() up=() all=("${!HOSTS[@]}")
    majority=$((n / 2 + 1))
    if [ -e "$DIR/wipe/switched" ]; then
        say "going on with the wipe that was interrupted"
        package
        finish_wipe
        return
    fi
    [ ! -e "$DIR/wipe" ] || undo_interrupted
    [ -e "$DIR/wipe/switched" ] && { package; finish_wipe; return; }
    [ ! -e "$DIR/before-wipe" ] || die "the data from before the last wipe is" \
        "still on the hosts: $DIR/deploy.sh wipe --delete-old deletes it"
    for i in "${all[@]}"; do
        [ -z "$SUDO" ] || run ssh -n "$(host "$i")" "sudo -n true" ||
            ((allow_down)) || die "wiping needs several hosts changed at once:" \
            "${HOSTS[$i]} must let you log in as root, or use sudo without a" \
            "password, or can't be reached"
    done
    package
    check_nodes "$DIR" "${all[@]}"
    for i in "${all[@]}"; do
        case ${codes[$i]} in
        unreachable)
            ((allow_down)) || die "can't reach $(called "$i"): nothing was changed"
            say "$(called "$i") can't be reached. Before it's used again," \
                "$DIR/deploy.sh wipe must move it too, so that will go on later"
            ;;
        90) die "nothing is installed on $(called "$i"): deploy to it first" ;;
        *)
            if served "$i"; then
                up+=("$i")
            else
                ((allow_down)) || die "$(called "$i") is down: nothing was" \
                    "changed. --allow-down wipes it too"
                down+=("$i")
            fi
            ;;
        esac
    done
    ((${#up[@]} + ${#down[@]} >= majority)) ||
        die "only $((${#up[@]} + ${#down[@]})) nodes can be reached, and a new" \
            "cluster needs $majority"

    say "this wipes $DOMAIN. Its nodes hold:"
    for i in ${up[@]+"${up[@]}"} ${down[@]+"${down[@]}"}; do
        remote "$i" contents
        break # they all hold the same
    done
    say "every account, order and session will be gone, and emails not yet" \
        "sent never will be. The site is down for a few seconds, part of the" \
        "way through. No backup is made, but each host keeps its old data" \
        "until $DIR/deploy.sh wipe --delete-old"
    ask "To go on, type the domain:"
    ((dry)) || [ "$answer" = "$DOMAIN" ] || die "that isn't $DOMAIN: nothing was changed"

    # New secrets: the app's, so that old logins and links stop working, and
    # the nodes', so that the two clusters never mix.
    if ((!dry)); then
        mkdir -m 0700 "$DIR/wipe"
        for f in secret node-secret; do
            (umask 077 && od -An -N32 -tx1 /dev/urandom | tr -d ' \n' >"$DIR/wipe/$f")
        done
    fi
    # The first majority to move: those that can before the old cluster would
    # lose its own majority, then, at the switch, the rest of them at once.
    for i in ${down[@]+"${down[@]}"} ${up[@]+"${up[@]}"}; do
        if ((${#first[@]} == majority)); then break; fi
        first+=("$i")
        if ! served "$i" || ((${#up[@]} - ${#held[@]} + ${#down[@]} > majority)); then
            held+=("$i")
        else
            others+=("$i")
        fi
    done
    trap 'interrupted' INT TERM
    for i in ${held[@]+"${held[@]}"}; do
        say "moving $(called "$i"): the others still serve the old data"
        move "$i" || undo_wipe "$(called "$i") couldn't be moved"
    done
    for i in ${others[@]+"${others[@]}"}; do
        ((dry)) || copy "$i" "$DIR/wipe" || undo_wipe "can't reach $(called "$i")"
    done
    say "switching to the new cluster, at $(called "${others[0]:-${first[0]}}")"
    at_once ${others[@]+"${others[@]}"} -- swap || undo_wipe "the switch failed"
    ((dry)) || touch "$DIR/wipe/released"
    at_once "${first[@]}" -- release || undo_wipe "the switch failed"
    if ! ((dry)) && ! any_serves "${first[@]}"; then
        undo_wipe "the new cluster doesn't serve"
    fi
    ((dry)) || touch "$DIR/wipe/switched"
    say "$DOMAIN serves again, with no data"
    finish_wipe
}
# Copies to node N, sets its data aside and installs the new package, held.
move() {
    copy "$1" "$DIR/wipe" || return 1
    remote "$1" swap "${HOSTS[$1]}"
}
# Runs a host.sh command on several nodes at once: at_once N... -- COMMAND
at_once() {
    local on=() pids=() pid failed=0 i
    while [ "$1" != -- ]; do on+=("$1"); shift; done
    shift
    for i in ${on[@]+"${on[@]}"}; do
        if ((dry)); then
            quick "$i" "$1" "${HOSTS[$i]}"
        else
            quick "$i" "$1" "${HOSTS[$i]}" &
            pids+=($!)
        fi
    done
    for pid in ${pids[@]+"${pids[@]}"}; do wait "$pid" || failed=1; done
    return $failed
}
# Waits for one of the nodes given to serve the new data: for about half a
# minute, since the site may be down meanwhile.
any_serves() {
    local i
    for _ in $(seq 20); do
        for i in "$@"; do quick "$i" joined 2>/dev/null && return 0; done
        sleep 1
    done
    return 1
}
# Before the switch, everything can be put back: the old cluster's nodes have
# forgotten nothing, and the new one has never served.
undo_wipe() {
    say "$1: putting the old data back"
    ((dry)) && return
    put_old_back || die "some nodes couldn't be put back (see above):" \
        "$DIR/deploy.sh wipe tries again"
    die "the old data is back on every node: nothing was wiped"
}
put_old_back() {
    local i on=()
    for i in "${!HOSTS[@]}"; do
        [ "${codes[$i]:-}" = unreachable ] || on+=("$i")
    done
    at_once "${on[@]}" -- undo || return 1
    rm -rf "${DIR:?}/wipe"
}
interrupted() {
    trap - INT TERM
    die "interrupted: $DIR/deploy.sh wipe puts everything back, or goes on if" \
        "the new cluster already serves"
}
# A wipe stopped before it noted that the new cluster serves.
undo_interrupted() {
    local i
    say "a wipe was interrupted"
    for i in "${!HOSTS[@]}"; do
        scp -q "$DIR/host.sh" "$(host "$i"):.$PACKAGE-deploy/" ||
            die "can't reach $(called "$i"), so can't tell how far it got"
    done
    if [ -e "$DIR/wipe/released" ] && any_serves "${!HOSTS[@]}"; then
        say "the new cluster already serves: going on with it"
        touch "$DIR/wipe/switched"
        return
    fi
    put_old_back || die "some nodes couldn't be put back (see above)"
    say "the old data is back on every node. Starting again"
}
# After the switch: moves the other nodes, one at a time, and keeps the new
# secrets.
finish_wipe() {
    local i left=0
    for i in "${!HOSTS[@]}"; do
        if ((dry)); then
            [[ " ${first[*]-} " == *" $i "* ]] && continue
        elif quick "$i" moved 2>/dev/null; then
            quick "$i" release
            continue
        fi
        say "moving $(called "$i")"
        copy "$i" "$DIR/wipe" || {
            say "can't reach $(called "$i"): it isn't moved yet"
            left=1
            continue
        }
        # (One that was being moved as this was interrupted starts again.)
        ((dry)) || quick "$i" undo
        remote "$i" swap "${HOSTS[$i]}" && remote "$i" release &&
            remote "$i" wait || die "$(called "$i") couldn't be moved (see" \
            "above): $DIR/deploy.sh wipe goes on from here"
    done
    ((left)) && die "the site serves, without the nodes above:" \
        "$DIR/deploy.sh wipe moves them once they can be reached"
    ((dry)) && return
    if [ ! -e "$DIR/before-wipe" ]; then
        mkdir -m 0700 "$DIR/before-wipe"
        mv "$DIR/secret" "$DIR/node-secret" "$DIR/before-wipe/"
    fi
    cp -p "$DIR/wipe/secret" "$DIR/wipe/node-secret" "$DIR/"
    rm -rf "${DIR:?}/wipe"
    say "done: every node has moved. Each host still has its old data:" \
        "$DIR/deploy.sh wipe --delete-old deletes it"
}
delete_old() {
    local i
    [ ! -e "$DIR/wipe" ] || die "the wipe isn't finished: $DIR/deploy.sh wipe goes on with it"
    for i in "${!HOSTS[@]}"; do
        run scp -q "$DIR/host.sh" "$(host "$i"):.$PACKAGE-deploy/" &&
            remote "$i" state || die "$(called "$i") isn't serving: nothing was deleted"
    done
    say "this deletes $DOMAIN's data from before the wipe, for good"
    ask "To go on, type the domain:"
    ((dry)) || [ "$answer" = "$DOMAIN" ] || die "that isn't $DOMAIN: nothing was deleted"
    for i in "${!HOSTS[@]}"; do
        remote "$i" delete-old || die "it's still on $(called "$i")"
    done
    run rm -rf "$DIR/before-wipe"
    say "done"
}

command=deploy delete=0 nodes=()
case "${1:-}" in
check) command=state; shift ;;
wipe) command=wipe; shift ;;
esac
for arg in "$@"; do
    case "$command $arg" in
    *" --dry-run") dry=1 ;;
    *" --allow-down") allow_down=1 ;;
    "wipe --delete-old") delete=1 ;;
    "deploy --firewall") firewall=1 ;;
    "deploy --yes") yes=1 ;;
    "deploy --no-backup") backup=0 ;;
    "deploy --unchecked") unchecked=1 ;;
    "deploy --check-only") check_only=1 ;;
    "deploy check" | "deploy wipe") die "\"$arg\" comes first, before any option" ;;
    *" " | *" -"* | state* | wipe*) die "unknown argument \"$arg\"" ;;
    *)
        find_node "$arg"
        nodes+=("$node")
        ;;
    esac
done
((${#nodes[@]})) || nodes=("${!HOSTS[@]}")
case $command in
deploy) deploy ;;
state)
    for i in "${!HOSTS[@]}"; do
        run ssh "$(host "$i")" "mkdir -p -m 0700 .$PACKAGE-deploy" &&
            run scp -q "$DIR/host.sh" "$(host "$i"):.$PACKAGE-deploy/" &&
            remote "$i" state || say "$(called "$i") isn't serving"
    done
    ;;
wipe) if ((delete)); then delete_old; else wipe; fi ;;
esac
