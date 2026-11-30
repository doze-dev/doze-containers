#!/bin/sh
# final.sh: the full clean rerun on one build, one thing at a time, nothing else of ours running. Each step's output
# is in out/final2/<step>.out with uptime before and after; a summary line per step in out/final2/summary.txt.
set -u
here=$(cd "$(dirname "$0")" && pwd); . "$here/env.sh"; repo=$(cd "$here/../../.." && pwd)
export DOCKER_HOST=$DOZE_DOCKER_HOST
unset DOZE_CONTAINERS_DAEMON_ARGS
out="$here/out/final2"; rm -rf "$out"; mkdir -p "$out"
trap 'pkill -P $$ 2>/dev/null' EXIT INT TERM
# Measurements run the daemon, the helper and the measuring client at normal priority (`measure`); builds, the soak
# and load at `nice -n 10` (`step`). Start this from a shell that is not niced (zsh: setopt NO_BG_NICE).
measure() { name=$1; shift; echo "== $name $(date +%H:%M:%S)" | tee -a "$out/summary.txt"; { uptime; "$@"; echo "exit $?"; uptime; } > "$out/$name.out" 2>&1; tail -4 "$out/$name.out" >> "$out/summary.txt"; }
step() { name=$1; shift; echo "== $name $(date +%H:%M:%S)" | tee -a "$out/summary.txt"; { uptime; nice -n 10 "$@"; echo "exit $?"; uptime; } > "$out/$name.out" 2>&1; tail -4 "$out/$name.out" >> "$out/summary.txt"; }
fresh() { "$here/restart.sh" >> "$out/priority.txt"; }
step unit sh -c "cd '$repo' && cargo test -j 4 -p doze-containers -p doze-oci -p doze-containers-proto 2>&1 | grep -E 'test result|panicked|FAILED'"
fresh; step battery sh "$here/battery.sh"
fresh; step differential python3 "$here/differential.py"
fresh; step replay python3 "$here/replay.py"
step soak sh -c "KILLS=30 python3 '$here/soak.py' 10"
fresh; measure ports python3 "$here/ports.py" throughput
fresh; measure h2hports python3 "$here/h2hports.py"
measure gates python3 "$here/gates.py"
echo "== done $(date +%H:%M:%S)" | tee -a "$out/summary.txt"
