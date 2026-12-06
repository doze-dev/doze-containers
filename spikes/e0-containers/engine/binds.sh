#!/bin/bash
# binds.sh: folders of the Mac bound into containers, against a REAL engine and its VM, with the real docker CLI
# and Compose plugin. One line per check, PASS or FAIL; exits non-zero if any failed. About three minutes.
#
# It runs an engine of its own and touches nothing else: a throwaway home under /tmp (never ~/.doze), the socket
# inside that home, DOCKER_HOST set for this script only. It stops what it started by exact PID and leaves no VM.
# It never binds the home itself, Desktop, Documents or Downloads (macOS would ask the person).
# It makes and removes: $HOME/.doze-binds-test.<pid>, /tmp/dzb-t.<pid>, and a 32 MB disk image mounted under
# /Volumes (hdiutil, no sudo).
#
#   cargo xtask containers-assets --out "$T/assets"        # kernel (needs Docker), agent, helper
#   cargo build --release -p doze-containers                # the daemon and the test client
#   DOZE_CONTAINERS_ASSETS="$T/assets" DOZE_BIN="$T/release" spikes/e0-containers/engine/binds.sh
#
# DOZE_BIN defaults to ${CARGO_TARGET_DIR:-<repo>/target}/release; DOZE_CONTAINERS_ASSETS to the newest set under
# <repo>/target/containers-assets. BINDS_KEEP=1 leaves the home (and the daemon's log in it) for a look.
set -u
here=$(cd "$(dirname "$0")" && pwd); repo=$(cd "$here/../../.." && pwd)
[ "$(uname -s)" = Darwin ] || { echo "binds.sh is the macOS run; on a Linux host use spikes/e0-containers/linux/binds.sh"; exit 2; }
command -v docker >/dev/null || { echo "binds.sh: no docker CLI on PATH"; exit 2; }
bin=${DOZE_BIN:-${CARGO_TARGET_DIR:-$repo/target}/release}
newest=$(ls -td "$repo"/target/containers-assets/*/manifest.json 2>/dev/null | head -1)
assets=${DOZE_CONTAINERS_ASSETS:-${newest%/manifest.json}}
client=$bin/dzc-test; [ -x "$client" ] || client=$bin/dzc
[ -x "$bin/doze-containersd" ] && [ -x "$client" ] || { echo "binds.sh: no doze-containersd and test client in $bin (DOZE_BIN)"; exit 2; }
[ -f "$assets/Image" ] || { echo "binds.sh: no asset set at '$assets' (DOZE_CONTAINERS_ASSETS)"; exit 2; }

A=public.ecr.aws/docker/library/alpine:3.20
N=dzb$$; fails=0; ran=0
home=$(mktemp -d /tmp/dzb-home.XXXXXX)
H=$HOME/.doze-binds-test.$$        # a folder under the user's home
T=/tmp/dzb-t.$$                    # one under /tmp (which is /private/tmp)
V=/Volumes/DozeBinds$$             # one on another volume
out=$home/out.last
export DOZE_HOME=$home DOZE_CONTAINERS_DATA=$home/containers/data DOZE_CONTAINERS_RUN=$home/containers/run
export DOZE_CONTAINERS_ASSETS=$assets
export DOCKER_HOST=unix://$DOZE_CONTAINERS_RUN/docker.sock
unset DOCKER_CONTEXT
me=$(id -u):$(id -g)

ok() { ran=$((ran+1)); printf 'PASS  %s\n' "$1"; }
no() { ran=$((ran+1)); fails=$((fails+1)); printf 'FAIL  %s\n      %s\n' "$1" "$(printf %s "${2:-}" | tr '\n' ' ' | cut -c1-300)"; }
# is NAME WANT GOT: passes when the two texts are the same.
is() { if [ "$2" = "$3" ]; then ok "$1"; else no "$1" "wanted '$2', got '$3'"; fi; }
# has NAME NEEDLE TEXT: passes when TEXT holds NEEDLE.
has() { case "$3" in *"$2"*) ok "$1" ;; *) no "$1" "no '$2' in: $3" ;; esac; }
hasnt() { case "$3" in *"$2"*) no "$1" "'$2' in: $3" ;; *) ok "$1" ;; esac; }
# Nothing here may hang: every docker command is given a time.
within() { local secs=$1; shift; perl -e 'alarm shift; exec @ARGV or exit 127' "$secs" "$@"; }
d() { within 60 docker "$@"; }
now_ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
gone() { ! kill -0 "$1" 2>/dev/null; }
wait_gone() { for _ in $(seq 1 100); do gone "$1" && return 0; sleep 0.1; done; return 1; }

daemon_pid=
start_daemon() {
  "$bin/doze-containersd" --home "$home" --assets "$assets" --idle-exit-secs never "$@" >> "$home/daemon.out" 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 100); do [ -S "$DOZE_CONTAINERS_RUN/docker.sock" ] && docker version >/dev/null 2>&1 && return 0; sleep 0.05; done
  echo "binds.sh: the daemon did not answer (see $home/daemon.out)"; return 1
}
# The daemon alone: the helper keeps the VM and its containers, as when a daemon exits idle.
stop_daemon() { kill "$daemon_pid" 2>/dev/null; wait_gone "$daemon_pid"; rm -f "$DOZE_CONTAINERS_RUN/docker.sock" "$DOZE_CONTAINERS_RUN/engine.sock"; }
vm_pid() { cat "$DOZE_CONTAINERS_RUN/vmm.lock" 2>/dev/null; }
vm_sleep() { "$client" engine stop --force >/dev/null 2>&1; local pid; pid=$(vm_pid); [ -z "$pid" ] || wait_gone "$pid"; }

cleanup() {
  trap - EXIT INT TERM
  if [ -n "$daemon_pid" ] && ! gone "$daemon_pid"; then
    ids=$(docker ps -aq 2>/dev/null); [ -z "$ids" ] || within 60 docker rm -f -v $ids >/dev/null 2>&1
    local vm; vm=$(vm_pid)
    "$client" engine stop --force >/dev/null 2>&1
    kill "$daemon_pid" 2>/dev/null; wait_gone "$daemon_pid"
    [ -z "$vm" ] || wait_gone "$vm" || { kill "$vm" 2>/dev/null; echo "binds.sh: the VM helper $vm had to be told to stop"; }
  fi
  [ -d "$V" ] && hdiutil detach "$V" -quiet 2>/dev/null
  rm -rf "$H" "$T" "$home/vol.dmg"
  if [ -n "${BINDS_KEEP:-}" ]; then echo "kept: $home"; else rm -rf "$home"; fi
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

mkdir -p "$H/src/sub" "$T" || exit 2
hdiutil create -size 32m -fs APFS -volname "DozeBinds$$" "$home/vol.dmg" -quiet && hdiutil attach "$home/vol.dmg" -quiet -nobrowse
start_daemon || exit 1
image $A || { echo "binds.sh: cannot pull $A"; exit 1; }
run() { d run --rm "$@" 2>&1; }

# ---- 1. A folder under the home, read-write: both sides see the other's files; who owns what ----------------
echo from-mac > "$H/src/in.txt"
got=$(run -v "$H/src:/app" $A sh -c 'cat /app/in.txt; echo from-container > /app/out.txt; stat -c %u:%g /app/out.txt')
is "home, read-write: the container reads the Mac's file and sees its own as root's" "from-mac
0:0" "$got"
is "home, read-write: the container's file is on the Mac" from-container "$(cat "$H/src/out.txt" 2>&1)"
is "owner on the Mac of a file root made in the container: the Mac user" "$me" "$(stat -f %u:%g "$H/src/out.txt")"
sleep 1.2   # the guest keeps a file's owner for about a second: another user is shown root's answer until then
got=$(run -u 1000:1000 -v "$H/src:/app" $A sh -c 'echo u > /app/user.txt && stat -c %u:%g /app/user.txt /app/in.txt | sort -u')
is "uid 1000 in the container writes, and is shown every file as its own" 1000:1000 "$got"
is "owner on the Mac of a file uid 1000 made: the Mac user" "$me" "$(stat -f %u:%g "$H/src/user.txt")"
chmod 600 "$H/src/in.txt"; got=$(run -u 1000:1000 -v "$H/src:/app" $A cat /app/in.txt); chmod 644 "$H/src/in.txt"
is "a 600 file of the Mac user is readable by any user in the container (the Mac checks, as the Mac user)" from-mac "$got"
run -v "$H/src:/app" $A sh -c 'echo x > /app/mode.sh; chmod 751 /app/mode.sh' >/dev/null
is "chmod in the container changes the Mac file's mode" 751 "$(stat -f %Lp "$H/src/mode.sh")"

# ---- 2. Read-only -------------------------------------------------------------------------------------------
got=$(run -v "$H/src:/app:ro" $A sh -c 'cat /app/in.txt; echo x > /app/no.txt; rm /app/in.txt; echo done')
has ":ro reads" from-mac "$got"; has ":ro refuses a write" "Read-only file system" "$got"
[ ! -e "$H/src/no.txt" ] && [ -f "$H/src/in.txt" ] && ok ":ro left the Mac's folder as it was" || no ":ro left the Mac's folder as it was" "$(ls "$H/src")"
got=$(run --mount "type=bind,source=$H/src,target=/app,readonly" $A sh -c 'echo x > /app/no.txt' ); has "--mount ... readonly refuses a write" "Read-only file system" "$got"

# ---- 3. /tmp, /Volumes, a relative path ---------------------------------------------------------------------
echo tmp > "$T/t.txt"
is "a folder under /tmp" tmp "$(run -v "$T:/t" $A cat /t/t.txt)"
if [ -d "$V" ]; then echo vol > "$V/v.txt"
  got=$(run -v "$V:/v" $A sh -c 'cat /v/v.txt; echo back > /v/back.txt'); is "a folder under /Volumes (another APFS volume)" vol "$got"
  is "/Volumes: the container's file is on that volume" back "$(cat "$V/back.txt" 2>&1)"
else no "a folder under /Volumes" "hdiutil could not make and attach a disk image"; fi
is "a relative path, as the docker CLI resolves it" from-mac "$(cd "$H" && run -v ./src:/app $A cat /app/in.txt)"

# ---- 4. A file; several mounts; over an image's folder; nested ----------------------------------------------
echo one > "$H/file.txt"
got=$(run -v "$H/file.txt:/etc/thing.conf" $A sh -c 'test -f /etc/thing.conf && cat /etc/thing.conf && echo two >> /etc/thing.conf')
is "a file is bound as a file" one "$got"; is "an append to a bound file reaches the Mac" "one
two" "$(cat "$H/file.txt")"
got=$(run -v "$H/file.txt:/f.txt:ro" $A sh -c 'echo x >> /f.txt'); has "a file bound :ro refuses a write" "Read-only file system" "$got"
got=$(run -v "$H/src:/a" -v "$T:/b:ro" -v "$H/file.txt:/c.txt" -v $N-vol:/d $A sh -c 'cat /a/in.txt /b/t.txt /c.txt | tr "\n" " "; echo v > /d/v')
is "four mounts in one container (two folders, a file, a volume)" "from-mac tmp one two " "$got"
got=$(run -v "$H/src:/etc/apk" $A sh -c 'ls /etc/apk | tr "\n" " "')
has "a bind over a non-empty folder of the image shows the Mac's files" in.txt "$got"; hasnt "... and hides the image's" repositories "$got"
echo deep > "$T/deep.txt"
got=$(run -v "$H/src:/app" -v "$T:/app/sub/tmp" -v $N-nm:/app/node_modules $A sh -c 'cat /app/in.txt /app/sub/tmp/deep.txt; echo dep > /app/node_modules/dep; ls /app/node_modules')
is "nested: a bind inside a bind, and a named volume inside it" "from-mac
deep
dep" "$got"
[ -d "$H/src/node_modules" ] && [ -z "$(ls -A "$H/src/node_modules")" ] && ok "nested: the volume's files are not on the Mac (only its mount point is)" || no "nested: the volume's files are not on the Mac" "$(ls -A "$H/src/node_modules" 2>&1)"

# ---- 5. A source that is not there --------------------------------------------------------------------------
got=$(run -v "$H/made/deeper:/m" $A sh -c 'test -d /m && echo dir')
is "-v with a missing source: made as a folder, as Docker does" dir "$got"
is "... owned by the Mac user" "$me" "$(stat -f %u:%g "$H/made/deeper" 2>&1)"
got=$(run --mount "type=bind,source=$H/nope,target=/m" $A true; echo "rc=$?")
has "--mount with a missing source: refused in Docker's words" "invalid mount config for type \"bind\": bind source path does not exist: $H/nope" "$got"
has "... with exit code 125, and nothing made" "rc=125" "$got$( [ -e "$H/nope" ] && echo MADE)"

# ---- 6. Symbolic links, and `..`: nothing outside the folder is reached -------------------------------------
echo SECRET-$$ > "$H/secret.txt"                     # beside the bound folder, not in it
ln -s in.txt "$H/src/inside"; ln -s "$H/secret.txt" "$H/src/abs-out"; ln -s ../secret.txt "$H/src/rel-out"
ln -s "$H/src" "$H/link-to-src"
got=$(run -v "$H/src:/app" $A sh -c 'cat /app/inside; cat /app/abs-out /app/rel-out /app/../secret.txt /app/sub/../../secret.txt 2>&1')
has "a link that stays inside the folder is followed" from-mac "$got"
hasnt "links that point outside it, and .., do not reach the Mac's file" "SECRET-$$" "$got"
is "a source that is itself a link is bound as what it points at" from-mac "$(run -v "$H/link-to-src:/app" $A cat /app/in.txt)"
# A privileged container can mount the bind device itself: it then sees every folder shared right now, and no more.
got=$(run --privileged -v "$H/src:/app" $A sh -c 'mkdir /dev-mnt && mount -t virtiofs doze-binds /dev-mnt && cd /dev-mnt && ls | wc -l && cat */abs-out */rel-out */../secret.txt ../secret.txt ../../secret.txt 2>&1; ls /dev-mnt/..| head -3')
hasnt "privileged, the device mounted by hand: still no file from outside the shared folders" "SECRET-$$" "$got"

# ---- 7. Docker Desktop's and SELinux's modes are accepted and mean nothing ----------------------------------
got=$(run -v "$H/src:/a:cached" -v "$H/src:/b:delegated" -v "$H/src:/c:consistent" -v "$H/src:/d:z" -v "$H/src:/e:Z,ro" $A sh -c 'cat /a/in.txt /b/in.txt /c/in.txt /d/in.txt /e/in.txt | sort -u; echo x > /e/no 2>&1')
has ":cached, :delegated, :consistent, :z, :Z are accepted" from-mac "$got"; has ":Z,ro is still read-only" "Read-only" "$got"

# ---- 8. The same folder in two containers; a third share coming and going leaves the others alone ----------
mkdir -p "$H/two" "$H/three" "$H/four"
d run -d --name $N-a -v "$H/two:/d" $A sleep 3600 >/dev/null; d run -d --name $N-b -v "$H/two:/d" $A sleep 3600 >/dev/null
d exec $N-a sh -c 'echo from-a > /d/a.txt'
is "the same folder in two containers: each sees the other's file" from-a "$(d exec $N-b cat /d/a.txt 2>&1)"
d run -d --name $N-c -v "$H/three:/e" $A sleep 3600 >/dev/null
is "a running container keeps its folder when another folder is shared" from-a "$(d exec $N-a cat /d/a.txt 2>&1)"
run -v "$H/four:/f" $A true >/dev/null; d rm -f $N-c >/dev/null
is "... and when shares are taken away again" from-a "$(d exec $N-a cat /d/a.txt 2>&1)"
got=$(d exec $N-b sh -c 'echo still > /d/b.txt && cat /d/b.txt' 2>&1); is "... and can still write" still "$got"

# ---- 9. A daemon that goes and comes back, the VM kept ------------------------------------------------------
stop_daemon; start_daemon
is "after a new daemon took the VM over, the containers still run" 2 "$(d ps -q | wc -l | tr -d ' ')"
run -v "$H/four:/f" $A true >/dev/null
is "the new daemon's first share leaves the running containers' folders alone" from-a "$(d exec $N-a cat /d/a.txt 2>&1)"

# ---- 10. docker cp, inspect ---------------------------------------------------------------------------------
echo copied > "$home/cp.txt"; d cp "$home/cp.txt" $N-a:/d/cp.txt >/dev/null 2>&1
is "docker cp into a bound folder lands on the Mac" copied "$(cat "$H/two/cp.txt" 2>&1)"
d cp $N-a:/d/a.txt "$home/back.txt" >/dev/null 2>&1; is "docker cp out of a bound folder" from-a "$(cat "$home/back.txt" 2>&1)"
d create --name $N-i -v "$T:/t:ro" --mount "type=bind,source=$H/file.txt,target=/f" $A true >/dev/null
is "inspect Mounts: the -v bind, its source as the Mac resolves it (/private/tmp)" "bind /private$T /t ro false rprivate" \
  "$(d inspect $N-i --format '{{range .Mounts}}{{if eq .Destination "/t"}}{{.Type}} {{.Source}} {{.Destination}} {{.Mode}} {{.RW}} {{.Propagation}}{{end}}{{end}}')"
is "inspect Mounts: the --mount bind" "bind $H/file.txt /f  true" \
  "$(d inspect $N-i --format '{{range .Mounts}}{{if eq .Destination "/f"}}{{.Type}} {{.Source}} {{.Destination}} {{.Mode}} {{.RW}}{{end}}{{end}}')"
has "inspect HostConfig.Binds is what was sent" "$T:/t:ro" "$(d inspect $N-i --format '{{json .HostConfig.Binds}}')"
d rm $N-i >/dev/null

# ---- 11. File events: a change on the Mac is heard by a watcher in the container, once ---------------------
d run -d --name $N-ro -v "$H/two:/d:ro" $A sh -c 'inotifyd - /d:cwnd > /tmp/events 2>&1' >/dev/null
d exec -d $N-a sh -c 'inotifyd - /d:cwnd > /tmp/events 2>&1'; sleep 1.5
echo edit >> "$H/two/a.txt"; t0=$(now_ms); heard=
for _ in $(seq 1 100); do d exec $N-a grep -q a.txt /tmp/events 2>/dev/null && { heard=$(( $(now_ms) - t0 )); break; }; sleep 0.1; done
[ -n "$heard" ] && ok "an edit on the Mac is an inotify event in the container (heard within ${heard} ms, the check's own 100 ms steps included)" || no "an edit on the Mac is an inotify event in the container" "nothing in 10 s: $(d exec $N-a cat /tmp/events 2>&1 | tail -3)"
has "a watcher on a :ro bind of the folder hears it too" a.txt "$(d exec $N-ro cat /tmp/events 2>&1)"; d rm -f $N-ro >/dev/null
sleep 5; first=$(d exec $N-a sh -c 'wc -l < /tmp/events'); sleep 5; second=$(d exec $N-a sh -c 'wc -l < /tmp/events')
is "one edit is not told again and again (events 5 s and 10 s after it)" "$first" "$second"
[ "${first:-99}" -le 6 ] && ok "one edit raised few events ($first)" || no "one edit raised few events" "$first events: $(d exec $N-a sh -c 'sort /tmp/events | uniq -c' 2>&1)"

# ---- 12. Sleep and wake: the container's, then the VM's -----------------------------------------------------
d run -d --name $N-s --label dev.doze.sleep=2 -v "$H/two:/d" $A sleep 3600 >/dev/null
for _ in $(seq 1 80); do [ "$(d inspect $N-s --format '{{index .Config.Labels "dev.doze.state"}}' 2>/dev/null)" = sleeping ] && break; sleep 0.25; done
is "a container with a bind goes to sleep" sleeping "$(d inspect $N-s --format '{{index .Config.Labels "dev.doze.state"}}' 2>&1)"
echo while-asleep > "$H/two/asleep.txt"
is "woken by an exec, it has its folder, with what changed meanwhile" while-asleep "$(d exec $N-s cat /d/asleep.txt 2>&1)"
d rm -f $N-s >/dev/null
d stop -t 1 $N-a $N-b >/dev/null; vm_sleep
is "the VM is asleep" '"asleep"' "$("$client" engine status 2>/dev/null | sed -n 's/.*"vm": *\("[a-z]*"\).*/\1/p')"
echo while-vm-slept > "$H/two/vm.txt"
t0=$(now_ms); d start $N-a >/dev/null 2>&1; took=$(( $(now_ms) - t0 ))
is "after the VM booted again, a started container has its folder (docker start took ${took} ms)" while-vm-slept "$(d exec $N-a cat /d/vm.txt 2>&1)"
d start $N-b >/dev/null 2>&1; is "... and so has the second container of the same folder" while-vm-slept "$(d exec $N-b cat /d/vm.txt 2>&1)"

# ---- 13. A folder deleted while the VM sleeps: a clear error at once, and the rest still starts ------------
mkdir -p "$H/doomed"; d run -d --name $N-g -v "$H/doomed:/g" -v "$H/two:/d" $A sleep 3600 >/dev/null
d stop -t 1 $N-g $N-a $N-b >/dev/null; vm_sleep; rm -rf "$H/doomed"
t0=$(now_ms); got=$(within 30 docker start $N-g 2>&1; echo "rc=$?"); took=$(( $(now_ms) - t0 ))
has "a start whose folder was deleted says which, in Docker's words" "bind source path does not exist: $H/doomed" "$got"
[ "$took" -lt 5000 ] && ok "... at once (${took} ms), not after a wait" || no "... at once" "${took} ms: $got"
[ ! -e "$H/doomed" ] && ok "... and the folder is not made again behind the user's back" || no "... and the folder is not made again" "it exists"
d start $N-a >/dev/null 2>&1; is "... and another container starts as usual" from-a "$(d exec $N-a head -1 /d/a.txt 2>&1)"
d rm -f $N-g >/dev/null

# ---- 14. Compose: short and long syntax, relative paths, a missing source ----------------------------------
if docker compose version >/dev/null 2>&1; then
  mkdir -p "$H/proj/code"; echo compose > "$H/proj/code/c.txt"
  cat > "$H/proj/compose.yaml" <<EOF
services:
  short:
    image: $A
    command: sh -c 'cat /code/c.txt && echo s > /made-short/s && echo x > /ro/no; sleep 3600'
    volumes: ["./code:/code", "./made-short:/made-short", "./code:/ro:ro"]
  long:
    image: $A
    command: sh -c 'cat /code/c.txt && echo l > /made-long/l && echo x > /ro/no; sleep 3600'
    volumes:
      - { type: bind, source: ./code, target: /code }
      - { type: bind, source: ./made-long, target: /made-long }
      - { type: bind, source: ./code, target: /ro, read_only: true }
  strict:
    image: $A
    command: "true"
    profiles: [strict]
    volumes:
      - { type: bind, source: ./never-made, target: /x, bind: { create_host_path: false } }
EOF
  got=$(cd "$H/proj" && within 120 docker compose -p $N up -d 2>&1); sleep 1.5
  is "compose, short syntax: a relative folder is read" compose "$(cd "$H/proj" && d compose -p $N logs --no-log-prefix short 2>&1 | head -1)"
  is "compose, short syntax: a missing source is made, and written" s "$(cat "$H/proj/made-short/s" 2>&1)"
  has "compose, short syntax: :ro" "Read-only file system" "$(cd "$H/proj" && d compose -p $N logs short 2>&1)"
  is "compose, long syntax: a relative folder is read" compose "$(cd "$H/proj" && d compose -p $N logs --no-log-prefix long 2>&1 | head -1)"
  is "compose, long syntax: a missing source is made (create_host_path is on by default)" l "$(cat "$H/proj/made-long/l" 2>&1)"
  has "compose, long syntax: read_only" "Read-only file system" "$(cd "$H/proj" && d compose -p $N logs long 2>&1)"
  got=$(cd "$H/proj" && within 60 docker compose -p $N --profile strict up strict 2>&1)
  has "compose, long syntax: create_host_path false refuses a missing source" "bind source path does not exist" "$got"
  [ ! -e "$H/proj/never-made" ] && ok "... and makes nothing" || no "... and makes nothing" "never-made exists"
  (cd "$H/proj" && within 120 docker compose -p $N --profile strict down -v -t 1 >/dev/null 2>&1)
else no "compose" "no Compose plugin for the docker CLI"; fi

# ---- 15. What may be bound: the rule, its refusals, the flag that adds a folder -------------------------------
refusal="is not under a folder this engine shares with containers (/Users, /Volumes, /tmp, /var/folders)"
got=$(run -v /etc:/x:ro $A true; echo "rc=$?")
has "a folder outside the shared ones (/etc) is refused, naming the rule" "/etc (which is /private/etc) $refusal" "$got"
has "... and the flag that would allow it, with exit code 125" "--share-root /private/etc" "$got$(case "$got" in *rc=125*) ;; *) echo " NOT-125" ;; esac)"
hasnt "... exit code 125" NOT-125 "$got$(case "$got" in *rc=125*) ;; *) echo " NOT-125" ;; esac)"
has "the whole Mac (/) is refused" "$refusal" "$(run -v /:/host:ro $A true)"
ln -s /etc "$H/to-etc"
has "a link under the home that leads to /etc is judged by where it leads" "$H/to-etc (which is /private/etc) $refusal" "$(run -v "$H/to-etc:/x:ro" $A true)"
got=$(run -v "/usr/local/dzb-not-made-$:/x" $A true)
has "a missing source outside the shared folders is refused" "$refusal" "$got"
[ ! -e "/usr/local/dzb-not-made-$" ] && ok "... and not made" || no "... and not made" "it exists"
has "the engine's own data folder is refused" "is in the engine's own folder" "$(run -v "$DOZE_CONTAINERS_DATA:/x:ro" $A true)"
has "... and a file inside it (the VM's disk)" "is in the engine's own folder" "$(run -v "$DOZE_CONTAINERS_DATA/vm/data.img:/disk" $A true)"
has "... and its run folder (the sockets other than Docker's own)" "is in the engine's own folder" "$(run -v "$DOZE_CONTAINERS_RUN:/x" $A true)"
# Not run here: -v "$HOME:/h". The rule allows it (rule.rs's table), but macOS then asks the person whether the VM
# helper may read the Desktop folder, and the read waits for the answer: a check that needs a click.
has "a folder outside the roots is refused before the flag (/usr/share/dict)" "$refusal" "$(run -v /usr/share/dict:/d:ro $A true)"
d rm -f $(docker ps -aq) >/dev/null 2>&1; vm_sleep; stop_daemon; start_daemon --share-root /usr/share/dict
got=$(run -v /usr/share/dict:/d:ro $A sh -c "test -s /d/words && echo words"); is "... and bound once the engine is started with --share-root /usr/share/dict" words "$got"
has "... which opens nothing else" "(/Users, /Volumes, /tmp, /var/folders, /usr/share/dict)" "$(run -v /usr/share/man:/m:ro $A true)"

# ---- 16. A folder with a great many files: said once, at create, with the volume that avoids it -------------
mkdir -p "$H/heavy/src"; (cd "$H/heavy" && for p in $(seq 1 101); do mkdir -p node_modules/p$p; for f in $(seq 1 100); do : > node_modules/p$p/f$f.js; done; done)
got=$(d create --name $N-heavy -v "$H/heavy:/app" $A true 2>&1); d rm $N-heavy >/dev/null 2>&1
has "docker create of a folder with more than 10,000 files warns of the cost" "about 50 times slower than in a named volume" "$got"
has "... and shows the volume to put the heavy folder in" "-v deps:/app/node_modules" "$got"
got=$(d create --name $N-light -v "$H/heavy/src:/app/src" -v $N-deps:/app/node_modules $A true 2>&1); d rm -v $N-light >/dev/null 2>&1
hasnt "... and says nothing of a small folder with the volume beside it" WARNING "$got"

echo "binds.sh: $((ran-fails)) of $ran passed"
[ "$fails" -eq 0 ]
