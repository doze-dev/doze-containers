#!/bin/sh
# trimcost.sh: does a guest delete give blocks back to the Mac, and what a trim costs. Uses the instance in env.sh.
. "$(dirname "$0")/env.sh"
A=public.ecr.aws/docker/library/alpine:3.20
img=$DOZE_CONTAINERS_DATA/vm/data.img
du_kb() { du -k "$img" | cut -f1; }
docker volume rm -f tc >/dev/null 2>&1; docker volume create tc >/dev/null
echo "start: du $(du_kb) kB, ls $(ls -l $img | awk '{print $5}')"
docker run --rm -v tc:/v $A sh -c 'dd if=/dev/urandom of=/v/g bs=1M count=1024 2>/dev/null; sync'
echo "1 GiB written: du $(du_kb) kB"
docker run --rm -v tc:/v $A sh -c 'rm /v/g; sync'
for s in 0 5 10 20; do sleep $((s==0?0:5)); echo "deleted +${s}s: du $(du_kb) kB"; done
docker run --rm --privileged -v tc:/v $A sh -c 'a=$(date +%s%N); fstrim -v /v; b=$(date +%s%N); echo fstrim $(( (b-a)/1000 )) us'
echo "after fstrim: du $(du_kb) kB"
docker run --rm --privileged -v tc:/v $A sh -c 'a=$(date +%s%N); fstrim -v /v; b=$(date +%s%N); echo second fstrim $(( (b-a)/1000 )) us'
docker volume rm tc >/dev/null
