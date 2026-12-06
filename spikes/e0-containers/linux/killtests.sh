#!/bin/bash
# killtests.sh [ROUNDS] [OPS] [TARGETS]: SIGKILL of the daemon or the agent at a random moment during a pull, a burst
# of runs, a build or a volume writer, ROUNDS times for each operation and each target (default 20; OPS default
# "pull run build volume", TARGETS default "daemon agent"). After each kill the engine must come back by itself
# (socket activation) and be consistent:
#   - it answers; every container and image it lists can be inspected; every listed image of the round runs;
#   - nothing half-made is listed: a pulled image is whole (it runs) or absent, a built tag is the build's whole
#     result (its last step's file is there) or absent, a container is listed with a state Docker knows or absent;
#   - every blob written since the round began hashes to its name (content addressing);
#   - acknowledged data survives: each record the volume writer acknowledged (printed after `sync FILE`) is in the
#     volume's file, records are whole and in order, at most one unacknowledged partial record at the end;
#   - the operation works again afterwards (pull, run, build, write).
# At the end the engine is stopped and nothing of it may be left (agent, cgroups, mounts, bridges, table, loop
# devices). One line per round, a summary, exit non-zero on any failure. As root in a test VM (install.sh).
set -u
ROUNDS=${1:-20}; OPS=${2:-pull run build volume}; TARGETS=${3:-daemon agent}
export DOCKER_HOST=unix:///run/doze-containers/docker.sock
export DOZE_CONTAINERS_RUN=/run/doze-containers
DATA=/var/lib/doze-containers
A=public.ecr.aws/docker/library/alpine:3.20
PULL=${KT_PULL:-public.ecr.aws/docker/library/node:22-alpine}
N=kt; fails=0; rounds=0
W=$(mktemp -d /tmp/kt.XXXX)
# A configuration of its own: buildx's builder is then the engine's (a battery may have left a docker-container one).
export DOCKER_CONFIG=$W/cfg; mkdir -p "$DOCKER_CONFIG"
log() { printf '%s\n' "$*"; }
bad() { printf '%s\n' "$*" >>"$W/bad"; }
agent_pid() { cat /run/doze-containers/agent/agent.lock 2>/dev/null; }
daemon_pid() { pgrep -f 'doze-containers[d]( |$)' | head -1; }
rand_ms() { echo $(( $1 + RANDOM % ($2 - $1 + 1) )); }
sleep_ms() { sleep "$(awk -v m="$1" 'BEGIN{printf "%.3f", m/1000}')"; }

kill_target() { # kill_target daemon|agent: SIGKILL, and say what was killed
  local pid
  if [ "$1" = daemon ]; then pid=$(daemon_pid); else pid=$(agent_pid); fi
  if [ -n "$pid" ] && kill -9 "$pid" 2>/dev/null; then echo "$pid"; else echo none; fi
}

answers() { # the engine answers again within 30 s (the next connection starts a daemon)
  for _ in $(seq 150); do timeout 5 docker version >/dev/null 2>&1 && return 0; sleep 0.2; done; return 1
}

blobs_hash() { # every blob newer than the round's marker hashes to its name
  local f n=0
  while IFS= read -r f; do
    n=$((n+1))
    [ "$(sha256sum "$f" | cut -c1-64)" = "$(basename "$f")" ] || bad "blob $(basename "$f") does not hash to its name"
  done < <(find $DATA/store/blobs/sha256 -type f -newer "$W/mark" 2>/dev/null)
  echo $n
}

consistent() { # the engine's lists answer and each entry can be inspected
  local id out
  answers || { bad "the engine does not answer 30 s after the kill"; return; }
  out=$(timeout 20 docker ps -aq 2>&1) || { bad "docker ps: $out"; return; }
  for id in $out; do
    timeout 10 docker inspect -f '{{.State.Status}}' "$id" 2>/dev/null | grep -qxE 'created|running|paused|restarting|exited|dead|removing' \
      || bad "container $id listed but not inspectable"
  done
  out=$(timeout 20 docker images -q 2>&1) || { bad "docker images: $out"; return; }
  for id in $(sort -u <<<"$out"); do
    timeout 10 docker image inspect "$id" >/dev/null 2>&1 || bad "image $id listed but not inspectable"
  done
  timeout 20 docker volume ls -q >/dev/null 2>&1 || bad "docker volume ls fails"
  timeout 20 docker network ls -q >/dev/null 2>&1 || bad "docker network ls fails"
}

