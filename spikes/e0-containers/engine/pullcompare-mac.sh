#!/bin/bash
# pullcompare-mac.sh [N] [PRODUCTS]: on the Mac, postgres:16 pulled cold from public.ecr.aws by Doze (an engine
# instance of its own: DOZE_CONTAINERS_RUN/DATA/DZC as exported, started by restart.sh at nice 0) and by Kiri
# (/Applications/Kiri.app with a home, data, socket and ports of its own under KIRI_BASE), alternating (the order
# turns each round), each pull right after the link's floor (../linux/pullfloor.py) the same minute. The Linux
# twin is ../linux/pullcompare.sh. 30 s between transfers (ECR's anonymous rate); a failed pull waits 60 s.
set -u
n=${1:-3}; products=${2:-doze kiri}; here=$(cd "$(dirname "$0")" && pwd)
. "$here/env.sh"
# The docker CLI cannot start the daemon here (launchd would): it stays, as the head-to-head's does.
export DOZE_CONTAINERS_DAEMON_ARGS=${DOZE_CONTAINERS_DAEMON_ARGS:---idle-exit-secs never}
KIRI_BASE=${KIRI_BASE:-/tmp/dzq-kiri-$(id -u)}
KSOCK=$KIRI_BASE/kiri.sock
P=public.ecr.aws/docker/library/postgres:16
export DOCKER_CONFIG=${DOCKER_CONFIG:-$KIRI_BASE/dockercfg}; mkdir -p "$DOCKER_CONFIG"
sock() { case $1 in doze) echo "$DOZE_DOCKER_HOST";; kiri) echo "unix://$KSOCK";; esac; }
kpid=
if grep -qw kiri <<<"$products"; then
  mkdir -p "$KIRI_BASE/home" "$KIRI_BASE/data"
  ( cd "$KIRI_BASE" && HOME=$KIRI_BASE/home KIRI_DATA_DIR=$KIRI_BASE/data KIRI_SOCKET=$KSOCK KIRI_HTTP_PORT=18481 \
      KIRI_HTTPS_PORT=18843 KIRI_CPUS=4 KIRI_MEMORY_MIB=2048 nohup /Applications/Kiri.app/Contents/MacOS/kiri daemon \
      >>"$KIRI_BASE/daemon.log" 2>&1 </dev/null & echo $! >"$KIRI_BASE/daemon.pid" )
  kpid=$(cat "$KIRI_BASE/daemon.pid")
  for _ in $(seq 300); do DOCKER_HOST=$(sock kiri) docker version >/dev/null 2>&1 && break; sleep 0.1; done
fi
grep -qw doze <<<"$products" && sh "$here/restart.sh" >/dev/null
floor() { local out t; for t in 1 2 3; do out=$(python3 -I "$here/../linux/pullfloor.py" docker/library/postgres:16 4 2>&1) && break; sleep 60; done
  awk '{for(i=1;i<=NF;i++) if ($i=="s" && $(i-1) ~ /^[0-9.]+$/) {print $(i-1)*1000; exit}}' <<<"$out"; }
ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
res=()
for i in $(seq "$n"); do
  order=$products; [ $((i % 2)) -eq 0 ] && order=$(tr ' ' '\n' <<<"$products" | tail -r | tr '\n' ' ')
  for p in $order; do
    export DOCKER_HOST=$(sock "$p")
    docker rmi -f $P >/dev/null 2>&1; docker image prune -f >/dev/null 2>&1
    sleep 30; f=$(floor); sleep 30
    for t in 1 2 3; do
      s=$(ms); out=$(docker pull -q $P 2>&1); rc=$?; e=$(( $(ms) - s ))
      [ $rc -eq 0 ] && break; echo "  $p pull failed ($out), again in 60 s" >&2; docker rmi -f $P >/dev/null 2>&1; sleep 60
    done
    echo "round $i $p: floor $f ms, pull $e ms, over the floor $((e - ${f%.*})) ms"
    res+=("$p $f $e")
  done
done
for p in $products; do
  printf '%s\n' "${res[@]}" | awk -v p=$p '$1==p {f[++k]=$2; e[k]=$3; d[k]=$3-$2}
    function med(a, n,   i,j,t,b) { for(i=1;i<=n;i++) b[i]=a[i]; for(i=1;i<=n;i++) for(j=i+1;j<=n;j++) if (b[j]<b[i]) {t=b[i]; b[i]=b[j]; b[j]=t}
      return n%2 ? b[(n+1)/2] : (b[n/2]+b[n/2+1])/2 }
    END { printf "%s: n=%d, median floor %.0f ms, pull %.0f ms, over the floor %.0f ms\n", p, k, med(f,k), med(e,k), med(d,k) }'
done
if [ -n "$kpid" ]; then curl -s --unix-socket "$KSOCK" -X POST http://x/kiri/sleep >/dev/null 2>&1; kill "$kpid" 2>/dev/null; fi
grep -qw doze <<<"$products" && "$DZC" engine stop >/dev/null 2>&1
grep -qw doze <<<"$products" && pkill -TERM -f "doze-containers[d] .*--run $DOZE_CONTAINERS_RUN( |\$)"
