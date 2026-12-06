#!/bin/bash
# binds.sh: folders of a Linux host bound into containers, as root, against the installed engine (install.sh)
# with the real docker CLI and Compose plugin. On a Linux host there is no VM: a bind is the host's own path,
# bound by the agent in its own mount namespace. One line per check, PASS or FAIL; non-zero if any failed.
# About a minute. The macOS run, through the VM, is ../engine/binds.sh.
#
#   sudo spikes/e0-containers/linux/binds.sh
#
# It makes and removes /var/tmp/dzl-binds and containers and volumes named dzl-b-*.
set -u
[ "$(uname -s)" = Linux ] && [ "$(id -u)" = 0 ] || { echo "binds.sh: run it as root on a Linux host"; exit 2; }
export DOCKER_HOST=unix:///run/doze-containers/docker.sock DOCKER_CONFIG=${DOCKER_CONFIG:-/root/dockercfg}
export DOZE_CONTAINERS_RUN=/run/doze-containers
client=/usr/local/lib/doze-containers/dzc-test; [ -x "$client" ] || client=/usr/local/bin/dzc
A=public.ecr.aws/docker/library/alpine:3.20
N=dzl-b; H=/var/tmp/dzl-binds; fails=0; ran=0
ok() { ran=$((ran+1)); printf 'PASS  %s\n' "$1"; }
no() { ran=$((ran+1)); fails=$((fails+1)); printf 'FAIL  %s\n      %s\n' "$1" "$(printf %s "${2:-}" | tr '\n' ' ' | cut -c1-300)"; }
is() { if [ "$2" = "$3" ]; then ok "$1"; else no "$1" "wanted '$2', got '$3'"; fi; }
has() { case "$3" in *"$2"*) ok "$1" ;; *) no "$1" "no '$2' in: $3" ;; esac; }
hasnt() { case "$3" in *"$2"*) no "$1" "'$2' in: $3" ;; *) ok "$1" ;; esac; }
d() { timeout 60 docker "$@"; }
run() { d run --rm "$@" 2>&1; }
now_ms() { date +%s%3N; }
cleanup() {
  ids=$(docker ps -aq --filter name=$N 2>/dev/null); [ -z "$ids" ] || docker rm -f -v $ids >/dev/null 2>&1
  docker volume rm $N-vol $N-nm >/dev/null 2>&1
  mountpoint -q "$H/prop/late" 2>/dev/null && umount "$H/prop/late"
  rm -rf "$H"
}
trap cleanup EXIT; cleanup
mkdir -p "$H/src/sub" "$H/two" "$H/prop"
d pull -q $A >/dev/null || { echo "binds.sh: cannot pull $A"; exit 1; }

# ---- 1. Read-write: both sides, and owners exactly as the host has them (no mapping) -----------------------
echo from-host > "$H/src/in.txt"; chown 1234:4321 "$H/src/in.txt"; chmod 640 "$H/src/in.txt"
got=$(run -v "$H/src:/app" $A sh -c 'cat /app/in.txt; stat -c "%u:%g %a" /app/in.txt; echo from-container > /app/out.txt')
is "read-write: the host's file is read, with the host's owner and mode" "from-host
1234:4321 640" "$got"
is "the container's file is on the host, root's (the container's root is the host's)" "from-container 0:0" "$(cat "$H/src/out.txt") $(stat -c %u:%g "$H/src/out.txt")"
chmod 777 "$H/src"
run -u 1000:1000 -v "$H/src:/app" $A sh -c 'echo u > /app/user.txt' >/dev/null
is "a file uid 1000 made in the container is uid 1000's on the host" 1000:1000 "$(stat -c %u:%g "$H/src/user.txt" 2>&1)"
got=$(run -u 1000:1000 -v "$H/src:/app" $A cat /app/in.txt); has "uid 1000 may not read a 640 file of another user: the host's permissions hold" "Permission denied" "$got"
run -v "$H/src:/app" $A chown 77:88 /app/out.txt >/dev/null; is "chown in the container changes the owner on the host" 77:88 "$(stat -c %u:%g "$H/src/out.txt")"

