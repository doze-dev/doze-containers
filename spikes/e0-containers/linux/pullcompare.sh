#!/bin/bash
# pullcompare.sh [N] [PRODUCTS]: postgres:16 pulled cold from public.ecr.aws by Doze and by Kiri's Linux engine,
# alternating (the order turns each round), each pull right after the link's floor measured the same minute
# (pullfloor.py: 4 connections, largest first, bytes thrown away). N rounds (default 3); PRODUCTS default
# "doze kiri"; "doze-nostream" is Doze with no layer converted while it downloads (`--stream-min-mb`, a runtime
# drop-in for its pulls only). Prints floor, pull, and pull minus floor for each, then the medians. As root in a test VM with Doze
# installed and Kiri in /opt/kiri-h2h (started here as products_linux.py starts it, stopped at the end). 30 s
# between transfers for ECR's anonymous rate limit; a 429 waits 60 s and tries again.
set -u
n=${1:-3}; products=${2:-doze kiri}; here=$(cd "$(dirname "$0")" && pwd)
P=public.ecr.aws/docker/library/postgres:16
export DOCKER_CONFIG=${DOCKER_CONFIG:-/root/dockercfg}
sock() { case $1 in doze*) echo unix:///run/doze-containers/docker.sock;; kiri) echo unix:///run/kiri-h2h/kiri.sock;; esac; }
dropin=/run/systemd/system/doze-containers.service.d/pullcompare.conf
doze_as() { # doze_as doze|doze-nostream: the daemon restarted with streaming as the product says
  mkdir -p "$(dirname $dropin)"; rm -f $dropin
  [ "$1" = doze-nostream ] && printf '[Service]\nExecStart=\nExecStart=/usr/local/lib/doze-containers/doze-containersd --inherit --stream-min-mb 1000000\n' > $dropin
  systemctl daemon-reload; systemctl stop doze-containers.service; systemctl start doze-containers.socket
  DOCKER_HOST=$(sock doze) docker version >/dev/null 2>&1; }
kiri_pid=
if grep -qw kiri <<<"$products"; then
  mkdir -p /var/lib/kiri-h2h /var/lib/kiri-h2h-home /run/kiri-h2h
  ( cd /var/lib/kiri-h2h && KIRI_SOCKET=/run/kiri-h2h/kiri.sock KIRI_DATA_DIR=/var/lib/kiri-h2h HOME=/var/lib/kiri-h2h-home \
      setsid /opt/kiri-h2h/kiri daemon >>/var/tmp/kiri-pullcompare.log 2>&1 </dev/null & echo $! >/var/tmp/kiri.pid )
  kiri_pid=$(cat /var/tmp/kiri.pid)
  for _ in $(seq 100); do DOCKER_HOST=$(sock kiri) docker version >/dev/null 2>&1 && break; sleep 0.2; done
fi
floor() { local out t; for t in 1 2 3; do out=$(python3 -I "$here/pullfloor.py" docker/library/postgres:16 4 2>&1) && break; echo "  floor: $out" >&2; sleep 60; done
  awk '{for(i=1;i<=NF;i++) if ($i=="s" && $(i-1) ~ /^[0-9.]+$/) {print $(i-1)*1000; exit}}' <<<"$out"; }
res=()
for i in $(seq "$n"); do
  order=$products; [ $((i % 2)) -eq 0 ] && order=$(tr ' ' '\n' <<<"$products" | tac | tr '\n' ' ')
  for p in $order; do
    export DOCKER_HOST=$(sock "$p")
    case $p in doze*) doze_as "$p";; esac
    docker rmi -f $P >/dev/null 2>&1; docker image prune -f >/dev/null 2>&1; sync; echo 3 >/proc/sys/vm/drop_caches
    sleep 30; f=$(floor); sleep 30
    for t in 1 2 3; do
      s=$(date +%s%N); out=$(docker pull -q $P 2>&1); rc=$?; e=$(( ($(date +%s%N)-s)/1000000 ))
      [ $rc -eq 0 ] && break; echo "  $p pull failed ($out), again in 60 s" >&2; docker rmi -f $P >/dev/null 2>&1; sleep 60
    done
    s=$(date +%s%N); docker run --rm $P postgres --version >/dev/null 2>&1; fr=$(( ($(date +%s%N)-s)/1000000 ))
    echo "round $i $p: floor $f ms, pull $e ms, over the floor $((e - ${f%.*})) ms, first run $fr ms"
    res+=("$p $f $e $fr")
  done
done
for p in $products; do
  printf '%s\n' "${res[@]}" | awk -v p=$p '$1==p {f[++k]=$2; e[k]=$3; d[k]=$3-$2; r[k]=$4}
    function med(a, n,   i,j,t,b) { for(i=1;i<=n;i++) b[i]=a[i]; for(i=1;i<=n;i++) for(j=i+1;j<=n;j++) if (b[j]<b[i]) {t=b[i]; b[i]=b[j]; b[j]=t}
      return n%2 ? b[(n+1)/2] : (b[n/2]+b[n/2+1])/2 }
    END { printf "%s: n=%d, median floor %.0f ms, pull %.0f ms, over the floor %.0f ms, first run %.0f ms\n", p, k, med(f,k), med(e,k), med(d,k), med(r,k) }'
done
if grep -q doze-nostream <<<"$products"; then rm -f $dropin; systemctl daemon-reload; systemctl stop doze-containers.service; fi
if [ -n "$kiri_pid" ]; then kill "$kiri_pid" 2>/dev/null; sleep 2; pkill -x kiri-init 2>/dev/null; fi
