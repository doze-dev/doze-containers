#!/bin/bash
# powercut-vm.sh start|writer|check ACKS: the VM's side of powercut.sh (as root, the engine installed).
#   start    makes the round's things and starts, detached, what is cut in the middle: a pull of a removed image,
#            a build, a container writing to its own layer, and a second volume writer without acknowledgements.
#   writer   the acknowledged volume writer, attached: each record "rec N" is appended, `sync FILE` returns, then
#            "ack N" is printed; the lines reach the Mac over ssh, so an ack the Mac holds was durable in the VM.
#   check    after the boot, the acks on stdin: the engine answers and is consistent; every acknowledged record is
#            in the volume, whole and in order (one unacknowledged partial record may end it); every blob in the
#            store hashes to its name; the pulled image and the built tag are whole (they run) or absent; every
#            listed image can be inspected; the operations work again.
set -u
export DOCKER_HOST=unix:///run/doze-containers/docker.sock DOCKER_CONFIG=/var/tmp/pc-cfg   # buildx: the engine's builder
export DOZE_CONTAINERS_RUN=/run/doze-containers; mkdir -p $DOCKER_CONFIG
DATA=/var/lib/doze-containers
A=public.ecr.aws/docker/library/alpine:3.20
PULL=${KT_PULL:-public.ecr.aws/docker/library/node:22-alpine}
N=pc; W=/var/tmp/pc
VOLF=$DATA/host/volumes/$N-wvol/_data/log
fails=0
bad() { echo "FAIL  $*"; fails=$((fails+1)); }
ok() { echo "PASS  $*"; }

case "${1:-}" in
start)
  rm -rf $W; mkdir -p $W/ctx
  docker rm -f $N-writer $N-layer $N-free >/dev/null 2>&1; docker volume rm -f $N-wvol >/dev/null 2>&1
  docker volume create $N-wvol >/dev/null
  docker rmi -f "$PULL" $N-build:1 >/dev/null 2>&1
  printf 'FROM %s\nRUN dd if=/dev/urandom of=/big bs=1M count=24 2>/dev/null\nRUN for i in $(seq 300); do echo $i > /n$i; done\nRUN echo whole > /marker\n' "$A" >$W/ctx/Dockerfile
  setsid nohup docker pull -q "$PULL" >$W/pull.out 2>&1 </dev/null &
  setsid nohup env DOCKER_BUILDKIT=0 docker build -q --no-cache -t $N-build:1 $W/ctx >$W/build.out 2>&1 </dev/null &
  docker run -d --name $N-layer $A sh -c 'i=0; while :; do dd if=/dev/zero of=/f$((i%50)) bs=64k count=16 2>/dev/null; i=$((i+1)); done' >/dev/null
  docker run -d --name $N-free -v $N-wvol:/v $A sh -c 'while :; do head -c 65536 /dev/urandom >> /v/free; done' >/dev/null
  echo started
  ;;
writer)
  exec docker run --rm --name $N-writer -v $N-wvol:/v $A sh -c \
    'pad=$(head -c 200 /dev/zero | tr "\0" x); i=0; while :; do echo "rec $i $pad" >> /v/log; sync /v/log; echo "ack $i"; i=$((i+1)); done'
  ;;
check)
  cat > $W.acks
  for _ in $(seq 150); do timeout 5 docker version >/dev/null 2>&1 && break; sleep 0.2; done
  timeout 5 docker version >/dev/null 2>&1 && ok "the engine answers after the boot" || { bad "the engine does not answer"; exit 1; }
  r=$(awk -v acks=$W.acks '
    BEGIN { last = -1; while ((getline l < acks) > 0) if (l ~ /^ack [0-9]+$/) { split(l, a, " "); last = a[2] } }
    { if ($0 ~ /^rec [0-9]+ x{200}$/) { if ($2 != n) { print "out of order at line " NR; bad=1; exit } n++ } else { partial++; pline = NR } }
    END { if (bad) exit 1
          if (partial > 1 || (partial == 1 && pline != NR)) { print partial " partial records, not only at the end"; exit 1 }
          if (n - 1 < last) { print "acknowledged up to " last " but the file holds 0.." n-1; exit 1 }
          print "records 0.." n-1 ", acknowledged 0.." last (partial ? ", one partial record at the end" : "") }' "$VOLF")
  [ $? -eq 0 ] && ok "volume: $r" || bad "volume: $r"
  nb=0; nbad=0
  while IFS= read -r f; do nb=$((nb+1)); [ "$(sha256sum "$f" | cut -c1-64)" = "$(basename "$f")" ] || { nbad=$((nbad+1)); echo "  blob $(basename "$f")"; }; done \
    < <(find $DATA/store/blobs/sha256 -type f)
  [ $nbad -eq 0 ] && ok "every blob ($nb) hashes to its name" || bad "$nbad of $nb blobs do not hash to their names"
  for id in $(docker ps -aq); do docker inspect "$id" >/dev/null 2>&1 || bad "container $id listed, not inspectable"; done
  for id in $(docker images -q | sort -u); do docker image inspect "$id" >/dev/null 2>&1 || bad "image $id listed, not inspectable"; done
  echo "  containers: $(docker ps -a --filter name=$N- --format '{{.Names}}={{.State}}' | tr '\n' ' ')"
  if docker image inspect "$PULL" >/dev/null 2>&1; then
    timeout 60 docker run --rm "$PULL" node -e 0 >/dev/null 2>&1 && ok "the cut pull: listed and whole" || bad "the cut pull is listed but does not run"
  else ok "the cut pull: absent"; fi
  if docker image inspect $N-build:1 >/dev/null 2>&1; then
    [ "$(timeout 30 docker run --rm $N-build:1 cat /marker 2>&1)" = whole ] && ok "the cut build: listed and whole" || bad "the cut build is listed and not whole"
  else ok "the cut build: absent"; fi
  docker rm -f $N-layer $N-free $N-writer >/dev/null 2>&1
  for t in 1 2 3; do timeout 300 docker pull -q "$PULL" >/dev/null 2>&1 && break; sleep $((t*10)); done
  timeout 60 docker run --rm "$PULL" node -e 0 >/dev/null 2>&1 && ok "a pull afterwards runs" || bad "the pull afterwards"
  timeout 120 env DOCKER_BUILDKIT=0 docker build -q -t $N-build:2 $W/ctx >/dev/null 2>&1 && [ "$(docker run --rm $N-build:2 cat /marker)" = whole ] \
    && ok "a build afterwards is whole" || bad "the build afterwards"
  docker rmi -f $N-build:1 $N-build:2 >/dev/null 2>&1
  timeout 30 docker run --rm -v $N-wvol:/v $A sh -c 'echo after >> /v/log; sync /v/log' >/dev/null 2>&1 && tail -1 "$VOLF" | grep -qx after \
    && ok "a volume write afterwards" || bad "the volume write afterwards"
  echo "failed: $fails"
  exit $(( fails > 0 ))
  ;;
*) echo "usage: $0 start|writer|check" >&2; exit 2 ;;
esac
