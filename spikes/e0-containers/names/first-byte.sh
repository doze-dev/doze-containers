#!/usr/bin/env bash
# A name's lookup to its first byte after the container slept, before and after names for every container (decision
# 0023), on this Mac with a throwaway engine and a throwaway zone: nothing of ~/.doze, the network daemon or the
# trust store is touched.
#
#   spikes/e0-containers/names/first-byte.sh ASSETS ZONE [ROUNDS]
#
# ASSETS: an engine set built from the branch (helper, daemon, kernel and an initramfs with the branch's agent).
# ZONE: doze-names' `zone` example (`cargo build -p doze-names --example zone`), which serves a home's resolver and
# front door on the ports it is given. ROUNDS: sleeps per case (5).
#
# Cases, each a container that sleeps after 3 s idle, its VM stopping after 5 s warm:
#   before  `-p PORT:80`, as names worked until now (the front door to the published port);
#   first   no `-p`: the first connection through the name, which finds the web port;
#   cached  no `-p`, later sleeps: the web port already known.
# Each round: wait for the VM to stop, ask the zone's resolver for the name (the lookup starts the VM early), then GET
# through the front door; the time is from the lookup to the response's first byte. Prints each and the median.
set -uo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo "macOS only"; exit 2; }
ASSETS=$(cd "${1:?usage: first-byte.sh ASSETS ZONE [ROUNDS]}" && pwd)
ZONE=${2:?usage: first-byte.sh ASSETS ZONE [ROUNDS]}
ROUNDS=${3:-5}
T=$(mktemp -d /tmp/dzc-n2m.XXXXXX)
SOCK="$T/run/docker.sock"; HOME_Z="$T/zone"; DNS=15353; FRONT=18480; PORT=18481
ENGINE_PID=""; ZONE_PID=""
d() { DOCKER_HOST="unix://$SOCK" docker "$@"; }
helper() { pgrep -f "doze-vmm --run $T/run" || true; }
now_ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time*1000'; }
stop() {
  [[ -n "$ENGINE_PID" ]] && { d rm -f pub plain >/dev/null 2>&1; kill "$ENGINE_PID" 2>/dev/null; }
  local h; h=$(helper); [[ -n "$h" ]] && kill $h
  [[ -n "$ZONE_PID" ]] && kill "$ZONE_PID" 2>/dev/null
  echo "logs: $T (remove when done)"
}
trap stop EXIT

mkdir -p "$HOME_Z"
"$ZONE" "$HOME_Z" "127.0.0.1:$DNS" "127.0.0.1:$FRONT" > "$T/zone.log" 2>&1 & ZONE_PID=$!
"$ASSETS/doze-containersd" --data "$T/data" --run "$T/run" --assets "$ASSETS" --log "$T/engine.log" \
  --names-home "$HOME_Z" --idle-exit-secs never --warm-secs 5 & ENGINE_PID=$!
for _ in $(seq 1 100); do [[ -S "$SOCK" ]] && break; sleep 0.1; done
d version --format '{{.Server.Version}}' | grep -q -- '-doze' || { echo "not our engine at $SOCK"; exit 1; }

round() { # name: one sleep, one lookup, one GET; prints the milliseconds
  for _ in $(seq 1 120); do [[ -z "$(helper)" ]] && break; sleep 0.5; done
  local t0 t1
  t0=$(now_ms)
  dig +short +tries=1 +time=2 -p "$DNS" @127.0.0.1 "$1" >/dev/null
  curl -s -o /dev/null --max-time 60 -H 'Accept: text/html' --resolve "$1:$FRONT:127.0.0.1" "http://$1:$FRONT/"
  t1=$(now_ms)
  echo $((t1 - t0))
}
median() { sort -n | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}'; }

d run -d -p "$PORT:80" --label dev.doze.sleep=3 --name pub nginx:alpine >/dev/null
before=$(for _ in $(seq 1 "$ROUNDS"); do round pub.containers.doze; done)
d rm -f pub >/dev/null
d run -d --label dev.doze.sleep=3 --name plain nginx:alpine >/dev/null
first=$(round plain.containers.doze)
cached=$(for _ in $(seq 1 "$ROUNDS"); do round plain.containers.doze; done)

echo "before (published port), ms: $(echo $before)  median $(echo "$before" | tr ' ' '\n' | median)"
echo "first (no -p, web port found), ms: $first"
echo "cached (no -p), ms: $(echo $cached)  median $(echo "$cached" | tr ' ' '\n' | median)"
grep -h 'web port' "$T/engine.log" | head -3