# --- the operations: each starts in the background, writes its pid to $W/op.pid ---------------------------------
op_pull_start() { docker rmi -f "$PULL" >/dev/null 2>&1; docker pull -q "$PULL" >"$W/op.out" 2>&1 & echo $! >"$W/op.pid"; }
op_pull_window() { rand_ms 200 8000; }   # node:22-alpine takes about 6.5 s here: some kills land after it
op_pull_check() {
  if docker image inspect "$PULL" >/dev/null 2>&1; then
    timeout 60 docker run --rm "$PULL" node -e 'process.exit(0)' >/dev/null 2>&1 || bad "pulled image listed but does not run"
    echo listed
  else echo absent; fi
  for t in 1 2 3; do timeout 300 docker pull -q "$PULL" >/dev/null 2>&1 && break; sleep $((t*10)); done
  timeout 60 docker run --rm "$PULL" node -e 'process.exit(0)' >/dev/null 2>&1 || bad "the pull again does not give an image that runs"
}

op_run_start() {
  ( for k in 1 2 3 4; do
      ( for j in 1 2 3 4 5 6; do
          docker run -d --name $N-run-$k-$j -v $N-rvol:/v $A sh -c "echo $k$j > /v/f$k; sleep 30" >/dev/null 2>&1
          docker run --rm $A true >/dev/null 2>&1
          docker rm -f $N-run-$k-$j >/dev/null 2>&1
        done ) &
    done; wait ) >/dev/null 2>&1 & echo $! >"$W/op.pid"
}
op_run_window() { rand_ms 20 1500; }
op_run_check() {
  local c
  for c in $(docker ps -aq --filter name=$N-run- 2>/dev/null); do
    timeout 30 docker rm -f "$c" >/dev/null 2>&1 || bad "container $c cannot be removed"
  done
  [ -z "$(docker ps -aq --filter name=$N-run- 2>/dev/null)" ] || bad "removed containers still listed"
  timeout 30 docker run --rm -v $N-rvol:/v $A true >/dev/null 2>&1 || bad "a run fails afterwards"
  echo ok
}

mkdir -p "$W/ctx"
printf 'FROM %s\nRUN dd if=/dev/urandom of=/big bs=1M count=24 2>/dev/null\nCOPY f* /files/\nRUN for i in $(seq 200); do echo $i > /n$i; done\nARG R\nRUN echo "done $R" > /marker\n' "$A" >"$W/ctx/Dockerfile"
for i in $(seq 50); do head -c 20000 /dev/urandom > "$W/ctx/f$i"; done
op_build_start() {
  local legacy=$((rounds % 2))
  # Odd rounds the classic builder (POST /build), even ones BuildKit through buildx (`--load`: the engine's buildx
  # builder is a docker-container one, whose result is only in its cache without it).
  if [ $legacy = 1 ]; then
    ( DOCKER_BUILDKIT=0 docker build -q --no-cache --build-arg R=$rounds -t $N-build:$rounds "$W/ctx" ) >"$W/op.out" 2>&1 &
  else
    ( docker buildx build --load -q --no-cache --build-arg R=$rounds -t $N-build:$rounds "$W/ctx" ) >"$W/op.out" 2>&1 &
  fi
  echo $! >"$W/op.pid"
}
op_build_window() { rand_ms 100 4000; }
op_build_check() {
  local m
  if docker image inspect $N-build:$rounds >/dev/null 2>&1; then
    m=$(timeout 30 docker run --rm $N-build:$rounds cat /marker 2>&1)
    [ "$m" = "done $rounds" ] || bad "built tag listed but not whole: /marker is '$m'"
    echo listed
  else echo absent; fi
  docker rmi -f $N-build:$rounds >/dev/null 2>&1
  if [ $((rounds % 2)) = 1 ]; then b="env DOCKER_BUILDKIT=0 docker build"; else b="docker buildx build --load"; fi
  timeout 300 $b -q --build-arg R=again -t $N-build:again "$W/ctx" >"$W/again.out" 2>&1 || bad "a build fails afterwards: $(tail -c 200 "$W/again.out")"
  [ "$(timeout 30 docker run --rm $N-build:again cat /marker 2>&1)" = "done again" ] || bad "the build afterwards is not whole"
  docker rmi -f $N-build:again >/dev/null 2>&1
}

