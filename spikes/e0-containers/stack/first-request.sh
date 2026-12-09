#!/usr/bin/env bash
# A doze stack's container asleep, then a request through doze's front listener: the first must be answered (200), not
# closed. Everything in a sandbox home (doze.hcl's `home`) with a throwaway engine there; nothing of ~/.doze is touched.
#
#   spikes/e0-containers/stack/first-request.sh ASSETS DOZE    (DOZE: a `doze` built from doze-dev/doze main)
set -uo pipefail
ASSETS=$1; DOZE=$2; PORT=${PORT:-18610}
H=$(mktemp -d /tmp/dzw.XXXX); P="$H/proj"; mkdir -p "$P" "$H/containers"
"$ASSETS/doze-containersd" --data "$H/containers/data" --run "$H/containers/run" --assets "$ASSETS" --log "$H/engine.log" --no-names --idle-exit-secs never & EP=$!
cleanup() { (cd "$P" && "$DOZE" down >/dev/null 2>&1); kill $EP 2>/dev/null; sleep 2; h=$(pgrep -f "doze-vmm --run $H/containers/run"); [[ -n "$h" ]] && kill $h; echo "dir $H"; }
trap cleanup EXIT
for _ in $(seq 1 100); do [[ -S "$H/containers/run/engine.sock" ]] && break; sleep 0.1; done
ls "$H/containers/run/" | tr '\n' ' '; echo
cat > "$P/doze.hcl" <<HCL
stack = "late"
home  = "$H"

container "web" {
  image     = "nginx:alpine"
  port      = 80
  host_port = $PORT
  sleep     = "3s"
  command   = ["sh", "-c", "sleep 2; exec nginx -g 'daemon off;'"]
}
HCL
cd "$P"
"$DOZE" up -y 2>&1 | tail -3
for _ in $(seq 1 60); do "$DOZE" status 2>/dev/null | grep -q "web.*asleep" && break; sleep 1; done
"$DOZE" status 2>&1 | grep web
for n in 1 2; do
  curl -sS -o /dev/null -w "request $n: %{http_code} in %{time_total}s\n" --max-time 30 http://127.0.0.1:$PORT/ 2>&1
  [[ $n == 1 ]] && sleep 3
  for _ in $(seq 1 60); do "$DOZE" status 2>/dev/null | grep -q "web.*asleep" && break; sleep 1; done
done
