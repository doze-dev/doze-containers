#!/bin/sh
# files.sh ORDER...: the h2h's section 5 rows (engine/storage/fbench.py, n = 10 per row) for each of doze-old,
# doze-new, kiri in turn; after each, the data's allocated size on the Mac (du -sk) 10 s after the run.
# work/files-<variant>-<k>.json, sizes in work/files-du.txt.
gaps=$(cd "$(dirname "$0")" && pwd)
k=0
for v in "$@"; do
  k=$((k+1))
  case $v in
  kiri) nice -n 10 python3 "$gaps/../engine/storage/fbench.py" unix:///tmp/dzg-$(id -u)/kiri.sock "$gaps/work/files-$v-$k.json" > /dev/null 2>&1
        sleep 10; echo "$k $v $(du -sk $HOME/.doze-engine-dev/dzg-kiri/data | cut -f1) kB" >> "$gaps/work/files-du.txt";;
  doze-*) a=$HOME/.doze-engine-dev/dzg-assets; [ $v = doze-new ] && a=$HOME/.doze-engine-dev/dzg-assets-new
     ( export DOZE_CONTAINERS_ASSETS=$a; . "$gaps/env.sh"; sh "$gaps/../engine/restart.sh" > /dev/null; sleep 3
       nice -n 10 python3 "$gaps/../engine/storage/fbench.py" "$DOCKER_HOST" "$gaps/work/files-$v-$k.json" > /dev/null 2>&1
       sleep 10; echo "$k $v $(du -sk $DOZE_CONTAINERS_DATA/vm | cut -f1) kB" >> "$gaps/work/files-du.txt" );;
  esac
  sleep 10
done
