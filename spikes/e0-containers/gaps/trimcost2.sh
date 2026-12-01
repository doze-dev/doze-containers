#!/bin/sh
# trimcost2.sh: the cost of a trim (first after boot, after 1 GiB deleted, with nothing freed), timed in the guest by
# node's monotonic clock around busybox fstrim in a privileged container that holds a volume.
. "$(dirname "$0")/env.sh"
N=public.ecr.aws/docker/library/node:22-alpine
img=$DOZE_CONTAINERS_DATA/vm/data.img
du_kb() { du -k "$img" | cut -f1; }
T='const {execFileSync}=require("child_process");const a=process.hrtime.bigint();const o=execFileSync("fstrim",["-v","/v"]).toString().trim();const b=process.hrtime.bigint();console.log(o, Number(b-a)/1e6,"ms")'
docker rm -f tc2 >/dev/null 2>&1; docker volume rm -f tc2 >/dev/null 2>&1
docker run -d --name tc2 --privileged -v tc2:/v $N sleep 3600 >/dev/null
tr() { docker exec tc2 node -e "$T"; }
echo "trim 1 (first since boot?):"; tr
echo "trim 2 (nothing freed):"; tr
for i in 1 2 3; do
  docker exec tc2 sh -c 'dd if=/dev/urandom of=/v/g bs=1M count=1024 2>/dev/null; sync'
  w=$(du_kb); docker exec tc2 sh -c 'rm /v/g; sync'
  echo "1 GiB deleted (du $w kB):"; tr; echo "  du after: $(du_kb) kB"
done
docker exec tc2 sh -c 'mkdir -p /v/s; i=0; while [ $i -lt 5000 ]; do echo $i > /v/s/f$i; i=$((i+1)); done; sync; rm -rf /v/s; sync'
echo "5,000 small files deleted:"; tr
docker rm -f tc2 >/dev/null; docker volume rm tc2 >/dev/null