# ---- 2. Read-only, a file, several, nested, over an image's folder, a relative path -------------------------
got=$(run -v "$H/src:/app:ro" $A sh -c 'echo x > /app/no.txt'); has ":ro refuses a write" "Read-only file system" "$got"
echo one > "$H/file.txt"
got=$(run -v "$H/file.txt:/etc/thing.conf" $A sh -c 'test -f /etc/thing.conf && cat /etc/thing.conf && echo two >> /etc/thing.conf')
is "a file is bound as a file, and an append reaches the host" "one / one two" "$got / $(tr '\n' ' ' < "$H/file.txt" | sed 's/ $//')"
got=$(run -v "$H/src:/a" -v "$H/two:/b:ro" -v "$H/file.txt:/c.txt" -v $N-vol:/d $A sh -c 'ls /a/out.txt /c.txt >/dev/null && echo v > /d/v && echo four')
is "four mounts in one container" four "$got"
got=$(run -v "$H/src:/etc/apk" $A sh -c 'ls /etc/apk | tr "\n" " "'); has "over a non-empty folder of the image: the host's files" in.txt "$got"; hasnt "... and not the image's" repositories "$got"
echo deep > "$H/two/deep.txt"
got=$(run -v "$H/src:/app" -v "$H/two:/app/sub/two" -v $N-nm:/app/node_modules $A sh -c 'cat /app/sub/two/deep.txt; echo dep > /app/node_modules/dep; ls /app/node_modules')
is "nested: a bind inside a bind, and a named volume inside it" "deep
dep" "$got"
is "a relative path, as the docker CLI resolves it" from-container "$(cd "$H" && run -v ./src:/app $A cat /app/out.txt)"

# ---- 3. A source that is not there --------------------------------------------------------------------------
got=$(run -v "$H/made/deeper:/m" $A sh -c 'test -d /m && echo dir'); is "-v with a missing source: made as a folder (root's), as Docker does" "dir 0:0" "$got $(stat -c %u:%g "$H/made/deeper" 2>&1)"
got=$(run --mount "type=bind,source=$H/nope,target=/m" $A true; echo "rc=$?")
has "--mount with a missing source: refused in Docker's words, 125" "bind source path does not exist: $H/nope" "$got$(case "$got" in *rc=125*) ;; *) echo ' NOT-125' ;; esac)"
hasnt "... exit code 125" NOT-125 "$got$(case "$got" in *rc=125*) ;; *) echo ' NOT-125' ;; esac)"

# ---- 4. Links and `..` -------------------------------------------------------------------------------------
echo SECRET-$$ > "$H/secret.txt"; ln -s in.txt "$H/src/inside"; ln -s "$H/secret.txt" "$H/src/abs-out"; ln -s ../secret.txt "$H/src/rel-out"
got=$(run -v "$H/src:/app" $A sh -c 'cat /app/inside; cat /app/abs-out /app/rel-out /app/../secret.txt 2>&1')
has "a link that stays inside the folder is followed" from-host "$got"
hasnt "links that point outside it, and .., are resolved in the container: the host's file is not reached" "SECRET-$$" "$got"

# ---- 5. Docker Desktop's and SELinux's modes ----------------------------------------------------------------
got=$(run -v "$H/src:/a:cached" -v "$H/src:/b:delegated" -v "$H/src:/c:z" -v "$H/src:/d:Z,ro" $A sh -c 'cat /a/out.txt /b/out.txt /c/out.txt /d/out.txt | sort -u; echo x > /d/no 2>&1')
has ":cached, :delegated, :z, :Z are accepted" from-container "$got"; has ":Z,ro is still read-only" "Read-only" "$got"

