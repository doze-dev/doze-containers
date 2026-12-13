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
#   6. `docker rm -f web` -> the zone's resolver no longer answers the name, and this Mac's cache lets it go within
#      the answer's 10 s TTL (`dscacheutil -flushcache` without root does not empty mDNSResponder's cache);
#   7. a second run, then `kill -9` of the engine -> the same.
#   8. names for every container (decision 0023): a container with no -p is named and reached by http and https
#      (its web port found), `db.containers.doze:5432` with no -p, an https-only container, a label's name, a
#      refused label name (shop.doze), `dev.doze.names=off`, the index at containers.doze (exact: a typo stays
#      unknown) and its page. 8c, 8e, 8f and 8j need a doze whose front door has the index and TLS routes
#      (doze#277) holding the front door: the app or a stack daemon of that build. 8k: a port the container
#      never exposed, found listening, answers at its name.
#   9. UDP (decision 0026): a container to a stack's name (9a, with UDP_NAME set: a stack serving a UDP echo), to the
#      Mac's loopback (9b, a bun echo this script starts on 127.0.0.1:UDP_PORT), to another container's
#      `.containers.doze` UDP port (9c); the Mac to a container's UDP port by name (9d); an unregistered port refused at
#      once (9e, and 9e' for nothing listening on the Mac's loopback). 9a and 9c to 9e need doze's network daemon to
#      carry UDP (doze#340, #342). Needs `bun` on PATH.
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
# Fresh names each run: macOS keeps a "no such name" for about 75 s whatever the negative TTL (measured 9 Dec), so
# a run within a minute or so of the last would find web.containers.doze still unknown.
WEB=web-$$ WEB2=web2-$$

pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; fails=$((fails + 1)); }
d() { DOCKER_HOST="unix://$SOCK" docker "$@"; }
resolves() { dscacheutil -q host -a name "$1" | awk '/^ip_address:/ { print $2; exit }'; }
# The zone's own resolver, asked directly (where /etc/resolver/doze points), past this Mac's cache.
ZONE_NS=$(awk '/^nameserver/ { print $2; exit }' /etc/resolver/doze 2>/dev/null)
ZONE_PORT=$(awk '/^port/ { print $2; exit }' /etc/resolver/doze 2>/dev/null)
served() { dig +short +time=2 +tries=1 @"${ZONE_NS:-127.0.0.1}" -p "${ZONE_PORT:-53}" "$1" A; }
# Seconds until this Mac stops resolving $1, at most 30; the zone answers with a TTL of 10 s.
forgotten() {
  local t0=$SECONDS
  while [[ -n "$(resolves "$1")" ]] && (( SECONDS - t0 < 30 )); do sleep 1; done
  echo $((SECONDS - t0))
}
gone() { # check name
  local ip s
  ip=$(served "$2")
  [[ -n "$ip" ]] && { fail "$1 the zone still serves $2 at $ip"; return; }
  s=$(forgotten "$2")
  (( s < 30 )) && pass "$1 $2 is gone (the zone at once, this Mac's cache after $s s)" || fail "$1 this Mac still resolves $2 after 30 s"
}
helper() { pgrep -f "doze-vmm --run $T/run" || true; }

start_engine() {
  "$ASSETS/doze-containersd" --data "$T/data" --run "$T/run" --assets "$ASSETS" --log "$T/engine.log" \
    --names-home "$NAMES_HOME" --idle-exit-secs never --warm-secs "${1:-600}" &
  ENGINE_PID=$!
  for _ in $(seq 1 100); do [[ -S "$SOCK" ]] && break; sleep 0.1; done
}

stop_engine() {
  if [[ -n "$ENGINE_PID" ]] && kill -0 "$ENGINE_PID" 2>/dev/null; then
    d rm -f "$WEB" "$WEB2" plain db tls quiet hidden udpecho >/dev/null 2>&1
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

d run -d -p "$PORT:80" --label dev.doze.sleep=3 --name "$WEB" nginx:alpine >/dev/null || exit 1
ip=$(resolves $WEB.containers.doze)
[[ "$ip" == 198.19.* ]] && pass "1 $WEB.containers.doze is $ip" || fail "1 $WEB.containers.doze resolves to '${ip:-nothing}'"

code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 20 https://$WEB.containers.doze/ 2>"$T/curl-https.err")
[[ "$code" == 200 ]] && pass "2 https://$WEB.containers.doze 200, trusted" || fail "2 https: $code $(cat "$T/curl-https.err")"

code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 20 "http://$WEB.containers.doze:$PORT/")
[[ "$code" == 200 ]] && pass "3 http://$WEB.containers.doze:$PORT 200" || fail "3 the translated port: $code"

echo "    4: waiting for web to sleep and its VM to stop (warm window 5 s)"
for _ in $(seq 1 90); do [[ -z "$(helper)" ]] && break; sleep 1; done
if [[ -n "$(helper)" ]]; then
  fail "4 the VM never stopped"
