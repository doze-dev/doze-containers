#!/bin/bash
# proxies.sh on|off|kill [NICE] [extra daemon args]: put tsproxy.py on every hop of OUR engine, or take them away.
#   front:   RUN/front.sock          -> RUN/docker.sock           (docker CLI -> daemon)
#   control: RUN/agent-control.sock  -> RUN/agent-control.real    (daemon -> helper, the one control connection)
#   streams: RUN/agent-streams.sock  -> RUN/agent-streams.real    (daemon -> helper, one per process stream)
# How: the running daemon is stopped (it hands the VM to the helper, which keeps it), the helper's sockets are
# renamed, the proxies listen at the old names, and a new daemon takes the VM over through them.
set -e
source "$(dirname "$0")/env.sh"
R=$DOZE_CONTAINERS_RUN; L=$WORK/proxy; mkdir -p "$L"
kill_daemon() {
  pkill -TERM -f "doze-containersd --data $DOZE_CONTAINERS_DATA" || true
  for _ in $(seq 50); do pgrep -f "doze-containersd --data $DOZE_CONTAINERS_DATA" >/dev/null || break; sleep 0.2; done
}
case "$1" in
kill)
  # the proxies only, and the moved sockets (for a VM that is gone)
  pkill -f "tsproxy.py $R/" || true
  rm -f $R/agent-control.real $R/agent-streams.real $R/front.sock
  exit 0
  ;;
on)
  NICE=${2:-0}; shift 2 || shift $#; EXTRA=("$@")
  kill_daemon
  pkill -f "tsproxy.py $R/" || true
  [ -S $R/agent-control.real ] || mv $R/agent-control.sock $R/agent-control.real
  [ -S $R/agent-streams.real ] || mv $R/agent-streams.sock $R/agent-streams.real
  for p in "front.sock docker.sock front" "agent-control.sock agent-control.real control" "agent-streams.sock agent-streams.real streams"; do
    read -r a b c <<<"$p"
    nohup python3 "$IDLE/tsproxy.py" "$R/$a" "$R/$b" "$L/$c.log" >/dev/null 2>&1 &
  done
  sleep 0.5
  python3 "$IDLE/ctl.py" doze-up --nice "$NICE" -- "${EXTRA[@]}"
  ;;
off)
  kill_daemon
  pkill -f "tsproxy.py $R/" || true
  sleep 0.3
  [ -S $R/agent-control.real ] && mv $R/agent-control.real $R/agent-control.sock
  [ -S $R/agent-streams.real ] && mv $R/agent-streams.real $R/agent-streams.sock
  rm -f $R/front.sock
  python3 "$IDLE/ctl.py" doze-up --nice "${2:-0}"
  ;;
esac
python3 "$IDLE/ctl.py" ps