# ---- 6. Two containers, docker cp, inspect ------------------------------------------------------------------
d run -d --name $N-a -v "$H/two:/d" $A sleep 3600 >/dev/null; d run -d --name $N-c -v "$H/two:/d" $A sleep 3600 >/dev/null
d exec $N-a sh -c 'echo from-a > /d/a.txt'; is "the same folder in two containers" from-a "$(d exec $N-c cat /d/a.txt 2>&1)"
echo copied > "$H/cp.txt"; d cp "$H/cp.txt" $N-a:/d/cp.txt >/dev/null 2>&1; is "docker cp into a bound folder lands on the host" copied "$(cat "$H/two/cp.txt" 2>&1)"
d cp $N-a:/d/a.txt "$H/back.txt" >/dev/null 2>&1; is "docker cp out of a bound folder" from-a "$(cat "$H/back.txt" 2>&1)"
is "inspect Mounts" "bind $H/two /d  true rprivate" "$(d inspect $N-a --format '{{range .Mounts}}{{.Type}} {{.Source}} {{.Destination}} {{.Mode}} {{.RW}} {{.Propagation}}{{end}}')"

# ---- 7. File events are the kernel's own: every kind, at once ----------------------------------------------
d exec -d $N-a sh -c 'inotifyd - /d:cwndmy > /tmp/events 2>&1'; sleep 1
t0=$(now_ms); echo new > "$H/two/new.txt"; heard=
for _ in $(seq 1 100); do d exec $N-a grep -q new.txt /tmp/events 2>/dev/null && { heard=$(( $(now_ms) - t0 )); break; }; sleep 0.05; done
[ -n "$heard" ] && ok "a file made on the host is an inotify event in the container (seen within ${heard} ms, the check's own steps included)" || no "a file made on the host is an inotify event in the container" "nothing in 5 s"
mv "$H/two/new.txt" "$H/two/renamed.txt"; rm "$H/two/renamed.txt"; sleep 0.5
got=$(d exec $N-a cat /tmp/events 2>&1 | cut -f1 | sort -u | tr -d '\n')
has "create, rename and delete each arrive as their own kind (n, m/y, d)" n "$got"; has "... delete" d "$got"; has "... moved-to" y "$got"

# ---- 8. Propagation: what the host mounts later, and what a container mounts -------------------------------
d run -d --name $N-priv -v "$H/prop:/p" $A sleep 3600 >/dev/null
d run -d --name $N-slave -v "$H/prop:/p:rslave" $A sleep 3600 >/dev/null
mkdir -p "$H/prop/late" && mount -t tmpfs dzl-late "$H/prop/late" && echo late > "$H/prop/late/f"
is "a mount made on the host after the start is NOT in a default (rprivate) bind" "" "$(d exec $N-priv cat /p/late/f 2>/dev/null)"
# KNOWN GAP: under Docker an :rslave bind receives it. Here nothing travels; when that is built this line changes.
is "... and is not in an :rslave bind either (known gap: Docker's receives it)" "" "$(d exec $N-slave cat /p/late/f 2>/dev/null)"
d run -d --name $N-shared --privileged -v "$H/prop:/p:rshared" $A sleep 3600 >/dev/null
d exec $N-shared sh -c 'mkdir -p /p/from-container && mount -t tmpfs dzl-inner /p/from-container && echo inner > /p/from-container/f' >/dev/null 2>&1
[ ! -e "$H/prop/from-container/f" ] && ok "a mount a container makes under an :rshared bind does NOT reach the host (the agent's namespace only receives): differs from Docker" || no "a container's mount under :rshared does not reach the host" "it did"
umount "$H/prop/late"; d rm -f $N-priv $N-slave $N-shared >/dev/null