else
  # This Mac answers from its cache for the name's 10 s TTL, and a lookup from the cache reaches no one, so nothing
  # could wake; the VM can stop sooner than that after check 3. Wait it out, as an idle VM's first lookup would.
  sleep 11
  dscacheutil -flushcache 2>/dev/null
  resolves $WEB.containers.doze >/dev/null
  sleep 1
  [[ -n "$(helper)" ]] && pass "4a a lookup of the name started the VM" || fail "4a no VM after the lookup"
  code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 60 "http://$WEB.containers.doze:$PORT/")
  [[ "$code" == 200 ]] && pass "4b a connection through the name woke web" || fail "4b waking through the name: $code"
fi

out=$(d run --rm --label dev.doze.ca=true alpine:3.20 sh -c \
  "apk add -q curl >/dev/null 2>&1; curl -sS -o /dev/null -w '%{http_code}' https://$WEB.containers.doze/" 2>&1)
[[ "$out" == *200 ]] && pass "5a a container trusting the doze root reached https://$WEB.containers.doze" || fail "5a: $out"
out=$(d run --rm alpine:3.20 sh -c "wget -qO- -T 10 http://$WEB.containers.doze:$PORT/ | head -c 200" 2>&1)
[[ "$out" == *nginx* ]] && pass "5b a container reached $WEB.containers.doze:$PORT" || fail "5b container to container: $out"
out=$(d run --rm alpine:3.20 sh -c "nc -z -w 5 postgres.market.doze 5432 && echo open" 2>&1)
[[ "$out" == *open* ]] && pass "5c a container reached postgres.market.doze:5432" || fail "5c container to a stack: $out"

echo "==> names for every container (decision 0023)"
d run -d --name plain nginx:alpine >/dev/null
d run -d --name db -e POSTGRES_PASSWORD=x postgres:16-alpine >/dev/null
d run -d --name tls --label dev.doze.domains=api.containers.doze,docs.containers.doze@80,shop.doze \
  nginx:alpine sh -c 'apk add -q openssl >/dev/null && openssl req -x509 -newkey rsa:2048 -nodes -subj /CN=tls \
  -keyout /k -out /c -days 1 2>/dev/null && printf "server { listen 8443 ssl; ssl_certificate /c; ssl_certificate_key /k; \
  location / { return 200 tls-ok; } }\n" > /etc/nginx/conf.d/default.conf && nginx -g "daemon off;"' >/dev/null
