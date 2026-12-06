#!/bin/sh
# The real test of the engine's launchd socket activation, on a real Mac, under a throwaway label.
#
# THIS TOUCHES THE MACHINE: it asks launchd to load a job into the logged-in user's domain (gui/<uid>), which
# makes a socket and, on a connection, starts a daemon. It needs the owner's go-ahead before it is run (the
# rule for machine state). It does not use sudo, does not write to ~/Library/LaunchAgents, does not touch
# ~/.doze, /var/run/docker.sock or the job of an installed engine (dev.doze.containers): everything it makes is
# in one new directory under /tmp and one launchd label, dev.doze.containers.machinetest.<pid>, and both are gone
# when it ends, however it ends.
#
#   packaging/darwin/launchd-machine-test.sh --assets DIR [--with-vm] [--keep]
#
#   --assets DIR  a whole asset set from `cargo xtask containers-assets` (doze-containersd, doze-vmm, Image,
#                 initramfs.cpio, manifest.json): the daemon checks the set at start, VM or no VM. The job runs
#                 the daemon from there. Without --with-vm no VM is started.
#   --with-vm     also boot the VM: pull alpine, run a container, kill the daemon (its exact pid) and check that
#                 the helper and the container outlive it and the next connection's daemon takes them over. Needs
#                 the network, takes about a minute, and uses about 300 MB of memory while it runs.
#   --keep        leave the directory (the daemon's log, the plist) for reading; the job is still booted out.
#
# What it checks, each as one line (ok or FAIL), and exits 1 if any failed:
#   1  the plist `doze-containersd --print-launchd-job` writes is one launchd accepts (plutil, then bootstrap)
#   2  loaded, launchd holds the socket (mode 600) and nothing of ours runs
#   3  a connection starts the daemon, which takes the socket by name (--launchd) and answers
#   4  the Docker socket's name, a link to the engine's, answers too
#   5  the daemon exits when idle and launchd keeps the socket
#   6  the next connection starts it again within 5 s (ThrottleInterval 1)
#   7  (--with-vm) the helper and a running container outlive a killed daemon (AbandonProcessGroup), and the next
#      daemon takes them over
#   8  bootout: launchd forgets the job and no process of the test is left
# It also says, without judging it, whether launchd removed the socket file at bootout.
set -u

fail() { echo "launchd-machine-test: $*" >&2; exit 2; }

ASSETS=""; WITH_VM=0; KEEP=0
while [ $# -gt 0 ]; do
    case "$1" in
        --assets) [ $# -ge 2 ] || fail "--assets takes a directory"; ASSETS=$2; shift 2 ;;
        --with-vm) WITH_VM=1; shift ;;
        --keep) KEEP=1; shift ;;
        *) fail "unknown argument $1 (see the head of this file)" ;;
    esac
done
[ "$(uname -s)" = Darwin ] || fail "launchd is macOS's"
[ "$(id -u)" -ne 0 ] || fail "run it as the logged-in user, not as root"
[ -n "$ASSETS" ] || fail "--assets DIR is needed"
ASSETS=$(cd "$ASSETS" 2>/dev/null && pwd -P) || fail "no such directory: --assets"
DAEMON="$ASSETS/doze-containersd"
[ -x "$DAEMON" ] || fail "$DAEMON is not there (build the set: cargo xtask containers-assets)"
for f in doze-vmm Image initramfs.cpio manifest.json; do
    [ -e "$ASSETS/$f" ] || fail "$ASSETS/$f is not there: the daemon refuses a set that is not whole"
done

USER_ID=$(id -u)
DOMAIN="gui/$USER_ID"
LABEL="dev.doze.containers.machinetest.$$"
TARGET="$DOMAIN/$LABEL"
launchctl print "$TARGET" >/dev/null 2>&1 && fail "a job labelled $LABEL is already loaded"