VOLF=$DATA/host/volumes/$N-wvol/_data/log
op_volume_start() {
  docker rm -f $N-writer >/dev/null 2>&1; docker volume rm -f $N-wvol >/dev/null 2>&1
  docker volume create $N-wvol >/dev/null
  # Each record: "rec N" and 200 x's; acknowledged (printed) only after `sync FILE` returned.
  docker run --name $N-writer -v $N-wvol:/v $A sh -c \
    'pad=$(head -c 200 /dev/zero | tr "\0" x); i=0; while :; do echo "rec $i $pad" >> /v/log; sync /v/log; echo "ack $i"; i=$((i+1)); done' \
    >"$W/acks" 2>/dev/null & echo $! >"$W/op.pid"
}
op_volume_window() { rand_ms 300 3000; }
check_records() { # check_records FILE ACKS: whole records in order from 0, every acknowledged one present
  awk -v acks="$2" '
    BEGIN { while ((getline l < acks) > 0) if (l ~ /^ack [0-9]+$/) { split(l, a, " "); last = a[2] } ; if (last == "") last = -1 }
    { if ($0 ~ /^rec [0-9]+ x{200}$/) { if ($2 != n) { print "out of order at line " NR ": " $2 " for " n; bad=1; exit } n++ }
      else { partial++; pline = NR } }
    END { if (bad) exit 1
          if (partial > 1 || (partial == 1 && pline != NR)) { print partial " partial records, not only the last"; exit 1 }
          if (n - 1 < last) { print "acknowledged up to " last " but the file holds 0.." n-1; exit 1 }
          print "records 0.." n-1 ", acknowledged 0.." last (partial ? ", one partial at the end" : "") }' "$1"
}
op_volume_check() {
  local r
  timeout 30 docker rm -f $N-writer >/dev/null 2>&1
  r=$(check_records "$VOLF" "$W/acks") || bad "volume: $r"
  echo "$r"
  timeout 30 docker run --rm -v $N-wvol:/v $A sh -c 'echo after >> /v/log; sync /v/log' >/dev/null 2>&1 || bad "a write fails afterwards"
  tail -1 "$VOLF" | grep -qx after || bad "the write afterwards is not in the volume"
}

# --- the rounds -------------------------------------------------------------------------------------------------
docker pull -q $A >/dev/null
for op in $OPS; do
  for target in $TARGETS; do
    for r in $(seq "$ROUNDS"); do
      rounds=$((rounds+1)); rm -f "$W/bad"
      # systemd starts a unit at most 5 times in 10 s (StartLimitBurst, StartLimitIntervalSec), then fails it and
      # its socket: kills at least 3 s apart, as a crash would be. Faster is a crash loop, which systemd stops.
      now=$(date +%s%N); [ -n "${last_kill:-}" ] && gap=$(( (now - last_kill) / 1000000 )) && [ $gap -lt 3000 ] && sleep_ms $((3000 - gap))
      touch "$W/mark"; sleep 0.01
      op_${op}_start
      delay=$(op_${op}_window); sleep_ms "$delay"
      killed=$(kill_target "$target"); last_kill=$(date +%s%N)
      opp=$(cat "$W/op.pid"); timeout 120 tail --pid="$opp" -f /dev/null 2>/dev/null; pkill -9 -P "$opp" 2>/dev/null; kill -9 "$opp" 2>/dev/null; wait "$opp" 2>/dev/null
      consistent
      res=$(op_${op}_check 2>&1)
      nb=$(blobs_hash)
      [ -s "$W/bad" ] && { st=FAIL; fails=$((fails+1)); } || st=PASS
      log "$st  $op/$target round $r: killed $killed after $delay ms; $res; blobs checked $nb"
      [ -s "$W/bad" ] && sed 's/^/      /' "$W/bad"
    done
  done
done

# --- nothing is left once the engine stops ----------------------------------------------------------------------
docker rm -f $(docker ps -aq --filter name=$N-) >/dev/null 2>&1; docker volume rm -f $N-wvol $N-rvol >/dev/null 2>&1
/usr/local/lib/doze-containers/dzc-test engine stop >/dev/null 2>&1; sleep 0.5
end_bad=0
pgrep -x doze-guest >/dev/null && { log "FAIL  after engine stop: an agent is left"; end_bad=1; }
[ "$(find /sys/fs/cgroup/doze-containers -mindepth 1 -maxdepth 1 -type d 2>/dev/null | wc -l)" -eq 0 ] || { log "FAIL  after engine stop: container cgroups left"; end_bad=1; }
grep -q doze-containers /proc/self/mountinfo && { log "FAIL  after engine stop: mounts left"; end_bad=1; }
ip -br link | grep -qE '^(dzc0|dz-)' && { log "FAIL  after engine stop: a bridge left"; end_bad=1; }
nft list tables | grep -q doze_containers && { log "FAIL  after engine stop: a table left"; end_bad=1; }
losetup -l -n -O BACK-FILE | grep -q $DATA && { log "FAIL  after engine stop: a loop device left"; end_bad=1; }
[ $end_bad -eq 0 ] && log "PASS  after engine stop: nothing of the engine is left"
fails=$((fails+end_bad))
rm -rf "$W"
log "rounds: $rounds, failed: $fails"
exit $(( fails > 0 ))
