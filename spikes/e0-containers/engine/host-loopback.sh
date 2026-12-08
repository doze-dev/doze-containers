#!/bin/bash
# host-loopback.sh: a container reaches the Mac's loopback through host.docker.internal (decision 0022), on macOS.
# Starts four servers on the Mac (bun): on 127.0.0.1, on every address, on the VM's bridge address only, and on ::1;
# then, from containers on the default bridge and on a user network, fetches each by host.docker.internal (and the
# first by gateway.docker.internal and host.containers.internal), sends a body and half-closes, and times requests
# and one large transfer each way against the NAT road (a `--network host` container to the bridge address, as every
# container went before), and the cost of the refused connect a loopback-only server pays first. Last, it lists the
# engine's own sockets on the Mac: there must be none that listens.
# Servers are stopped by their exact PIDs. Bash 3.2.
#
#   DOCKER_HOST=unix://<RUN>/docker.sock spikes/e0-containers/engine/host-loopback.sh
#
# Needs alpine:3.20 and curlimages/curl:8.11.1, ports 18081 to 18085 free, and bun.
set -u
: "${DOCKER_HOST:?set DOCKER_HOST to the engine socket}"
case "$(docker version --format '{{.Server.Version}}' 2>&1)" in
  *-doze.*) ;;
  *) echo "host-loopback.sh: DOCKER_HOST is not a doze-containers engine"; exit 2 ;;
esac
RUN=$(dirname "${DOCKER_HOST#unix://}")
work=$(mktemp -d)
pids=""
cleanup() { for p in $pids; do kill "$p" 2>/dev/null; done; docker network rm hl-probe >/dev/null 2>&1; rm -rf "$work"; }
trap cleanup EXIT INT TERM

cat > "$work/http.ts" <<'EOF'
// An HTTP server that says its tag, reads a POSTed body, or sends /big?mb=N MiB.
const [host, port, tag] = process.argv.slice(-3);
const big = new Uint8Array(1 << 20);
Bun.serve({ hostname: host, port: Number(port), maxRequestBodySize: 1 << 30, fetch(req) {
  const u = new URL(req.url);
  if (u.pathname === "/big") {
    const mb = Number(u.searchParams.get("mb") ?? 1024); let n = 0;
    return new Response(new ReadableStream({ pull(c) { if (n++ < mb) c.enqueue(big); else c.close(); } }),
      { headers: { "content-length": String(mb << 20) } });
  }
  if (req.method === "POST") return req.arrayBuffer().then(b => new Response(`${tag} got ${b.byteLength}\n`));
  return new Response(`${tag}\n`);
} });
EOF
cat > "$work/halfclose.ts" <<'EOF'
// Reads to the client's end (its half-close), then says how much it read.
const [host, port] = process.argv.slice(-2);
let got = 0;
Bun.listen({ hostname: host, port: Number(port), allowHalfOpen: true, socket: {
  data(_s, d) { got += d.length; },
  end(s) { s.write(`read ${got} bytes before your end\n`); s.end(); got = 0; },
} });
EOF

# The bridge address exists while a VM runs: wake it first.
docker run --rm alpine:3.20 true >/dev/null
bridge=$(docker run --rm alpine:3.20 sh -c "getent hosts host.docker.internal | cut -d' ' -f1")
echo "the Mac in the VM: $bridge"
for spec in "127.0.0.1 18081 loopback" "0.0.0.0 18082 any" "$bridge 18083 bridge" "::1 18084 v6loop"; do
  set -- $spec
  bun "$work/http.ts" "$1" "$2" "$3" >/dev/null 2>&1 &
  pids="$pids $!"
done
bun "$work/halfclose.ts" 127.0.0.1 18085 >/dev/null 2>&1 &
pids="$pids $!"
sleep 1
docker network create hl-probe >/dev/null

echo "== reached (default bridge, then a user network)"
for net in bridge hl-probe; do
  docker run --rm --network "$net" alpine:3.20 sh -c '
    for p in 18081 18082 18083 18084; do printf "%s %s: " "$0" $p; wget -q -T 5 -O - http://host.docker.internal:$p/ 2>&1 || echo FAIL; done
    printf "%s gateway.docker.internal: " "$0"; wget -q -T 5 -O - http://gateway.docker.internal:18081/ || echo FAIL
    printf "%s host.containers.internal: " "$0"; wget -q -T 5 -O - http://host.containers.internal:18081/ || echo FAIL
    printf "%s nothing listening: " "$0"; wget -q -T 5 -O - http://host.docker.internal:18089/ 2>&1 | head -1
    printf "%s DNS still answers: " "$0"; nslookup -type=a example.com 2>&1 | grep -c "^Address"' "$net"
