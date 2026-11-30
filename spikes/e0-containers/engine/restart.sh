#!/bin/sh
# restart.sh: our daemon and helper started again from scratch (VM stopped first, so a new agent or kernel in the
# assets is used), at normal priority (renice 0: a user's daemon would not be niced, and this script may be run
# from a niced shell). Only our run directory's processes are touched.
here=$(cd "$(dirname "$0")" && pwd); . "$here/env.sh"
"$DZC" engine stop > /dev/null 2>&1
pkill -TERM -f "doze-containers[d] .*--run $DOZE_CONTAINERS_RUN( |$)"; sleep 2
"$DZC" engine wake > /dev/null
for p in $(pgrep -f "doze-containers[d] .*--run $DOZE_CONTAINERS_RUN( |$)") $(pgrep -f "doze-vmm --run $DOZE_CONTAINERS_RUN( |$)"); do renice 0 -p "$p" > /dev/null 2>&1; done
ps -o pid=,nice=,command= -p "$(pgrep -f "doze-containers[d] .*--run $DOZE_CONTAINERS_RUN( |$)" | head -1)" | cut -c1-80
