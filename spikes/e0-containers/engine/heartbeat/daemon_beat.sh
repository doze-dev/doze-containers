#!/bin/sh
# daemon_beat.sh: the daemon's own heartbeat (an agent `stats` every second, Kiri's) against none, helper heartbeat
# off in both: `docker run --rm alpine true` warm and after 12 s idle (heartbeat.py none@0), daemon restarted between.
here=$(cd "$(dirname "$0")/.." && pwd); . "$here/env.sh"; export DOCKER_HOST=$DOZE_DOCKER_HOST
for beat in 0 1000 0 1000; do
  pkill -TERM -f target/release/doze-containersd; sleep 1
  export DOZE_CONTAINERS_DAEMON_ARGS="--idle-exit-secs never --reclaim-idle-secs never --warm-secs 900 --heartbeat-ms $beat"
  echo "daemon heartbeat ${beat} ms"
  nice -n 10 python3 "$here/heartbeat/heartbeat.py" none@0 | grep -v up
done
uptime
