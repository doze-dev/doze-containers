#!/bin/sh
# copyab.sh ROUNDS PER: the copy row A/B over the helper's early write-out and the THP kernel, blocks of PER runs,
# variants in order then reversed, each block on a fresh VM (restart.sh). Results in work/copyab.jsonl.
gaps=$(cd "$(dirname "$0")" && pwd)
rounds=${1:-2}; per=${2:-5}
for r in $(seq $rounds); do
  if [ $((r % 2)) = 1 ]; then order="thp+flush thp-noflush nothp+flush nothp-noflush"; else order="nothp-noflush nothp+flush thp-noflush thp+flush"; fi
  for v in $order; do
    case $v in thp*) a=$HOME/.doze-engine-dev/dzg-assets;; *) a=$HOME/.doze-engine-dev/dzg-assets-nothp;; esac
    case $v in *noflush) nf=1;; *) nf=;; esac
    ( export DOZE_CONTAINERS_ASSETS=$a; [ -n "$nf" ] && export DOZE_VMM_NO_EARLY_FLUSH=1; . "$gaps/env.sh"; sh "$gaps/../engine/restart.sh" > /dev/null
      sleep 3; nice -n 10 python3 "$gaps/copybench.py" "$DOCKER_HOST" $per "$gaps/work/copyab.jsonl" $v )
    sleep 10
  done
done
