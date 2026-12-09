#!/usr/bin/env bash
# pass.sh OUT SET TAG [doze daemon flags]: one whole pass of docs/compare/colima.md, Colima and two doze engines side
# by side, sampled together so that all three see the same machine. Colima runs at its defaults (or whatever
# `colima start` is given in COLIMA_FLAGS); the doze engines take the flags given here (none: doze's defaults).
#   doze `TAG-sleep`  the workload with dev.doze.sleep=120 (a stack's default idle time)
#   doze `TAG-awake`  the same workload with no label: an ad-hoc container never sleeps
# Writes OUT/TAG-*.jsonl (sample.ts), OUT/TAG-first.jsonl, OUT/TAG-cold.jsonl, OUT/TAG-disk.jsonl. About 45 minutes.
# Ends with every engine stopped; the doze folders /tmp/dzb-TAG-* and the Colima profile stay for the next pass
# (remove them with `rm -rf /tmp/dzb-TAG-*` and `colima delete -p dozebench -f --data`).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
OUT=${1:?OUT}; SET=${2:?SET}; TAG=${3:?TAG}; shift 3
B="$here/bench.sh"
A=$TAG-sleep W=$TAG-awake
ENG=(colima:dozebench "doze:/tmp/dzb-$A" "doze:/tmp/dzb-$W")
sample() { bun "$here/sample.ts" --out "$OUT/$TAG-$1.jsonl" --label "$1" --secs "$2" --every 10 "${ENG[@]}"; }
log() { echo "$(date +%H:%M:%S) $*"; }
mkdir -p "$OUT"
uptime >"$OUT/$TAG-uptime.txt"

log "up"
"$B" colima-up ${COLIMA_FLAGS:-} >/dev/null 2>&1 || { log "colima did not start"; exit 1; }
"$B" doze-up "$A" "$SET" "$@" && "$B" doze-up "$W" "$SET" "$@" || exit 1
for e in colima "$A" "$W"; do "$B" pull "$e" || { log "pull $e failed"; exit 1; }; done

log "s0: doze daemons before any VM (120 s)"
sample s0-daemon-only 120
for e in colima "$A" "$W"; do
  if [[ $e == colima ]]; then docker --context colima-dozebench run --rm hello-world >/dev/null
  else DOCKER_HOST="unix:///tmp/dzb-$e/run/docker.sock" docker run --rm hello-world >/dev/null; fi
done
log "s1: VMs up, no containers (300 s)"
sample s1-idle-empty 300

log "workload"
"$B" workload colima 18081 && "$B" workload "$A" 18082 sleep && "$B" workload "$W" 18083 || exit 1
log "s2: three containers idle, minutes 0-5"
sample s2-idle-3 300
log "minutes 5-10"
sample s2b-idle-3-min5 300
log "s3: minutes 10-15"
sample s3-idle-3-min10 300

log "first request after idle, then four more after each sleep of $A"
{ "$B" first colima 18081; "$B" first "$A" 18082; "$B" first "$W" 18083; } >>"$OUT/$TAG-first.jsonl"
for _ in 1 2 3 4; do
  for _ in $(seq 1 120); do
    st=$(DOCKER_HOST="unix:///tmp/dzb-$A/run/docker.sock" docker inspect -f '{{index .Config.Labels "dev.doze.state"}}' bench-web 2>/dev/null)
    [[ $st == sleeping ]] && break; sleep 5
  done
  { "$B" first colima 18081; "$B" first "$A" 18082; "$B" first "$W" 18083; } >>"$OUT/$TAG-first.jsonl"
done
for e in colima "$A" "$W"; do "$B" disk "$e"; done | sed 's/}$/,"when":"workload"}/' >>"$OUT/$TAG-disk.jsonl"

log "stop everything"
for e in colima "$A" "$W"; do "$B" clear "$e"; done
"$B" colima-down >/dev/null 2>&1; "$B" doze-down "$A"; "$B" doze-down "$W"
log "s6: engines stopped (60 s)"
sample s6-stopped 60
for e in colima "$A" "$W"; do "$B" disk "$e"; done | sed 's/}$/,"when":"stopped"}/' >>"$OUT/$TAG-disk.jsonl"

log "cold starts: engine stopped -> hello-world answered (5 each)"
"$B" cold colima 5 "" ${COLIMA_FLAGS:-} >>"$OUT/$TAG-cold.jsonl"
"$B" colima-down >/dev/null 2>&1
"$B" cold "$A" 5 "$SET" "$@" >>"$OUT/$TAG-cold.jsonl"
"$B" doze-down "$A"
uptime >>"$OUT/$TAG-uptime.txt"
log "done"
