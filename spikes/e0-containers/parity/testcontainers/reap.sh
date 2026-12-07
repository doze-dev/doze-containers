#!/bin/bash
# reap.sh REAP_BINARY: runs it (a container and a network left behind) and times how long Ryuk takes to remove
# them, and itself. DOCKER names the command.
D=${DOCKER:-docker}
ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
read -r session cid net < <("$1" 2>/dev/null | tail -1)
t0=$(ms)
echo "session $session container ${cid:0:12} network $net"
echo "left: $($D ps -a --filter label=org.testcontainers.sessionId=$session -q | wc -l | tr -d ' ') containers (with Ryuk)"
for _ in $(seq 1 600); do
  n=$($D ps -a --filter label=org.testcontainers.sessionId=$session -q | wc -l | tr -d ' ')
  nn=$($D network ls --filter name=$net -q | wc -l | tr -d ' ')
  [ "$n" = 0 ] && [ "$nn" = 0 ] && { echo "PASS  reaped: no container, no network, no Ryuk after $(( $(ms) - t0 )) ms"; exit 0; }
  sleep 0.1
done
echo "FAIL  after 60 s: $n containers, $nn networks: $($D ps -a --filter label=org.testcontainers.sessionId=$session --format '{{.Names}} {{.Status}}')"; exit 1
