#!/usr/bin/env bash
# doze-containers beside Colima on one Mac: the steps of docs/compare/colima.md, one subcommand each.
#
#   bench.sh doze-up NAME SET [daemon flags]   a throwaway engine in /tmp/dzb-NAME from the engine set SET (copied in)
#   bench.sh doze-down NAME                     its daemon and VM helper, by exact PID (the folder stays, for `disk`)
#   bench.sh colima-up [colima flags]           the throwaway profile `dozebench`, never made the active context
#   bench.sh colima-down                        `colima stop -p dozebench`
#   bench.sh pull ENGINE                        the images of the workload, into ENGINE (`colima` or a doze NAME)
#   bench.sh workload ENGINE PORT [sleep]       postgres:16-alpine, redis:7-alpine, nginx:alpine on PORT; `sleep` adds
#                                               doze's label dev.doze.sleep=120 (a stack's default idle time)
#   bench.sh clear ENGINE                       removes the workload's containers
#   bench.sh cold ENGINE RUNS SET [flags]       engine stopped -> first `docker run --rm hello-world` answered, RUNS times
#   bench.sh first ENGINE PORT                  ms of the first request to nginx (curl time_total), and what it found
#   bench.sh vm-asleep NAME SET PORT RUNS       a doze engine with a 30 s warm window (not the default 30 min): the first
#                                               request once the containers slept and then the VM stopped
#   bench.sh disk ENGINE                      bytes the engine holds on disk (du: allocated blocks, sparse files count
#                                               what they use)
#   bench.sh restore-check FILE                 your Colima profiles, Docker contexts and default profile's containers, against FILE
#
# Every docker command names its engine: `--context colima-dozebench`, or DOCKER_HOST=unix:///tmp/dzb-NAME/run/docker.sock.
# Nothing here touches another Colima profile, the active Docker context, ~/.doze or a running doze. No sudo.
set -uo pipefail

PROFILE=dozebench
CTX=colima-$PROFILE
IMAGES=(postgres:16-alpine redis:7-alpine nginx:alpine hello-world)

dk() { # dk ENGINE docker-args...
  local e=$1; shift
  if [[ $e == colima ]]; then docker --context "$CTX" "$@"; else DOCKER_HOST="unix:///tmp/dzb-$e/run/docker.sock" docker "$@"; fi
}
now_ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time*1000'; }

doze_up() { # NAME SET flags...
  local name=$1 set=$2; shift 2
  local T=/tmp/dzb-$name
  mkdir -p "$T/set" "$T/data" "$T/run"
  [[ -x $T/set/doze-containersd ]] || cp -L "$set"/{doze-containersd,doze-vmm,Image,initramfs.cpio,manifest.json} "$T/set/"
  (env -u DOZE_HOME DOZE_ZONE=off nohup "$T/set/doze-containersd" --data "$T/data" --run "$T/run" --assets "$T/set" \
    --log "$T/engine.log" --no-names --idle-exit-secs never "$@" >"$T/stdout.log" 2>&1 & echo $! >"$T/daemon.pid")
  for _ in $(seq 1 200); do [[ -S $T/run/docker.sock ]] && break; sleep 0.05; done
  [[ -S $T/run/docker.sock ]] || { echo "doze-up $name: no socket"; return 1; }
}

doze_down() {
  local T=/tmp/dzb-$1 pid
  pid=$(cat "$T/daemon.pid" 2>/dev/null)
  [[ -n $pid ]] && kill "$pid" 2>/dev/null
  for _ in $(seq 1 100); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
  # The VM's helper outlives the daemon by design: this engine's, by its exact PID.
  for pid in $(pgrep -f "^$T/set/doze-vmm"); do kill "$pid"; done
  for _ in $(seq 1 100); do [[ -z $(pgrep -f "^$T/set/doze-vmm") ]] && break; sleep 0.1; done
}

colima_up() { colima start -p "$PROFILE" --activate=false "$@"; }
colima_down() { colima stop -p "$PROFILE"; }

workload() { # ENGINE PORT [sleep]
  local e=$1 port=$2 label=()
  [[ ${3:-} == sleep ]] && label=(--label dev.doze.sleep=120)
  dk "$e" run -d --name bench-pg -e POSTGRES_PASSWORD=bench ${label[@]+"${label[@]}"} postgres:16-alpine >/dev/null &&
  dk "$e" run -d --name bench-redis ${label[@]+"${label[@]}"} redis:7-alpine >/dev/null &&
  dk "$e" run -d --name bench-web -p "127.0.0.1:$port:80" ${label[@]+"${label[@]}"} nginx:alpine >/dev/null || return 1
  for _ in $(seq 1 120); do
    dk "$e" exec bench-pg pg_isready -q -U postgres 2>/dev/null && curl -sf -o /dev/null "http://127.0.0.1:$port/" && return 0
    sleep 0.5
  done
  echo "workload $e: not ready"; return 1
}

