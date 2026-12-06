#!/bin/bash
# binds-bench.sh: what a folder bound from the Mac costs, measured on a REAL engine and its VM: small files and
# one large file against a named volume, how soon a watcher in a container hears a change made on the Mac, and
# what bound folders add to a wake. Prints a table for STATUS.md; the numbers are this Mac's, under its load.
#
# Like binds.sh it runs an engine of its own (a throwaway home under /tmp, its own socket), stops it by PID and
# leaves nothing. It writes about 1.2 GB under $HOME/.doze-binds-bench.<pid> and removes it. About six minutes.
#
#   DOZE_CONTAINERS_ASSETS="$T/assets" DOZE_BIN="$T/release" spikes/e0-containers/engine/binds-bench.sh [files|large|events|wake]...
#
# BENCH_FILES (10000), BENCH_MB (1024), BENCH_RUNS (3), BENCH_TREE (50000: the big tree of the events part).
set -u
here=$(cd "$(dirname "$0")" && pwd); repo=$(cd "$here/../../.." && pwd)
[ "$(uname -s)" = Darwin ] || { echo "binds-bench.sh is the macOS run"; exit 2; }
command -v docker >/dev/null && command -v bun >/dev/null || { echo "binds-bench.sh needs docker and bun on PATH"; exit 2; }
bin=${DOZE_BIN:-${CARGO_TARGET_DIR:-$repo/target}/release}
newest=$(ls -td "$repo"/target/containers-assets/*/manifest.json 2>/dev/null | head -1)
assets=${DOZE_CONTAINERS_ASSETS:-${newest%/manifest.json}}
client=$bin/dzc-test; [ -x "$client" ] || client=$bin/dzc
[ -x "$bin/doze-containersd" ] && [ -x "$client" ] && [ -f "$assets/Image" ] || { echo "binds-bench.sh: set DOZE_BIN and DOZE_CONTAINERS_ASSETS"; exit 2; }
parts=${*:-files large events wake}
FILES=${BENCH_FILES:-10000} MB=${BENCH_MB:-1024} RUNS=${BENCH_RUNS:-3} TREE=${BENCH_TREE:-50000}
A=public.ecr.aws/docker/library/alpine:3.20 NODE=public.ecr.aws/docker/library/node:22-alpine
N=dzbb$$
home=$(mktemp -d /tmp/dzb-bench.XXXXXX); H=$HOME/.doze-binds-bench.$$
export DOZE_HOME=$home DOZE_CONTAINERS_DATA=$home/containers/data DOZE_CONTAINERS_RUN=$home/containers/run
export DOZE_CONTAINERS_ASSETS=$assets DOCKER_HOST=unix://$home/containers/run/docker.sock
unset DOCKER_CONTEXT
gone() { ! kill -0 "$1" 2>/dev/null; }
wait_gone() { for _ in $(seq 1 100); do gone "$1" && return 0; sleep 0.1; done; return 1; }
now_ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
median() { sort -n | awk '{ a[NR] = $1 } END { if (NR) print a[int((NR + 1) / 2)] }'; }
vm_pid() { cat "$DOZE_CONTAINERS_RUN/vmm.lock" 2>/dev/null; }
vm_sleep() { "$client" engine stop --force >/dev/null 2>&1; local pid; pid=$(vm_pid); [ -z "$pid" ] || wait_gone "$pid"; }
daemon_pid=
cleanup() {
  trap - EXIT INT TERM
  [ -z "${watcher:-}" ] || kill "$watcher" 2>/dev/null
  if [ -n "$daemon_pid" ] && ! gone "$daemon_pid"; then
    ids=$(docker ps -aq 2>/dev/null); [ -z "$ids" ] || docker rm -f -v $ids >/dev/null 2>&1
    docker volume rm $N-vol >/dev/null 2>&1; docker rmi $N-inotify >/dev/null 2>&1
    local vm; vm=$(vm_pid); "$client" engine stop --force >/dev/null 2>&1
    kill "$daemon_pid" 2>/dev/null; wait_gone "$daemon_pid"
    [ -z "$vm" ] || wait_gone "$vm" || kill "$vm" 2>/dev/null
  fi
  rm -rf "$H" "$home"
}
# An image: pulled, or with BINDS_IMAGES=DIR loaded from DIR (and saved there after the first pull), since every
# run starts from an empty store and a registry limits how often one address may pull.
image() {
  local tar=${BINDS_IMAGES:+$BINDS_IMAGES/$(printf %s "$1" | tr "/:" "__").tar}
  if [ -n "$tar" ] && [ -f "$tar" ]; then docker load -q -i "$tar" >/dev/null 2>&1 && return 0; fi
  docker pull -q "$1" >/dev/null || return 1
  [ -z "$tar" ] || { mkdir -p "$BINDS_IMAGES" && docker save -o "$tar" "$1"; }
}
trap cleanup EXIT; trap 'exit 130' INT TERM
mkdir -p "$H/bind"
"$bin/doze-containersd" --home "$home" --assets "$assets" --idle-exit-secs never --sleep-heavy-secs never >> "$home/daemon.out" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do docker version >/dev/null 2>&1 && break; sleep 0.05; done
image $A || { echo "cannot pull $A"; exit 1; }
echo "machine: $(sysctl -n machdep.cpu.brand_string), macOS $(sw_vers -productVersion), load $(sysctl -n vm.loadavg | tr -d '{}')"

# Times one command inside the container, in ms, by the guest's own clock (/proc/uptime: 10 ms steps).
inside='t() { a=$(cut -d" " -f1 /proc/uptime); "$@" >/dev/null 2>&1; b=$(cut -d" " -f1 /proc/uptime); awk -v a=$a -v b=$b "BEGIN { printf \"%d\", (b - a) * 1000 }"; }
cold() { sync; echo 3 > /proc/sys/vm/drop_caches; }'

row() { # row LABEL BIND_MS VOLUME_MS
  awk -v l="$1" -v b="$2" -v v="$3" 'BEGIN { printf "| %s | %s | %s | %s |\n", l, b, v, (v > 0 ? sprintf("%.1f", b / v) : "-") }'
}

if [[ " $parts " == *" files "* ]]; then
  echo; echo "## $FILES small files (a node_modules shape, 0.2 to 4 kB each), median of $RUNS, ms"
  echo "| | bind from the Mac | named volume | bind / volume |"; echo "|---|---|---|---|"
  script="$inside"'
  mkdir -p /tmp/src && cd /tmp/src && i=0 && while [ $i -lt '"$FILES"' ]; do d=pkg$((i / 50))/lib; mkdir -p $d; head -c $((200 + (i * 37) % 3800)) /dev/urandom > $d/f$i.js; i=$((i + 1)); done
  tar cf /tmp/tree.tar -C /tmp/src . && rm -rf /tmp/src
  for where in /b /v; do for run in '"$(seq -s ' ' 1 "$RUNS")"'; do
    rm -rf $where/t; mkdir -p $where/t
    echo "$where unpack $(t tar xf /tmp/tree.tar -C $where/t)"
    echo "$where walk-warm $(t find $where/t -type f -exec stat -c %s {} +)"
    echo "$where read-warm $(t find $where/t -type f -exec cat {} +)"
    cold; echo "$where walk-cold $(t find $where/t -type f -exec stat -c %s {} +)"
    cold; echo "$where read-cold $(t find $where/t -type f -exec cat {} +)"
    echo "$where remove $(t rm -rf $where/t)"
  done; done'
  docker run --rm --privileged -v "$H/bind:/b" -v $N-vol:/v $A sh -c "$script" > "$home/files.out" 2>&1
  for what in "unpack:unpack a tarball of $FILES files" "walk-warm:stat every file, warm" "walk-cold:stat every file, guest cache dropped" "read-warm:read every file, warm" "read-cold:read every file, guest cache dropped" "remove:remove the tree"; do
    key=${what%%:*}
    row "${what#*:}" "$(awk -v k="$key" '$1 == "/b" && $2 == k { print $3 }' "$home/files.out" | median)" "$(awk -v k="$key" '$1 == "/v" && $2 == k { print $3 }' "$home/files.out" | median)"
  done
fi

if [[ " $parts " == *" large "* ]]; then
  echo; echo "## One file of $MB MiB, median of $RUNS, ms (MiB/s in brackets for the bind)"
  echo "| | bind from the Mac | named volume | bind / volume |"; echo "|---|---|---|---|"
  script="$inside"'
  for where in /b /v; do for run in '"$(seq -s ' ' 1 "$RUNS")"'; do
    rm -f $where/big
    echo "$where write $(t dd if=/dev/zero of=$where/big bs=1M count='"$MB"' conv=fsync)"
    cold; echo "$where read $(t dd if=$where/big of=/dev/null bs=1M)"
    rm -f $where/big
  done; done'
  docker run --rm --privileged -v "$H/bind:/b" -v $N-vol:/v $A sh -c "$script" > "$home/large.out" 2>&1
  for what in "write:sequential write, then fsync" "read:sequential read, guest cache dropped"; do
    key=${what%%:*}
    b=$(awk -v k="$key" '$1 == "/b" && $2 == k { print $3 }' "$home/large.out" | median)
    v=$(awk -v k="$key" '$1 == "/v" && $2 == k { print $3 }' "$home/large.out" | median)
    row "${what#*:}" "$b ($(awk -v b="$b" -v m="$MB" 'BEGIN { printf "%d", m * 1000 / (b > 0 ? b : 1) }'))" "$v" | awk -F'|' -v b="$b" -v v="$v" '{ printf "|%s|%s|%s| %.1f |\n", $2, $3, $4, (v > 0 ? b / v : 0) }'
  done
fi

if [[ " $parts " == *" events "* ]]; then
  echo; echo "## A change on the Mac heard by a watcher in the container: ms from the write on the Mac to the watcher's line"
  echo "arriving back on the Mac (so the container's output stream is in it), 10 changes of each kind"
  echo "| tree | watcher | change | min | median | max | missed |"; echo "|---|---|---|---|---|---|---|"
  tree() { # tree DIR FILES: a source folder to watch, beside a node_modules of FILES files
    mkdir -p "$1/src"; echo one > "$1/src/app.js"
    bun -e 'const fs = require("fs"); const [dir, files] = [process.argv[1], Number(process.argv[2])];
      for (let i = 0; i < files; i++) { const d = dir + "/node_modules/p" + Math.floor(i / 100); if (i % 100 === 0) fs.mkdirSync(d, { recursive: true }); fs.writeFileSync(d + "/f" + i + ".js", "module.exports = " + i + ";\n"); }' "$1" "$2"
  }
  tree "$H/small" 0; tree "$H/big" "$TREE"
  image $NODE 2>/dev/null || echo "(no $NODE: the fs.watch rows are skipped)"
  # inotify-tools is not in the image: installed in a container, which is then kept as an image.
  docker run --name $N-tools $A apk add --no-cache -q inotify-tools >/dev/null 2>&1 && docker commit $N-tools $N-inotify >/dev/null 2>&1 \
    || echo "(inotify-tools could not be installed: the inotifywait rows are skipped)"
  docker rm -f $N-tools >/dev/null 2>&1
  for size in small big; do
    for watcher_name in inotifywait fs.watch; do
      case $watcher_name in
        inotifywait) docker image inspect $N-inotify >/dev/null 2>&1 || continue
          cmd=(docker run --rm --name $N-w -v "$H/$size:/app" $N-inotify inotifywait -m -q -e modify,create,delete,moved_to,close_write --format '%e %f' /app/src) ;;
        fs.watch) docker image inspect $NODE >/dev/null 2>&1 || continue
          cmd=(docker run --rm --name $N-w -v "$H/$size:/app" $NODE node -e 'require("fs").watch("/app/src", (e, f) => console.log(e, f)); console.log("watching")') ;;
      esac
      bun "$here/binds-events.ts" "$H/$size/src" "$(find "$H/$size" | wc -l | tr -d ' ') entries" "$watcher_name" -- "${cmd[@]}"
      docker rm -f $N-w >/dev/null 2>&1
    done
  done
fi

if [[ " $parts " == *" wake "* ]]; then
  echo; echo "## docker start from a VM that is shut down, by how many folders the container binds: ms, median of 5"
  echo "(the whole wait as the docker CLI sees it: the helper, the boot, the agent, the folders shared, the start)"
  echo "| folders bound | min | median | max |"; echo "|---|---|---|---|"
  for n in 0 1 10; do
    args=(); for i in $(seq 1 $n); do mkdir -p "$H/w$n/d$i"; args+=(-v "$H/w$n/d$i:/m$i"); done
    docker create --name $N-w$n ${args[@]+"${args[@]}"} $A sleep 3600 >/dev/null
    : > "$home/wake.$n"
    for _ in 1 2 3 4 5; do
      vm_sleep; t0=$(now_ms); docker start $N-w$n >/dev/null; echo $(( $(now_ms) - t0 )) >> "$home/wake.$n"
      docker stop -t 0 $N-w$n >/dev/null
    done
    docker rm -f $N-w$n >/dev/null
    echo "| $n | $(sort -n "$home/wake.$n" | head -1) | $(median < "$home/wake.$n") | $(sort -n "$home/wake.$n" | tail -1) |"
  done
fi
