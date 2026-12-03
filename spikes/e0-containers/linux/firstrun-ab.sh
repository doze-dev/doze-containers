#!/bin/bash
# firstrun-ab.sh [N]: postgres:16's first run after its pull (`postgres --version`, h2h section 9's row), Doze and
# Kiri alternating, N rounds (default 3). Kiri twice: cold (its agent's unpacked layers in /var/lib/kiri removed,
# the daemon stopped meanwhile) and warm (what `rmi` leaves there, as in the head-to-head, which removes and pulls
# the image again in the same store). As root in a test VM with Doze installed and Kiri in /opt/kiri-h2h (started
# here as products_linux.py starts it, stopped at the end). 30 s between pulls for public.ecr.aws's anonymous limit.
set -u
n=${1:-3}; P=public.ecr.aws/docker/library/postgres:16
export DOCKER_CONFIG=${DOCKER_CONFIG:-/root/dockercfg}
D=unix:///run/doze-containers/docker.sock K=unix:///run/kiri-h2h/kiri.sock
kiri_up() {
  mkdir -p /var/lib/kiri-h2h /var/lib/kiri-h2h-home /run/kiri-h2h
  ( cd /var/lib/kiri-h2h && KIRI_SOCKET=/run/kiri-h2h/kiri.sock KIRI_DATA_DIR=/var/lib/kiri-h2h HOME=/var/lib/kiri-h2h-home \
      setsid /opt/kiri-h2h/kiri daemon >>/var/tmp/kiri-firstrun.log 2>&1 </dev/null & echo $! >/var/tmp/kiri.pid )
  for _ in $(seq 100); do DOCKER_HOST=$K docker version >/dev/null 2>&1 && break; sleep 0.2; done; }
kiri_down() { kill "$(cat /var/tmp/kiri.pid)" 2>/dev/null; sleep 2; pkill -x kiri-init 2>/dev/null; sleep 1; }
pull() { for t in 1 2 3; do docker pull -q $P >/dev/null 2>&1 && return 0; echo "  pull failed, again in 60 s" >&2; sleep 60; done; return 1; }
first() { # first PRODUCT: rmi, pull, then the timed first run
  docker rmi -f $P >/dev/null 2>&1; docker image prune -f >/dev/null 2>&1; sleep 30; pull || return
  local s=$(date +%s%N); docker run --rm $P postgres --version >/dev/null 2>&1; local ms=$(( ($(date +%s%N)-s)/1000000 ))
  echo "round $i $1: first run $ms ms (load $(cut -d' ' -f1 /proc/loadavg))"; res+=("$1 $ms"); }
res=()
systemctl start doze-containers.socket   # the head-to-head leaves it stopped
DOCKER_HOST=$K docker version >/dev/null 2>&1 || kiri_up
for i in $(seq "$n"); do
  DOCKER_HOST=$D first doze
  kiri_down; rm -rf /var/lib/kiri/layers; kiri_up
  DOCKER_HOST=$K first kiri-cold
  DOCKER_HOST=$K first kiri-warm
done
for p in doze kiri-cold kiri-warm; do printf '%s\n' "${res[@]}" | awk -v p=$p '$1==p {v[++k]=$2} END {
  for(i=1;i<=k;i++) for(j=i+1;j<=k;j++) if (v[j]<v[i]) {t=v[i]; v[i]=v[j]; v[j]=t}
  printf "%s: n=%d, median %s ms, all", p, k, (k%2 ? v[(k+1)/2] : (v[k/2]+v[k/2+1])/2); for(i=1;i<=k;i++) printf " %s", v[i]; print "" }'; done
kiri_down
