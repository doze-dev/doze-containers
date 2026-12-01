#!/bin/bash
# pullrow.sh DOCKER_HOST [N]: h2h section 9's pull row by hand (root, Linux): postgres:16 removed, then pulled cold
# from public.ecr.aws, N times (default 3), each beside the link's floor measured just before it (pullfloor.py,
# 4 connections, largest first, bytes thrown away). Waits 20 s between pulls (ECR's anonymous rate limit).
export DOCKER_HOST=$1; n=${2:-3}; here=$(cd "$(dirname "$0")" && pwd)
P=public.ecr.aws/docker/library/postgres:16
for i in $(seq $n); do
  docker rmi -f $P >/dev/null 2>&1
  python3 -I "$here/pullfloor.py" docker/library/postgres:16 4
  s=$(date +%s%N); docker pull -q $P >/dev/null; echo "engine pull: $(( ($(date +%s%N)-s)/1000000 )) ms"
  sleep 20
done