# ---- 9. Sleep and wake, the agent stopped and started, a folder deleted meanwhile --------------------------
d run -d --name $N-s --label dev.doze.sleep=2 -v "$H/two:/d" $A sleep 3600 >/dev/null
for _ in $(seq 1 80); do [ "$(d inspect $N-s --format '{{index .Config.Labels "dev.doze.state"}}' 2>/dev/null)" = sleeping ] && break; sleep 0.25; done
echo while-asleep > "$H/two/asleep.txt"; is "a sleeping container woken by an exec has its folder" while-asleep "$(d exec $N-s cat /d/asleep.txt 2>&1)"
d rm -f $N-s >/dev/null
mkdir -p "$H/doomed"; d run -d --name $N-g -v "$H/doomed:/g" $A sleep 3600 >/dev/null
d stop -t 1 $N-a $N-c $N-g >/dev/null; "$client" engine stop --force >/dev/null 2>&1; rm -rf "$H/doomed"
d start $N-a >/dev/null 2>&1; is "after the agent was stopped and started (the host's sleep and wake), the folder is there" from-a "$(d exec $N-a cat /d/a.txt 2>&1)"
t0=$(now_ms); got=$(timeout 30 docker start $N-g 2>&1); took=$(( $(now_ms) - t0 ))
has "a start whose folder was deleted says which" "bind source path does not exist: $H/doomed" "$got"
[ "$took" -lt 5000 ] && [ ! -e "$H/doomed" ] && ok "... at once (${took} ms), and makes nothing" || no "... at once, and makes nothing" "${took} ms"

# ---- 10. The rule on a Linux host: any path but the engine's own -------------------------------------------
is "a system path may be bound, as with Docker on Linux (/etc/hostname)" "$(cat /etc/hostname)" "$(run -v /etc/hostname:/h:ro $A cat /h)"
has "the engine's own data folder is refused" "is in the engine's own folder" "$(run -v /var/lib/doze-containers/state:/x:ro $A true)"
has "... and its run folder" "is in the engine's own folder" "$(run -v /run/doze-containers/agent:/x $A true)"
mkdir -p "$H/heavy/node_modules"; (cd "$H/heavy/node_modules" && for p in $(seq 1 101); do mkdir p$p; for f in $(seq 1 100); do : > p$p/f$f; done; done)
got=$(d create --name $N-heavy -v "$H/heavy:/app" $A true 2>&1); hasnt "no slow-folder warning on a Linux host (a bind is the host's own file system)" WARNING "$got"

# ---- 11. Compose --------------------------------------------------------------------------------------------
if docker compose version >/dev/null 2>&1; then
  mkdir -p "$H/proj/code"; echo compose > "$H/proj/code/c.txt"
  cat > "$H/proj/compose.yaml" <<EOF
services:
  short:
    image: $A
    command: sh -c 'cat /code/c.txt && echo s > /made-short/s; sleep 3600'
    volumes: ["./code:/code:ro", "./made-short:/made-short"]
  long:
    image: $A
    command: sh -c 'cat /code/c.txt && echo l > /made-long/l; sleep 3600'
    volumes:
      - { type: bind, source: ./code, target: /code, read_only: true }
      - { type: bind, source: ./made-long, target: /made-long }
EOF
  (cd "$H/proj" && timeout 120 docker compose -p $N up -d >/dev/null 2>&1); sleep 1.5
  is "compose, short syntax: a relative folder read, a missing one made and written" "compose s" "$(cd "$H/proj" && d compose -p $N logs --no-log-prefix short 2>&1 | head -1) $(cat "$H/proj/made-short/s" 2>&1)"
  is "compose, long syntax: the same (create_host_path is on by default)" "compose l" "$(cd "$H/proj" && d compose -p $N logs --no-log-prefix long 2>&1 | head -1) $(cat "$H/proj/made-long/l" 2>&1)"
  (cd "$H/proj" && timeout 120 docker compose -p $N down -v -t 1 >/dev/null 2>&1)
else no "compose" "no Compose plugin for the docker CLI"; fi

echo "binds.sh: $((ran-fails)) of $ran passed"
[ "$fails" -eq 0 ]
