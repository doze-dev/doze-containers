#!/bin/sh
# killtest.sh [ROUNDS]: acknowledged fsyncs on a named volume survive a hard kill of the VM.
#
# A container writes records to a volume and fsyncs each (the file, then the directory), printing a record's number
# only after its fsyncs returned; every eighth record carries 64 MiB more, so the helper's early write-out
# (vmm.swift, F_FLUSH_DATA) is busy when the kill comes. The VM's process (Virtualization.framework's XPC service
# that has the data disk open) and the helper are then SIGKILLed, the engine is started again, and every
# acknowledged record must be there, whole. A kill of the VM is not a power cut of the Mac (the Mac's cache
# survives it); what this shows is that nothing between the guest's fsync and the image file is lost or reordered.
#
# Needs: DOCKER_HOST (the engine under test), DZT_RUN (its run directory), DZT_DISK (its data.img), DZT_RESTART (a
# command that starts the engine again, e.g. engine/restart.sh with your own env).
set -u
: "${DOCKER_HOST:?}" "${DZT_RUN:?}" "${DZT_DISK:?}" "${DZT_RESTART:?}"
image=public.ecr.aws/docker/library/node:22-alpine
rounds=${1:-5}; fails=0
for r in $(seq 1 "$rounds"); do
  docker rm -f kt >/dev/null 2>&1; docker volume rm -f ktv >/dev/null 2>&1; docker volume create ktv >/dev/null
  docker run -d --name kt -v ktv:/v $image node -e '
const fs=require("fs");const big=Buffer.alloc(64<<20,9);
for(let i=0;;i++){const f="/v/r"+i;const fd=fs.openSync(f,"w");fs.writeSync(fd,Buffer.from("record "+i+" "+"x".repeat(4000)));
 if(i%8==0)fs.writeSync(fd,big);fs.fsyncSync(fd);fs.closeSync(fd);const d=fs.openSync("/v","r");fs.fsyncSync(d);fs.closeSync(d);console.log(i)}' >/dev/null
  sleep $(( 2 + r % 3 ))
  acked=$(docker logs kt 2>/dev/null | tail -1)
  vz=$(for p in $(pgrep -f Virtualization.VirtualMachine); do lsof -p "$p" 2>/dev/null | grep -q "$DZT_DISK" && echo "$p"; done)
  helper=$(pgrep -f "doze-vmm --run $DZT_RUN( |$)")
  [ -n "$vz" ] && kill -9 $vz $helper 2>/dev/null
  sleep 3; pkill -TERM -f "doze-containers[d] .*--run $DZT_RUN( |$)"; sleep 10   # one VM start per 10 s at most
  $DZT_RESTART >/dev/null 2>&1
  docker rm -f kt >/dev/null 2>&1
  out=$(docker run --rm -v ktv:/v $image node -e '
const fs=require("fs");const n=+process.argv[1];let bad=[];for(let i=0;i<=n;i++){try{const s=fs.readFileSync("/v/r"+i);
 if(!s.toString("latin1",0,20).startsWith("record "+i+" ")||s.length<4007)bad.push(i)}catch(e){bad.push(i)}}
console.log(bad.length?"LOST "+bad.join(","):"ok")' "$acked")
  echo "round $r: acknowledged through $acked (VM process ${vz:-none} killed): $out"
  [ "$out" = ok ] && [ -n "$vz" ] || fails=$((fails + 1))
  sleep 10
done
docker volume rm -f ktv >/dev/null 2>&1
echo "failures: $fails of $rounds"
[ "$fails" = 0 ]
