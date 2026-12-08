#!/usr/bin/env bash
# `.doze` names for containers, end to end on this Mac, against the zone doze already serves (your ~/.doze: the network
# daemon, the resolver and the front door that your Doze app or a stack's daemon holds). For the owner to run once:
#
#   spikes/e0-containers/names/names-e2e-darwin.sh ASSETS
#
# ASSETS is an engine set built from the branch (`cargo xtask containers-assets --only helper,daemon --out DIR`, with a
# kernel and an initramfs carrying the same branch's agent beside them, listed in its manifest). No sudo, no password:
# nothing here touches /etc, launchd, the trust store or the network helper. It writes only the names its throwaway
# engine claims (in ~/.doze/names.json and names.ports.json, under that engine's pid, gone when it exits) and runs the
# engine from a folder under $TMPDIR, kept for its log.
#
# Each check prints PASS or FAIL:
#   1. `docker run -d -p PORT:80 --name web nginx` -> web.containers.doze resolves to an address of its own (198.19.x.y);
#   2. https://web.containers.doze answers through the front door, trusted (the Doze CA, no -k);
#   3. http://web.containers.doze:PORT answers (the network daemon translates the port to the engine's listener);
#   4. web asleep and its VM stopped, a lookup of the name starts the VM before any connection (pre-wake), and a
#      connection through the name answers;
#   5. a container with `--label dev.doze.ca=true` reaches https://web.containers.doze trusted, and connects to another
#      container's name and to a stack's (postgres.market.doze:5432) by connection, not only lookup;
#   6. `docker rm -f web` -> the name is gone;
#   7. a second run, then `kill -9` of the engine -> the name is no longer served.
set -uo pipefail

[[ "$(uname -s)" == Darwin ]] || { echo "macOS only"; exit 2; }
ASSETS=${1:?usage: names-e2e-darwin.sh ASSETS (doze-containersd, doze-vmm, Image, initramfs.cpio, manifest.json)}
ASSETS=$(cd "$ASSETS" && pwd)
NAMES_HOME=${DOZE_HOME:-$HOME/.doze}
PORT=${PORT:-18480}
T=$(mktemp -d /tmp/dzc-names.XXXXXX)
SOCK="$T/run/docker.sock"
ENGINE_PID=""
fails=0

pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; fails=$((fails + 1)); }
d() { DOCKER_HOST="unix://$SOCK" docker "$@"; }
resolves() { dscacheutil -q host -a name "$1" | awk '/^ip_address:/ { print $2; exit }'; }
helper() { pgrep -f "doze-vmm --run $T/run" || true; }

start_engine() {
  "$ASSETS/doze-containersd" --data "$T/data" --run "$T/run" --assets "$ASSETS" --log "$T/engine.log" \
    --names-home "$NAMES_HOME" --idle-exit-secs never --warm-secs "${1:-600}" &
  ENGINE_PID=$!
  for _ in $(seq 1 100); do [[ -S "$SOCK" ]] && break; sleep 0.1; done
}

stop_engine() {
  if [[ -n "$ENGINE_PID" ]] && kill -0 "$ENGINE_PID" 2>/dev/null; then
    d rm -f web web2 >/dev/null 2>&1
    kill "$ENGINE_PID"
    for _ in $(seq 1 100); do kill -0 "$ENGINE_PID" 2>/dev/null || break; sleep 0.1; done
  fi
  ENGINE_PID=""
  # The VM's helper outlives the daemon by design; this run's, by its exact pid.
  local h; h=$(helper); [[ -n "$h" ]] && kill $h
}
trap 'stop_engine; echo "engine log: $T/engine.log (remove $T when done)"' EXIT

echo "==> a throwaway engine in $T, names in $NAMES_HOME"
start_engine 5
d version --format '{{.Server.Version}}' | grep -q -- '-doze' || { echo "not our engine at $SOCK"; exit 1; }

d run -d -p "$PORT:80" --label dev.doze.sleep=3 --name web nginx:alpine >/dev/null || exit 1
ip=$(resolves web.containers.doze)
[[ "$ip" == 198.19.* ]] && pass "1 web.containers.doze is $ip" || fail "1 web.containers.doze resolves to '${ip:-nothing}'"

code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 20 https://web.containers.doze/ 2>"$T/curl-https.err")
[[ "$code" == 200 ]] && pass "2 https://web.containers.doze 200, trusted" || fail "2 https: $code $(cat "$T/curl-https.err")"

code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 20 "http://web.containers.doze:$PORT/")
[[ "$code" == 200 ]] && pass "3 http://web.containers.doze:$PORT 200" || fail "3 the translated port: $code"

echo "    4: waiting for web to sleep and its VM to stop (warm window 5 s)"
for _ in $(seq 1 90); do [[ -z "$(helper)" ]] && break; sleep 1; done
if [[ -n "$(helper)" ]]; then
  fail "4 the VM never stopped"
else
  dscacheutil -flushcache 2>/dev/null
  resolves web.containers.doze >/dev/null
  sleep 1
  [[ -n "$(helper)" ]] && pass "4a a lookup of the name started the VM" || fail "4a no VM after the lookup"
  code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 60 "http://web.containers.doze:$PORT/")
  [[ "$code" == 200 ]] && pass "4b a connection through the name woke web" || fail "4b waking through the name: $code"
fi

out=$(d run --rm --label dev.doze.ca=true alpine:3.20 sh -c \
  "apk add -q curl >/dev/null 2>&1; curl -sS -o /dev/null -w '%{http_code}' https://web.containers.doze/" 2>&1)
[[ "$out" == *200 ]] && pass "5a a container trusting the doze root reached https://web.containers.doze" || fail "5a: $out"
out=$(d run --rm alpine:3.20 sh -c "wget -qO- -T 10 http://web.containers.doze:$PORT/ | head -c 200" 2>&1)
[[ "$out" == *nginx* ]] && pass "5b a container reached web.containers.doze:$PORT" || fail "5b container to container: $out"
out=$(d run --rm alpine:3.20 sh -c "nc -z -w 5 postgres.market.doze 5432 && echo open" 2>&1)
[[ "$out" == *open* ]] && pass "5c a container reached postgres.market.doze:5432" || fail "5c container to a stack: $out"

d rm -f web >/dev/null
dscacheutil -flushcache 2>/dev/null
ip=$(resolves web.containers.doze)
[[ -z "$ip" ]] && pass "6 gone after rm" || fail "6 still resolves to $ip after rm"

d run -d -p "$PORT:80" --name web2 nginx:alpine >/dev/null
[[ -n "$(resolves web2.containers.doze)" ]] || fail "7 web2 never resolved"
kill -9 "$ENGINE_PID"; ENGINE_PID=""
sleep 1
dscacheutil -flushcache 2>/dev/null
ip=$(resolves web2.containers.doze)
[[ -z "$ip" ]] && pass "7 nothing stale after kill -9" || fail "7 web2.containers.doze still resolves to $ip"

echo "==> $fails failed"
[[ $fails -eq 0 ]]
