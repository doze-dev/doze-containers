#!/bin/sh
# night.sh: the --no-net runs of the night of 30 Nov, one after another (no NAT VM anywhere: every daemon is started
# with --no-net, so every VM has no network device). Each step's output goes to out/night/<step>.out with uptime
# before and after. STEPS="firstrun commit" runs only those. At most one VM start per 10 s (lostexit.py spaces its own). nice -n 10 throughout.
set -u
here=$(cd "$(dirname "$0")" && pwd); . "$here/env.sh"
export DOCKER_HOST=$DOZE_DOCKER_HOST
export DOZE_CONTAINERS_DAEMON_ARGS="--no-net --idle-exit-secs never"
export CARGO_BUILD_JOBS=4
out="$here/out/night"; mkdir -p "$out"
trap 'pkill -P $$ 2>/dev/null' EXIT INT TERM
step() { name=$1; shift; echo "== $name $(date +%H:%M:%S)"; { uptime; nice -n 10 "$@"; echo "exit $?"; uptime; } > "$out/$name.out" 2>&1; tail -3 "$out/$name.out"; }
restart() { pkill -TERM -f "target/release/doze-containersd --data $DOZE_CONTAINERS_DATA" ; sleep 2; "$DZC" engine status >/dev/null; }

want() { [ -z "${STEPS:-}" ] || echo " $STEPS " | grep -q " $1 "; }
want agent && step agent sh -c "'$here/build-agent.sh' && cp '$here/out/initramfs.cpio' '$here/out/assets/initramfs.cpio' && cat '$here/out/agent.rev'"
"$DZC" engine stop >/dev/null 2>&1; restart; sleep 10
want pull && step pull python3 "$here/pullbench.py" 1 3 4 6
restart
want firstrun && step firstrun python3 "$here/layers/firstrun.py"
want smallfiles && step smallfiles python3 "$here/layers/smallfiles.py"
want fileevents && step fileevents python3 "$here/night_fileevents.py"
want commit && step commit python3 "$here/night_commit.py"
want lostexit && step lostexit python3 "$here/lostexit.py" 200
echo "== done $(date +%H:%M:%S)"
