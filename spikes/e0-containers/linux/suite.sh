#!/bin/bash
# suite.sh OUT: everything but the head-to-head and ring b, one after another, against the installed engine (root,
# with systemd, the distro's dockerd installed and stopped; the harness is this clone's spikes/e0-containers, or a
# copy of it named by E0, e.g. ~/e0 in a VM whose clone is read-only): the battery, the
# differential against dockerd (started for it, both engines running), exec and ports stress, the engine's life
# (scenarios.sh) and the published-port paths (ports.sh). Each part's output goes to OUT/<part>.log.
out=${1:-/tmp/suite}; mkdir -p "$out"
here=$(cd "$(dirname "$0")" && pwd); e0=${E0:-$(cd "$here/.." && pwd)}
# A read-only clone (a Mac's home mounted in a test VM): the copy in the sudo user's ~/e0, as before.
if [ -z "${E0:-}" ] && [ ! -w "$e0/h2h" ] && [ -n "${SUDO_USER:-}" ]; then e0=$(getent passwd "$SUDO_USER" | cut -d: -f6)/e0; fi
[ "$(id -u)" = 0 ] || { echo "suite.sh: run as root (sudo)" >&2; exit 1; }
[ -d /run/systemd/system ] || { echo "suite.sh: needs systemd (the differential starts dockerd, scenarios.sh stops and starts the engine's units)" >&2; exit 1; }
export DOCKER_CONFIG=/root/dockercfg; mkdir -p $DOCKER_CONFIG
systemctl start doze-containers.socket
( cd $e0/h2h && nice -n 10 bash battery.sh unix:///run/doze-containers/docker.sock $out/battery.tsv ) > $out/battery.log 2>&1
systemctl start docker.socket docker.service; sleep 2
docker -H unix:///var/run/docker.sock pull -q alpine:3 >/dev/null 2>&1
( cd $e0/engine && . ./env.sh && mkdir -p out && nice -n 10 timeout 3000 python3 differential.py ) > $out/differential.log 2>&1
cp $e0/engine/out/differential.tsv $out/ 2>/dev/null
systemctl stop docker.service docker.socket containerd.service
( cd $e0/engine && . ./env.sh && export DOCKER_HOST=$DOZE_DOCKER_HOST && docker info >/dev/null && nice -n 10 python3 exec_stress.py 2000 200 ) > $out/exec_stress.log 2>&1
( cd $e0/engine && . ./env.sh && export DOCKER_HOST=$DOZE_DOCKER_HOST && docker info >/dev/null && nice -n 10 python3 portstress.py 25 ) > $out/portstress.log 2>&1
bash $here/ports.sh > $out/ports.log 2>&1
bash $here/scenarios.sh > $out/scenarios.log 2>&1
for f in battery differential exec_stress portstress ports scenarios; do echo "== $f"; tail -4 $out/$f.log; done
