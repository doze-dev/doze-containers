#!/bin/sh
# garbage.sh ROUNDS PER: with the old agent (no trim of its own), the copy row on a data image that holds 20 GiB of
# deleted, untrimmed blocks ("dirty") against the same after a trim ("trimmed"). work/garbage.jsonl.
gaps=$(cd "$(dirname "$0")" && pwd)
export DOZE_CONTAINERS_ASSETS=$HOME/.doze-engine-dev/dzg-assets; . "$gaps/env.sh"
A=public.ecr.aws/docker/library/alpine:3.20; img=$DOZE_CONTAINERS_DATA/vm/data.img
sh "$gaps/../engine/restart.sh" > /dev/null; sleep 3
for r in $(seq ${1:-2}); do
  docker volume create gb > /dev/null
  docker run --rm -v gb:/v $A sh -c 'for i in $(seq 20); do dd if=/dev/zero of=/v/f$i bs=1M count=1024 2>/dev/null; done; sync; rm /v/f*; sync'
  docker volume rm gb > /dev/null; echo "dirty: du $(du -k $img | cut -f1) kB"
  nice -n 10 python3 "$gaps/copybench.py" "$DOCKER_HOST" ${2:-5} "$gaps/work/garbage.jsonl" dirty
  docker volume create gb > /dev/null; docker run --rm --privileged -v gb:/v $A fstrim /v; docker volume rm gb > /dev/null
  echo "trimmed: du $(du -k $img | cut -f1) kB"
  nice -n 10 python3 "$gaps/copybench.py" "$DOCKER_HOST" ${2:-5} "$gaps/work/garbage.jsonl" trimmed
done