done
echo "== a body and a half-close"
docker run --rm curlimages/curl:8.11.1 sh -c 'head -c 67108864 /dev/zero > /tmp/z; curl -s --data-binary @/tmp/z http://host.docker.internal:18081/'
docker run --rm alpine:3.20 sh -c 'apk add -q socat >/dev/null 2>&1 || { echo "no socat (no network?)"; exit 0; }
  head -c 1000000 /dev/zero | socat -t 10 - TCP:host.docker.internal:18085'

cat > "$work/lat.sh" <<'EOF'
n=$2; i=0; : > /tmp/t
while [ $i -lt $n ]; do curl -s -o /dev/null -w '%{time_starttransfer}\n' "$1" >> /tmp/t; i=$((i+1)); done
sort -n /tmp/t | awk -v n=$n '{t[NR]=$1*1000} END {printf "first byte median %.2f ms, p90 %.2f ms\n", t[int(n/2)], t[int(n*0.9)]}'
EOF
lat() { docker run --rm --network "$1" -v "$work/lat.sh:/lat.sh:ro" curlimages/curl:8.11.1 sh /lat.sh "$2" 300; }
down() { docker run --rm --network "$1" curlimages/curl:8.11.1 sh -c "for i in 1 2 3; do curl -s -o /dev/null -w '%{speed_download}\n' '$2'; done" | awk '{printf "%.0f ", $1/1e6} END {print "MB/s"}'; }
up() { docker run --rm --network "$1" curlimages/curl:8.11.1 sh -c "head -c 104857600 /dev/zero > /tmp/z; for i in 1 2 3; do curl -s -o /dev/null -w '%{speed_upload}\n' --data-binary @/tmp/z '$2'; done" | awk '{printf "%.0f ", $1/1e6} END {print "MB/s"}'; }
echo "== requests, 300 one after another (time to the first byte)"
printf "NAT road (host network, server on every address): "; lat host "http://$bridge:18082/"
printf "server on every address (NAT):                    "; lat bridge http://host.docker.internal:18082/
printf "bridge-only server (NAT):                         "; lat bridge http://host.docker.internal:18083/
printf "loopback-only server (NAT refused, then helper):  "; lat bridge http://host.docker.internal:18081/
printf "a refused connect over the NAT, alone:            "
docker run --rm --network host curlimages/curl:8.11.1 sh -c "i=0; : > /tmp/t; while [ \$i -lt 300 ]; do curl -s -o /dev/null -w '%{time_total}\n' http://$bridge:18081/ >> /tmp/t; i=\$((i+1)); done; sort -n /tmp/t | awk '{t[NR]=\$1*1000} END {printf \"median %.2f ms, p90 %.2f ms\\n\", t[150], t[270]}'"
echo "== one large transfer, three times"
printf "1 GiB down, NAT road (host network):     "; down host "http://$bridge:18082/big?mb=1024"
printf "1 GiB down, every-address server:        "; down bridge "http://host.docker.internal:18082/big?mb=1024"
printf "1 GiB down, bridge-only server:          "; down bridge "http://host.docker.internal:18083/big?mb=1024"
printf "1 GiB down, loopback-only server:        "; down bridge "http://host.docker.internal:18081/big?mb=1024"
printf "100 MiB up, NAT road (host network):     "; up host "http://$bridge:18082/"
printf "100 MiB up, every-address server:        "; up bridge http://host.docker.internal:18082/
printf "100 MiB up, loopback-only server:        "; up bridge http://host.docker.internal:18081/

echo "== the engine's sockets on the Mac that listen (none wanted)"
helper=$(pgrep -f "doze-vmm --run $RUN " | tr '\n' ',')
daemon=$(pgrep -f "doze-containersd.*$(dirname "$(dirname "$RUN")")" | tr '\n' ',')
lsof -nP -a -p "${helper}${daemon%,}" -iTCP -sTCP:LISTEN 2>/dev/null
lsof -nP -a -p "${helper}${daemon%,}" -iUDP 2>/dev/null
echo "(end of list)"
uptime
