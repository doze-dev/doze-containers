#!/bin/bash
# ports.sh: published ports on a Linux host (root, the installed engine). Which path each connection takes (the
# kernel's translation, table `ip doze_containers_ports`, or the engine's relay) and that each answers: the host's
# 127.0.0.1 and its own address, a container of another network and of the same network (hairpin), a port on
# 127.0.0.1 only, IPv6 [::1] (relay), a container that may sleep (relay, and it wakes). Then 1 GiB and 2,000
# connections through each path. Prints PASS/FAIL lines and the numbers.
set -u
export DOCKER_HOST=unix:///run/doze-containers/docker.sock DOCKER_CONFIG=${DOCKER_CONFIG:-/root/dockercfg}
A=public.ecr.aws/docker/library/alpine:3.20 NG=public.ecr.aws/nginx/nginx:alpine N=dzl-ports; fails=0
ok() { printf 'PASS  %s\n' "$1"; }
no() { printf 'FAIL  %s  (%s)\n' "$1" "${2:-}"; fails=$((fails+1)); }
check() { local n=$1; shift; if "$@" >/dev/null 2>&1; then ok "$n"; else no "$n" "$*"; fi; }
relay_threads() { local d; d=$(pgrep -f 'doze-containers[d]( |$)' | head -1); grep -l '^relay' /proc/$d/task/*/comm 2>/dev/null | wc -l; }
docker rm -f $N-web $N-lo $N-sleep $N-c >/dev/null 2>&1; docker network rm $N-net >/dev/null 2>&1
docker run -d --name $N-web -p 18300:80 $NG >/dev/null
docker run -d --name $N-lo -p 127.0.0.1:18301:80 $NG >/dev/null
docker run -d --name $N-sleep --label dev.doze.sleep=5 -p 18302:80 $NG >/dev/null
for p in 18300 18301 18302; do for i in $(seq 50); do curl -sf -m 1 -o /dev/null http://127.0.0.1:$p/ && break; sleep 0.2; done; done
# A 1 GiB file to fetch, in the published container.
docker exec $N-web sh -c 'head -c 1073741824 /dev/zero > /usr/share/nginx/html/big'
hostip=$(ip -4 -o route get 1.1.1.1 | sed -n 's/.* src \([0-9.]*\).*/\1/p')
nft list table ip doze_containers_ports > /tmp/$N.nft 2>&1
check "the kernel's table translates 18300 and 18301, not the sleeping container's 18302" sh -c "grep -q 'dport 18300' /tmp/$N.nft && grep -q 'dport 18301' /tmp/$N.nft && ! grep -q 'dport 18302' /tmp/$N.nft"
check "host 127.0.0.1:18300 answers" curl -sf -m 3 -o /dev/null http://127.0.0.1:18300/
check "host $hostip:18300 answers" curl -sf -m 3 -o /dev/null http://$hostip:18300/
check "127.0.0.1:18301 answers" curl -sf -m 3 -o /dev/null http://127.0.0.1:18301/
check "$hostip:18301 (published on 127.0.0.1 only) does not" sh -c "! curl -sf -m 2 -o /dev/null http://$hostip:18301/"
check "[::1]:18300 answers (the engine's relay)" curl -sf -m 3 -o /dev/null "http://[::1]:18300/"
check "a container on another network reaches the host's address:18300" docker run --rm $A wget -qO- -T 3 http://$hostip:18300/
docker network create $N-net >/dev/null
check "a container of a user network reaches host.docker.internal:18300" docker run --rm --network $N-net $A wget -qO- -T 3 http://host.docker.internal:18300/
gw=$(docker network inspect -f '{{(index .IPAM.Config 0).Gateway}}' bridge)
check "a container of the same network reaches its gateway:18300 (hairpin)" docker run --rm $A wget -qO- -T 3 http://$gw:18300/
check "a container cannot reach the host's 127.0.0.1 through its bridge" sh -c "! docker run --rm $A sh -c 'ip route add 127.0.0.0/8 via $gw dev eth0 2>/dev/null; wget -qO- -T 2 http://127.0.0.1:18300/'"
sleep 20
code=$(curl -s -m 30 -o /dev/null -w '%{http_code}' http://127.0.0.1:18302/)
check "the sleeping container's port wakes it through the relay" test "$code" = 200
before=$(relay_threads)
python3 - "$hostip" <<'PY'
import socket, sys, time, statistics, concurrent.futures as cf
def dl(host, port, path="/big"):
    s = socket.create_connection((host, port)); s.sendall(f"GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".encode())
    t = time.time(); n = 0
    while True:
        b = s.recv(1 << 20)
        if not b: break
        n += len(b)
    return n / (time.time() - t) / 1e6
def one(host, port):
    s = socket.create_connection((host, port)); s.sendall(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
    while s.recv(65536): pass
    s.close()
def rps(host, port, n=2000):
    t = time.time()
    with cf.ThreadPoolExecutor(8) as ex: list(ex.map(lambda _: one(host, port), range(n)))
    return n / (time.time() - t)
for name, host in [("kernel 127.0.0.1", "127.0.0.1"), ("kernel host address", sys.argv[1]), ("relay [::1]", "::1")]:
    d = [dl(host, 18300) for _ in range(5)]
    r = [rps(host, 18300) for _ in range(5)]
    print(f"{name:22} 1 GiB {statistics.median(d):8.0f} MB/s   requests/s {statistics.median(r):7.0f}")
PY
docker rm -f $N-web $N-lo $N-sleep >/dev/null; docker network rm $N-net >/dev/null
# The listener of a removed container is let go at once, though 127.0.0.1:PORT is translated by the kernel and
# never reaches it: a run, remove and run again of the same port, ten times on each kind of address.
again() { for i in $(seq 10); do docker run -d --name $N-again -p "$1" $NG >/dev/null || return 1; docker rm -f $N-again >/dev/null; done; }
check "a port is free again at once after its container is removed (0.0.0.0)" again 18303:80
check "a port is free again at once after its container is removed (127.0.0.1)" again 127.0.0.1:18304:80
echo "failed: $fails"
exit $(( fails > 0 ))
