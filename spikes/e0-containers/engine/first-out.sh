#!/bin/bash
# first-out.sh [BOOTS]: the first container after each VM boot reaches the internet at once. For each boot: wait
# until the VM is asleep, then `docker run` one container that fetches Alpine's package index over HTTPS (`apk
# update`, as the first `apk add` of a Dockerfile or a shell does) and prints the VM's uptime as it begins; then a
# plain `docker run --rm alpine true` cold start, timed, after the next sleep. One line per boot; PASS when every
# fetch worked. Needs an engine started with a short warm window (`--warm-secs 5`) so that it sleeps between
# boots; uses whatever DOCKER_HOST is set, and DZC (the engine's test client) to see the VM asleep.
set -u
boots=${1:-20}; D=${DOCKER:-docker}; A=public.ecr.aws/docker/library/alpine:3.20
: "${DZC:?DZC must name dzc-test, the test client of the engine}"
ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
asleep() { for _ in $(seq 1 600); do "$DZC" engine status 2>/dev/null | grep -q '"vm": "asleep"' && return 0; sleep 0.2; done; return 1; }
$D pull -q $A >/dev/null
fails=0; colds=""
probe='u=$(cut -d" " -f1 /proc/uptime); r=$(timeout 60 apk update 2>&1 | tail -1); echo "uptime $u: $r"'
for i in $(seq 1 "$boots"); do
  asleep || { echo "boot $i: the VM did not sleep"; exit 2; }
  t0=$(ms)
  out=$($D run --rm $A sh -c "$probe")
  t1=$(ms)
  if printf %s "$out" | grep -q "OK:"; then s=ok; else s=FAILED; fails=$((fails+1)); fi
  asleep || exit 2
  c0=$(ms); $D run --rm $A true; c1=$(ms); colds="$colds $((c1 - c0))"
  echo "boot $i: $s ($((t1 - t0)) ms for the run) $out; cold start $((c1 - c0)) ms"
done
sorted=$(echo $colds | tr " " "\n" | sort -n); n=$(echo "$sorted" | wc -l | tr -d " "); mid=$(( (n + 1) / 2 ))
echo "cold start (docker run --rm alpine true from a VM asleep): min $(echo "$sorted" | head -1) median $(echo "$sorted" | sed -n "${mid}p") max $(echo "$sorted" | tail -1) ms"
if [ "$fails" = 0 ]; then echo "PASS  $boots of $boots first containers reached the internet"; else echo "FAIL  $fails of $boots first containers did not"; exit 1; fi