# One directory for everything. Under /tmp: a short path (a Unix socket's is at most 103 bytes) on the APFS data
# volume (the data directory must be on APFS).
WORK=$(mktemp -d /tmp/doze-launchd-test.XXXXXX) || fail "mktemp failed"
WORK=$(cd "$WORK" && pwd -P)
DOZE="$WORK/home"
RUN="$DOZE/containers/run"
SOCKET="$RUN/engine.sock"
DOCKER="$RUN/docker.sock"
PLIST="$WORK/$LABEL.plist"
LOG="$DOZE/containers/logs/engine.log"
FAILED=0
BOOTSTRAPPED=0

# The pids of this test's own processes: those with its directory in their command line (the daemon's --home,
# the helper's sockets). Nothing else on the machine has that path.
ours() { pgrep -f "$WORK/" 2>/dev/null | grep -v "^$$\$" || true; }

cleanup() {
    trap - EXIT INT TERM
    if [ "$BOOTSTRAPPED" -eq 1 ] && launchctl print "$TARGET" >/dev/null 2>&1; then
        launchctl bootout "$TARGET" >/dev/null 2>&1 || true
    fi
    # Whatever of ours is still running is ended by its exact pid: first asked, then, 10 s later, killed.
    for pid in $(ours); do kill -TERM "$pid" 2>/dev/null || true; done
    n=0
    while [ -n "$(ours)" ] && [ "$n" -lt 100 ]; do sleep 0.1; n=$((n + 1)); done
    for pid in $(ours); do
        echo "launchd-machine-test: pid $pid did not end when asked; killing it" >&2
        kill -KILL "$pid" 2>/dev/null || true
    done
    if [ "$KEEP" -eq 1 ]; then
        echo "kept: $WORK"
    else
        rm -rf "$WORK"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM

ok() { echo "ok    $*"; }
bad() {
    echo "FAIL  $*"
    FAILED=$((FAILED + 1))
}
check() {
    what=$1
    shift
    if "$@"; then ok "$what"; else bad "$what"; fi
}

# The daemon's pid as launchd reports it; empty when the job has no process.
job_pid() { launchctl print "$TARGET" 2>/dev/null | awk '$1 == "pid" && $2 == "=" { print $3; exit }'; }
# Waits until the job has (yes) or has not (no) a process, at most $2 seconds.
wait_pid() {
    n=0
    while [ "$n" -lt $(($2 * 10)) ]; do
        pid=$(job_pid)
        if [ "$1" = yes ] && [ -n "$pid" ]; then return 0; fi
        if [ "$1" = no ] && [ -z "$pid" ]; then return 0; fi
        sleep 0.1
        n=$((n + 1))
    done
    return 1
}
# The Docker API's ping through a socket: "OK". It never wakes the VM.
ping() { [ "$(curl -sS --max-time 30 --unix-socket "$1" http://doze/_ping 2>/dev/null)" = OK ]; }
api() { curl -sS --max-time 120 --unix-socket "$SOCKET" "$@"; }

echo "label $LABEL, directory $WORK, engine $ASSETS"

# 1. The plist, from the generator the product uses; the idle exit and the warm window made short for the test.
mkdir -p "$RUN" || fail "cannot make $RUN"
ln -s engine.sock "$DOCKER" || fail "cannot link $DOCKER"
"$DAEMON" --print-launchd-job --home "$DOZE" --label "$LABEL" -- --idle-exit-secs 3 --warm-secs 5 >"$PLIST" ||
    fail "the daemon did not print its job"
check "1  the plist is well formed (plutil -lint)" plutil -lint -s "$PLIST"
if launchctl bootstrap "$DOMAIN" "$PLIST"; then
    BOOTSTRAPPED=1
    ok "1  launchctl bootstrap $DOMAIN accepted it"
else
    bad "1  launchctl bootstrap $DOMAIN refused it"
    exit 1
fi

# 2. Loaded: the socket is there, the user's alone, and nothing runs.
check "2  launchd made the socket" test -S "$SOCKET"
check "2  the socket's mode is 600" test "$(stat -f %Lp "$SOCKET" 2>/dev/null)" = 600
check "2  the job has no process" test -z "$(job_pid)"
check "2  no process of the test runs" test -z "$(ours)"

# 3 and 4. A connection starts the daemon.
check "3  a connection is answered (the daemon took launchd's socket by name)" ping "$SOCKET"
check "3  the job now has a process" wait_pid yes 5
FIRST=$(job_pid)
check "4  the Docker socket's name (a link) answers" ping "$DOCKER"

# 5. Idle: it exits by itself (3 s idle), and launchd keeps listening.
check "5  the daemon exits when idle (within 30 s)" wait_pid no 30
check "5  launchd still holds the socket" test -S "$SOCKET"

# 6. Again, and soon: launchd's default would hold a job that just exited back for 10 s.
BEFORE=$(date +%s)
check "6  the next connection is answered" ping "$SOCKET"
TOOK=$(($(date +%s) - BEFORE))
check "6  ... within 5 s (it took ${TOOK} s)" test "$TOOK" -le 5
SECOND=$(job_pid)
check "6  ... by a new daemon (pid ${SECOND:-none}, before ${FIRST:-none})" test -n "$SECOND" -a "$SECOND" != "$FIRST"

# 7. The VM: the helper and a container outlive the daemon.
if [ "$WITH_VM" -eq 1 ]; then
    api -X POST "http://doze/images/create?fromImage=public.ecr.aws/docker/library/alpine&tag=3.20" >/dev/null ||
        bad "7  the pull"
    ID=$(api -X POST -H 'Content-Type: application/json' \
        -d '{"Image":"public.ecr.aws/docker/library/alpine:3.20","Cmd":["sleep","600"]}' \
        "http://doze/containers/create?name=machinetest" | sed -n 's/.*"Id":"\([0-9a-f]*\)".*/\1/p')
    check "7  a container was made" test -n "$ID"
    api -X POST "http://doze/containers/$ID/start" >/dev/null
    running() { api "http://doze/containers/$ID/json" | grep -q '"Running":true'; }
    check "7  it runs (the VM booted under a daemon launchd started)" running
    PID=$(job_pid)
    HELPERS_BEFORE=$(ours | grep -v "^${PID}\$" | sort | tr '\n' ' ')
    check "7  the VM's helper runs beside the daemon (pids: ${HELPERS_BEFORE:-none})" test -n "$HELPERS_BEFORE"
    if [ -n "$PID" ]; then kill -KILL "$PID"; fi
    check "7  the killed daemon (pid ${PID:-none}) is gone" wait_pid no 10
    sleep 1
    HELPERS_AFTER=$(ours | sort | tr '\n' ' ')
    check "7  the helper outlived it (AbandonProcessGroup)" test "$HELPERS_AFTER" = "$HELPERS_BEFORE"
    check "7  the next connection's daemon finds the container still running" running
    api -X DELETE "http://doze/containers/$ID?force=true" >/dev/null
    # The daemon exits idle and leaves the VM its warm window (5 s); the helper then stops the VM by itself.
    wait_pid no 30
    n=0
    while [ -n "$(ours)" ] && [ "$n" -lt 300 ]; do sleep 0.1; n=$((n + 1)); done
    check "7  with nothing running the VM sleeps and the helper exits (within 30 s)" test -z "$(ours)"
fi

# 8. Bootout.
if launchctl bootout "$TARGET"; then ok "8  launchctl bootout"; else bad "8  launchctl bootout"; fi
check "8  launchd has forgotten the job" sh -c "! launchctl print '$TARGET' >/dev/null 2>&1"
n=0
while [ -n "$(ours)" ] && [ "$n" -lt 50 ]; do sleep 0.1; n=$((n + 1)); done
check "8  no process of the test is left" test -z "$(ours)"
if [ -e "$SOCKET" ]; then
    echo "note  launchd left the socket file at bootout: an uninstall must remove it"
else
    echo "note  launchd removed the socket file at bootout"
fi

if [ "$FAILED" -gt 0 ]; then
    echo "$FAILED check(s) failed. The daemon's log:"
    tail -n 40 "$LOG" 2>/dev/null
    exit 1
fi
echo "all checks passed"