d run -d --name quiet --label dev.doze.names=off nginx:alpine >/dev/null
# An API on a port its image never exposed: found listening, then answered at its name (0023, amended 12 Dec).
d run -d --name hidden alpine:3.20 sh -c 'while true; do echo hidden-ok | nc -l -p 3000; done' >/dev/null
sleep 3
dscacheutil -flushcache 2>/dev/null
[[ "$(resolves plain.containers.doze)" == 198.19.* ]] && pass "8a plain (no -p) has a name" || fail "8a plain has no name"
code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 30 http://plain.containers.doze/)
[[ "$code" == 200 ]] && pass "8b http://plain.containers.doze 200 (web port found)" || fail "8b plain by name: $code"
code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 30 https://plain.containers.doze/)
[[ "$code" == 200 ]] && pass "8c https://plain.containers.doze 200, trusted" || fail "8c plain over https: $code"
out=$(nc -z -w 5 db.containers.doze 5432 2>&1 && echo open)
[[ "$out" == *open* ]] && pass "8d db.containers.doze:5432 open with no -p" || fail "8d db by name: $out"
body=$(curl -sS --max-time 30 http://tls.containers.doze/; curl -sS --max-time 30 http://tls.containers.doze/)
[[ "$body" == *tls-ok* ]] && pass "8e an https-only container answers through its name" || fail "8e https-only: $body"
body=$(curl -sS --max-time 30 http://api.containers.doze/; curl -sS --max-time 30 http://api.containers.doze/)
[[ "$body" == *tls-ok* ]] && pass "8f a label's name answers as its container" || fail "8f label name: $body"
# shop.doze may be the shop stack's own name (its index, doze#277): the label must not have made it the container's.
shop_ip=$(served shop.doze); tls_ip=$(served tls.containers.doze)
[[ -n "$tls_ip" && "$shop_ip" != "$tls_ip" ]] && pass "8g a label may not take shop.doze" \
  || fail "8g shop.doze answers as the container (${shop_ip:-nothing})"
[[ -z "$(resolves quiet.containers.doze)" ]] && pass "8h dev.doze.names=off has no name" || fail "8h quiet is named"
[[ -n "$(resolves containers.doze)" && -z "$(resolves dbb.containers.doze)" ]] \
  && pass "8i the index resolves; a typo under it does not" || fail "8i the index or a typo"
page=$(curl -sS --max-time 10 -H 'Accept: text/html' http://containers.doze/)
[[ "$page" == *plain.containers.doze* ]] && pass "8j the index lists plain" || fail "8j index: ${page:0:200}"
# The engine's looks after a start (1, 5 and 15 s) find 3000; give them the 15 s.
for _ in $(seq 1 20); do nc -z -w 2 hidden.containers.doze 3000 2>/dev/null && break; sleep 1; done
body=$(nc -w 5 hidden.containers.doze 3000 </dev/null 2>&1)
[[ "$body" == *hidden-ok* ]] && pass "8k hidden.containers.doze:3000 answers, never exposed" || fail "8k unexposed port by name: $body"
d rm -f plain db tls quiet hidden >/dev/null

echo "==> UDP (decision 0026): 9a and 9c to 9e need a doze whose network daemon carries UDP (doze#340, #342)"
UDP_PORT=${UDP_PORT:-47811}
bun "$(dirname "$0")/udp-echo.ts" "$UDP_PORT" >"$T/udp-echo.log" 2>&1 &
ECHO_PID=$!
sleep 1
# One datagram from a container with socat, which fails at once on a port unreachable ("Connection refused").
udp_ask() { # host port
  d run --rm alpine:3.20 sh -c "apk add -q socat >/dev/null 2>&1; t0=\$(date +%s%N); \
    echo ping-udp | socat -T 3 - UDP:$1:$2 2>&1; echo \"ms=\$(( (\$(date +%s%N) - t0) / 1000000 ))\"" 2>&1
}
if [[ -n "${UDP_NAME:-}" ]]; then
  out=$(udp_ask "$UDP_NAME" "${UDP_NAME_PORT:-9000}")
  [[ "$out" == *ping-udp* ]] && pass "9a a container's UDP reached $UDP_NAME:${UDP_NAME_PORT:-9000}" || fail "9a UDP to a stack's name: $out"
else
  echo "SKIP 9a: set UDP_NAME (and UDP_NAME_PORT) to a stack's UDP echo, e.g. UDP_NAME=echo.shop.doze UDP_NAME_PORT=9000"
fi
out=$(udp_ask host.docker.internal "$UDP_PORT")
[[ "$out" == *ping-udp* ]] && pass "9b a container's UDP reached the Mac's 127.0.0.1:$UDP_PORT" || fail "9b UDP to the Mac's loopback: $out"
d run -d --name udpecho --expose 9000/udp alpine:3.20 sh -c \
  'apk add -q socat >/dev/null 2>&1 && exec socat UDP4-LISTEN:9000,fork EXEC:cat' >/dev/null
for _ in $(seq 1 100); do d logs udpecho >/dev/null 2>&1; [[ -n "$(served udpecho.containers.doze)" ]] && break; sleep 0.1; done
sleep 5 # socat installed and listening
# An echo that exited takes its name with it (rightly): say why, or 9c to 9e read as a naming fault.
[[ "$(d inspect -f "{{.State.Running}}" udpecho 2>/dev/null)" == true ]] \
  || echo "NOTE udpecho is not running: $(d logs udpecho 2>&1 | tail -1)"
out=$(udp_ask udpecho.containers.doze 9000)
[[ "$out" == *ping-udp* ]] && pass "9c a container's UDP reached udpecho.containers.doze:9000" || fail "9c container to container by UDP: $out"
out=$(echo ping-mac | nc -u -w 3 udpecho.containers.doze 9000 2>&1)
[[ "$out" == *ping-mac* ]] && pass "9d the Mac's UDP reached udpecho.containers.doze:9000 by name" || fail "9d the Mac to a container by UDP: $out"
out=$(udp_ask udpecho.containers.doze 9999)
ms=${out##*ms=}
[[ "$out" == *refused* ]] && (( ${ms:-9999} < 1500 )) && pass "9e an unregistered UDP port refused in $ms ms" \
  || fail "9e an unregistered UDP port: $out"
out=$(udp_ask host.docker.internal 47899)
ms=${out##*ms=}
[[ "$out" == *refused* ]] && (( ${ms:-9999} < 1500 )) && pass "9e' nothing on the Mac's 127.0.0.1:47899, refused in $ms ms" \
  || fail "9e' the Mac's loopback, nothing listening: $out"
d rm -f udpecho >/dev/null
kill "$ECHO_PID" 2>/dev/null

d rm -f "$WEB" >/dev/null
gone 6 $WEB.containers.doze

d run -d -p "$PORT:80" --name "$WEB2" nginx:alpine >/dev/null
for _ in $(seq 1 50); do [[ -n "$(served $WEB2.containers.doze)" ]] && break; sleep 0.1; done
[[ -n "$(resolves $WEB2.containers.doze)" ]] || fail "7 $WEB2 never resolved"
kill -9 "$ENGINE_PID"; ENGINE_PID=""
sleep 1
gone 7 $WEB2.containers.doze

echo "==> $fails failed"
[[ $fails -eq 0 ]]
