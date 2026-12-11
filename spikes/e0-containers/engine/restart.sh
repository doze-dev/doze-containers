#!/bin/sh
# restart.sh: our daemon and helper started again from scratch (VM stopped first, so a new agent or kernel in the
# assets is used), at normal priority (renice 0: a user's daemon would not be niced, and this script may be run
# from a niced shell). Only our run directory's processes are touched. The directories are env.sh's: the W3 layout
# under DOZE_HOME (else ~/.doze), unless DOZE_CONTAINERS_DATA/RUN name others; extra daemon flags (such as
# `--idle-exit-secs never`) come from DOZE_CONTAINERS_DAEMON_ARGS.
here=$(cd "$(dirname "$0")" && pwd); . "$here/env.sh"
"$DZC" engine stop > /dev/null 2>&1
pkill -TERM -f "doze-containers[d] .*--run $DOZE_CONTAINERS_RUN( |$)"; sleep 2
# The helper (and its VM) of this run directory too: a daemon that exited idle leaves it running warm, and an
# older dzc-test's `engine stop` did not stop it. SIGTERM is its graceful stop (3 s); KILL after 8 s.
helper="doze-vm[m] --run $DOZE_CONTAINERS_RUN( |$)"
if pgrep -f "$helper" > /dev/null; then
  pkill -TERM -f "$helper"
  n=0; while pgrep -f "$helper" > /dev/null && [ $n -lt 80 ]; do sleep 0.1; n=$((n+1)); done
  pkill -KILL -f "$helper" 2> /dev/null
fi
"$DZC" engine wake > /dev/null
for p in $(pgrep -f "doze-containers[d] .*--run $DOZE_CONTAINERS_RUN( |$)") $(pgrep -f "doze-vm[m] --run $DOZE_CONTAINERS_RUN( |$)"); do renice 0 -p "$p" > /dev/null 2>&1; done
ps -o pid=,nice=,command= -p "$(pgrep -f "doze-containers[d] .*--run $DOZE_CONTAINERS_RUN( |$)" | head -1)" | cut -c1-80
echo "data $DOZE_CONTAINERS_DATA, run $DOZE_CONTAINERS_RUN, log $DOZE_CONTAINERS_LOG"
