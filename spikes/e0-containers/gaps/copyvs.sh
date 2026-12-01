#!/bin/sh
# copyvs.sh PER ORDER...: the copy row, blocks of PER runs, for each of ORDER: doze-old (out/assets as of the h2h
# rerun), doze-new (this pass's agent), kiri. Results in work/copyvs.jsonl.
gaps=$(cd "$(dirname "$0")" && pwd)
per=$1; shift
for v in "$@"; do
  case $v in
  kiri) nice -n 10 python3 "$gaps/copybench.py" unix:///tmp/dzg-$(id -u)/kiri.sock $per "$gaps/work/copyvs.jsonl" kiri;;
  doze-*) a=$HOME/.doze-engine-dev/dzg-assets; [ $v = doze-new ] && a=$HOME/.doze-engine-dev/dzg-assets-new
     ( export DOZE_CONTAINERS_ASSETS=$a; . "$gaps/env.sh"; sh "$gaps/../engine/restart.sh" > /dev/null; sleep 3
       nice -n 10 python3 "$gaps/copybench.py" "$DOCKER_HOST" $per "$gaps/work/copyvs.jsonl" $v );;
  esac
  sleep 10
done
