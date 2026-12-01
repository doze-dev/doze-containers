#!/bin/bash
# trace-run.sh [N] [IDLE]: N warm `docker run --rm alpine true` (default 5), IDLE seconds apart (default 0), with
# the daemon's request trace on (DOZE_CONTAINERS_TRACE=1, a runtime drop-in removed at the end); prints each run's
# wall time and the daemon's trace of the last run: every Docker API request and agent request, when and how long.
n=${1:-5}; idle=${2:-0}
d=/run/systemd/system/doze-containers.service.d; mkdir -p $d
printf '[Service]\nEnvironment=DOZE_CONTAINERS_TRACE=1 DOZE_CONTAINERS_STAGES=1\nExecStart=\nExecStart=/usr/local/lib/doze-containers/doze-containersd --inherit --idle-exit-secs never\n' > $d/trace.conf
systemctl daemon-reload; systemctl stop doze-containers.service 2>/dev/null; systemctl start doze-containers.socket
export DOCKER_HOST=unix:///run/doze-containers/docker.sock
A=public.ecr.aws/docker/library/alpine:3.20
docker run --rm $A true
for i in $(seq $n); do sleep $idle; s=$(date +%s%N); docker run --rm $A true; echo "run $i: $(( ($(date +%s%N)-s)/1000 )) us"; done
sleep 0.5
journalctl -u doze-containers --no-pager -o cat | grep -E '^trace|start stages' | tail -${TAIL:-14}
rm -f $d/trace.conf; systemctl daemon-reload
