#!/usr/bin/env bash
# The engine daemon's memory around pulls, on this Mac: a throwaway engine under /tmp (its own data, run and log; no
# VM, no names, no registry port), its phys_footprint before, at the peak during each pull, right after, and at the
# waits after the last (default 1, 5 and 10 minutes). Nothing of yours is touched; docker speaks to the throwaway
# engine's socket only.
#
#   spikes/e0-containers/pullmem/pull-footprint.sh DAEMON IMAGE...
#   WAITS="60 240 300" EXTRA="--stream-min-mb 100000" spikes/e0-containers/pullmem/pull-footprint.sh ...
#
# phys_footprint is what Activity Monitor's Memory column shows. On macOS 27 the allocator keeps a freed page dirty
# for minutes, so "right after" is the pull's peak more than what it still holds; the last wait is what stays.
# Results of 9 Dec 2026: docs/port/containers/WEIGHT.md.
set -uo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo "macOS only"; exit 2; }
DAEMON=${1:?usage: pull-footprint.sh DAEMON IMAGE...}; shift
T=$(mktemp -d /tmp/dzc-pullmem-doze.XXXXXX)
SOCK="$T/run/docker.sock"
mkdir -p "$T/assets"
# shellcheck disable=SC2086
"$DAEMON" --data "$T/data" --run "$T/run" --assets "$T/assets" --log "$T/engine.log" \
  --no-names --idle-exit-secs never --registry-port off ${EXTRA:-} &
PID=$!
trap 'kill $PID 2>/dev/null; wait $PID 2>/dev/null; rm -rf "$T"' EXIT
for _ in $(seq 1 100); do [[ -S "$SOCK" ]] && break; sleep 0.1; done
mb() { footprint -f bytes --noCategories "$PID" 2>/dev/null |
  awk '/Footprint:/ { for (i = 1; i <= NF; i++) if ($i == "Footprint:") { printf "%.1f\n", $(i + 1) / 1048576; exit } }'; }
note() { echo "$(date +%T) $1: ${2:-$(mb)} MB"; }
sleep 2
note idle
for img in "$@"; do
  (while kill -0 "$PID" 2>/dev/null; do mb; sleep 0.5; done) > "$T/samples" &
  SAMPLER=$!
  t0=$SECONDS
  DOCKER_HOST="unix://$SOCK" docker pull -q "$img" > /dev/null || echo "pull $img failed"
  kill $SAMPLER 2>/dev/null; wait $SAMPLER 2>/dev/null
  note "peak during $img ($((SECONDS - t0)) s)" "$(sort -n "$T/samples" | tail -1)"
  note "after $img"
done
for w in ${WAITS:-60 240 300}; do sleep "$w"; note "+$w s"; done
