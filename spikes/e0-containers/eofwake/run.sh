#!/bin/sh
# Interleaved runs of every wait kind, so each sees the same machine state.
# usage: run.sh CYCLES SECONDS ORDER MINBYTES MAXBYTES [PAIRS] [CHURN] > log
# Pauses while the 1-minute load average is 4 or more.
cd "$(dirname "$0")"
export EOFWAKE_DIR="$PWD"
cycles=$1 secs=$2 order=$3 minb=$4 maxb=$5 pairs=${6:-4} churn=${7:-0}
i=0
while [ $i -lt "$cycles" ]; do
  for kind in accept pair; do
    for mode in read poll kqclear kqlevel select; do
      while :; do
        load=$(sysctl -n vm.loadavg | awk '{print $2}')
        awk -v l="$load" 'BEGIN{exit !(l < 4)}' && break
        echo "# load $load, pausing" >&2; sleep 20
      done
      MINBYTES=$minb nice -n 10 ./eofwake $mode $kind "$secs" "$pairs" 200 "$order" "$maxb" "$churn" 2>>misses.log
    done
  done
  i=$((i + 1))
done
