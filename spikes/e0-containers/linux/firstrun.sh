#!/bin/bash
# firstrun.sh DOCKER_HOST [N]: postgres:16's `postgres --version`: the first run after a fresh pull (N times, the
# image removed and pulled again each time), then five warm runs. h2h section 9's row, by hand (root, Linux).
export DOCKER_HOST=$1; n=${2:-3}
P=public.ecr.aws/docker/library/postgres:16
ms() { local s=$(date +%s%N); "$@" >/dev/null 2>&1; echo $(( ($(date +%s%N)-s)/1000000 )); }
for i in $(seq $n); do
  docker rmi -f $P >/dev/null 2>&1; docker pull -q $P >/dev/null
  echo "first run after pull: $(ms docker run --rm $P postgres --version) ms"
done
for i in 1 2 3 4 5; do echo "warm run: $(ms docker run --rm $P postgres --version) ms"; done
