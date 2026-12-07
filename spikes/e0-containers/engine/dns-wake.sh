#!/bin/bash
# dns-wake.sh: the first DNS lookups after a wake of the VM (macOS). N times: wait until the engine's VM sleeps,
# then run a container that asks for a name 15 times from the VM's first moments, and print any lookup slower
# than 0.5 s or with no address. One line per wake; "slow: none" is the result wanted. Bash 3.2.
#
#   DOCKER_HOST=unix://<RUN>/docker.sock spikes/e0-containers/engine/dns-wake.sh 20
#   NET=<user network> ... dns-wake.sh 20          # the same on a user-defined network (the embedded DNS server)
#
# Start the engine with a short warm window (--warm-secs 3) so that the VM sleeps between runs. Needs alpine:3.20.
set -u
: "${DOCKER_HOST:?set DOCKER_HOST to the engine socket}"
case "$(docker version --format '{{.Server.Version}}' 2>&1)" in
  *-doze.*) ;;
  *) echo "dns-wake.sh: DOCKER_HOST is not a doze-containers engine"; exit 2 ;;
esac
RUN=$(dirname "${DOCKER_HOST#unix://}")
N=${1:-5}; NAME=${DNS_NAME:-registry-1.docker.io}
for i in $(seq 1 "$N"); do
  while ps -eo args | grep -F -- "--run $RUN " | grep -q doze-vmm; do sleep 1; done
  out=$(docker run --rm --network "${NET:-bridge}" alpine:3.20 sh -c "for q in \$(seq 1 15); do a=\$(cut -d' ' -f1 /proc/uptime); r=\$(nslookup -type=a $NAME 2>&1 | grep -cE '^Address: [0-9]'); b=\$(cut -d' ' -f1 /proc/uptime); echo \"\$a \$b \$r\"; done" 2>&1)
  slow=$(echo "$out" | awk '{ if ($2-$1 > 0.5 || $3 == 0) printf "%s+%.2fs(ok=%s) ", $1, $2-$1, $3 }')
  echo "wake $i: first lookup at VM uptime $(echo "$out" | head -1 | cut -d' ' -f1) s; slow: ${slow:-none}"
done
