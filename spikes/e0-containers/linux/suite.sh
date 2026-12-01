#!/bin/bash
# suite.sh OUT: everything but the head-to-head and ring b, one after another, against the installed engine (root,
# in a test VM with the harness copied to ~/e0 and the distro's dockerd installed and stopped): the battery, the
# differential against dockerd (started for it, both engines running), exec and ports stress, the engine's life
# (scenarios.sh) and the published-port paths (ports.sh). Each part's output goes to OUT/<part>.log.
out=${1:-/tmp/suite}; mkdir -p "$out"
here=$(cd "$(dirname "$0")" && pwd); e0=${E0:-/home/srini.guest/e0}
export DOCKER_CONFIG=/root/dockercfg; mkdir -p $DOCKER_CONFIG
systemctl start doze-containers.socket
( cd $e0/h2h && nice -n 10 bash battery.sh unix:///run/doze-containers/docker.sock $out/battery.tsv ) > $out/battery.log 2>&1
systemctl start docker.socket docker.service; sleep 2
docker -H unix:///var/run/docker.sock pull -q alpine:3 >/dev/null 2>&1
( cd $e0/engine && . ./env.sh && mkdir -p out && nice -n 10 timeout 3000 python3 differential.py ) > $out/differential.log 2>&1
systemctl stop docker.service docker.socket containerd.service
( cd $e0/engine && . ./env.sh && export DOCKER_HOST=$DOZE_DOCKER_HOST && docker info >/dev/null && nice -n 10 python3 exec_stress.py 2000 200 ) > $out/exec_stress.log 2>&1
( cd $e0/engine && . ./env.sh && export DOCKER_HOST=$DOZE_DOCKER_HOST && docker info >/dev/null && nice -n 10 python3 portstress.py 25 ) > $out/portstress.log 2>&1
bash $here/ports.sh > $out/ports.log 2>&1
bash $here/scenarios.sh > $out/scenarios.log 2>&1
for f in battery differential exec_stress portstress ports scenarios; do echo "== $f"; tail -4 $out/$f.log; done