clear_() { dk "$1" rm -f bench-pg bench-redis bench-web >/dev/null 2>&1; }

cold() { # ENGINE RUNS SET flags...
  local e=$1 runs=$2 set=${3:-}; shift 3 || shift $#
  for i in $(seq 1 "$runs"); do
    if [[ $e == colima ]]; then
      colima_down >/dev/null 2>&1
      local t0; t0=$(now_ms)
      colima_up "$@" >/dev/null 2>&1 && dk colima run --rm hello-world >/dev/null
      echo "{\"engine\":\"colima\",\"run\":$i,\"cold_start_ms\":$(( $(now_ms) - t0 ))}"
    else
      doze_down "$e"
      local t0; t0=$(now_ms)
      doze_up "$e" "$set" "$@" && dk "$e" run --rm hello-world >/dev/null
      echo "{\"engine\":\"doze-$e\",\"run\":$i,\"cold_start_ms\":$(( $(now_ms) - t0 ))}"
    fi
  done
}

first() { # ENGINE PORT
  local e=$1 port=$2 state ms
  state=$(dk "$e" inspect -f '{{index .Config.Labels "dev.doze.state"}}' bench-web 2>/dev/null)
  local vm=up; [[ $e != colima && -z $(pgrep -f "^/tmp/dzb-$e/set/doze-vmm") ]] && vm=down
  ms=$(curl -s -o /dev/null -w '%{time_total}' --max-time 60 "http://127.0.0.1:$port/")
  echo "{\"engine\":\"$e\",\"t\":\"$(date +%H:%M:%S)\",\"state\":\"${state:-running}\",\"vm\":\"$vm\",\"first_request_ms\":$(awk -v s="$ms" 'BEGIN{printf "%.1f", s*1000}')}"
}

vm_asleep() { # NAME SET PORT RUNS: first requests once the containers slept and then the VM stopped too
  local name=$1 set=$2 port=$3 runs=$4
  # Not doze's default: the VM's warm window is 30 minutes. 30 s here, so that five runs take minutes, not hours.
  doze_up "$name" "$set" --warm-secs 30 && workload "$name" "$port" sleep || return 1
  for _ in $(seq 1 "$runs"); do
    for _ in $(seq 1 120); do [[ -z $(pgrep -f "^/tmp/dzb-$name/set/doze-vmm") ]] && break; sleep 5; done
    sleep 5
    first "$name" "$port"
  done
  clear_ "$name"; doze_down "$name"
}

disk() {
  local e=$1 kb
  if [[ $e == colima ]]; then
    kb=$(du -sk "$HOME/.colima/_lima/colima-$PROFILE" "$HOME/.colima/_lima/_disks/colima-$PROFILE" "$HOME/.colima/$PROFILE" 2>/dev/null | awk '{s+=$1} END {print s}')
  else
    kb=$(du -sk "/tmp/dzb-$e/data" "/tmp/dzb-$e/set" 2>/dev/null | awk '{s+=$1} END {print s}')
  fi
  echo "{\"engine\":\"$e\",\"disk_mb\":$(( kb / 1024 ))}"
}

owner_state() {
  colima list 2>&1 | grep -v "^$PROFILE " | grep -v " $PROFILE "
  echo ---; docker context ls --format '{{.Name}} {{.Current}} {{.DockerEndpoint}}' | grep -v "$CTX"
  echo ---; docker context show
  echo ---; docker --context colima ps -q | sort
}

cmd=${1:?usage: see the top of $0}; shift
case $cmd in
  doze-up) doze_up "$@" ;;
  doze-down) doze_down "$@" ;;
  colima-up) colima_up "$@" ;;
  colima-down) colima_down ;;
  pull) for i in "${IMAGES[@]}"; do dk "$1" pull -q "$i" >/dev/null || exit 1; done ;;
  workload) workload "$@" ;;
  clear) clear_ "$@" ;;
  cold) cold "$@" ;;
  first) first "$@" ;;
  vm-asleep) vm_asleep "$@" ;;
  disk) disk "$@" ;;
  owner-state) owner_state ;;
  restore-check) diff <(owner_state) "$1" && echo "Colima profiles, Docker contexts and containers: unchanged" ;;
  *) echo "unknown: $cmd"; exit 2 ;;
esac
