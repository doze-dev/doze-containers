#!/bin/bash
# watch.sh WORKDIR: `docker compose watch` with each action (sync with an ignore, sync+restart, sync+exec, rebuild),
# checked from outside with `compose exec`: an edit, a new file and folder, a removal, a move, 5 MB, 200 files at
# once, odd names, a restart that keeps the container, a rebuild that replaces it. One PASS or FAIL line each, with
# the time from the change on the host to the container seeing it. Uses whatever DOCKER_HOST is set; DOCKER names
# the command. WORKDIR is made afresh: put it under /tmp. Needs a docker CLI with Compose 2.22 or later.
set -u
W=$1; D=${DOCKER:-docker}
rm -rf "$W"; mkdir -p "$W/src/nested" "$W/conf"
cd "$W" || exit 2
fails=0
ok() { printf 'PASS  %s\n' "$1"; }
no() { fails=$((fails+1)); printf 'FAIL  %s\n      %s\n' "$1" "$(printf %s "${2:-}" | tr '\n' ' ' | cut -c1-300)"; }
ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
# until SECS CMD...: runs CMD every 100 ms until it succeeds; prints how long it took.
until_ok() { local secs=$1; shift; local t0; t0=$(ms); local end=$((t0 + secs * 1000));
  while [ "$(ms)" -lt "$end" ]; do if "$@" >/dev/null 2>&1; then echo $(( $(ms) - t0 )); return 0; fi; sleep 0.1; done; return 1; }
P="$D compose -p dzpw"
ex() { $P exec -T app "$@"; }

cat > Dockerfile <<'EOF'
FROM public.ecr.aws/docker/library/alpine:3.20
ARG STAMP=one
RUN echo "$STAMP" > /stamp
COPY src /app/src
COPY conf /app/conf
CMD ["sh", "-c", "date +%s%N > /started; exec sleep 3600"]
EOF
echo v1 > src/a.txt; echo n1 > src/nested/n.txt; echo c1 > conf/app.conf; echo one > stamp.txt
cat > compose.yaml <<'EOF'
services:
  app:
    build: .
    develop:
      watch:
        - action: sync
          path: ./src
          target: /app/src
          ignore:
            - "*.tmp"
        - action: sync+restart
          path: ./conf
          target: /app/conf
        - action: sync+exec
          path: ./hook.txt
          target: /app/hook.txt
          exec:
            command: sh -c 'cat /app/hook.txt > /app/hook.ran'
        - action: rebuild
          path: ./stamp.txt
EOF
echo h0 > hook.txt

$P down -v --rmi local >/dev/null 2>&1
$P watch > watch.log 2>&1 &
wpid=$!
trap 'kill $wpid 2>/dev/null; wait $wpid 2>/dev/null; $P down -v --rmi local >/dev/null 2>&1' EXIT
t=$(until_ok 180 ex cat /app/src/a.txt) && ok "watch builds and starts ($t ms)" || { no "watch builds and starts" "$(tail -20 watch.log)"; exit 1; }
# Compose's watcher needs a moment after the start to be watching.
until_ok 30 grep -q "Watch enabled" watch.log >/dev/null || sleep 2
sleep 1

echo v2 > src/a.txt
t=$(until_ok 20 sh -c "$P exec -T app cat /app/src/a.txt | grep -qx v2") && ok "sync: an edit ($t ms)" || no "sync: an edit" "$(ex cat /app/src/a.txt; tail -5 watch.log)"
echo new > src/b.txt
t=$(until_ok 20 sh -c "$P exec -T app cat /app/src/b.txt | grep -qx new") && ok "sync: a new file ($t ms)" || no "sync: a new file" "$(tail -5 watch.log)"
mkdir -p src/newdir/deeper; echo d > src/newdir/deeper/d.txt
t=$(until_ok 20 sh -c "$P exec -T app cat /app/src/newdir/deeper/d.txt | grep -qx d") && ok "sync: a new folder ($t ms)" || no "sync: a new folder" "$(tail -5 watch.log)"
rm src/b.txt
t=$(until_ok 20 sh -c "! $P exec -T app test -e /app/src/b.txt") && ok "sync: a removed file ($t ms)" || no "sync: a removed file" "$(tail -5 watch.log)"
mv src/a.txt src/moved.txt
t=$(until_ok 20 sh -c "$P exec -T app cat /app/src/moved.txt | grep -qx v2 && ! $P exec -T app test -e /app/src/a.txt") && ok "sync: a move ($t ms)" || no "sync: a move" "$(ex ls /app/src; tail -5 watch.log)"
echo ignored > src/x.tmp; sleep 3
if ex test -e /app/src/x.tmp; then no "sync: ignore honoured" "x.tmp arrived"; else ok "sync: ignore honoured"; fi
head -c 5000000 /dev/urandom > src/big.bin
want=$(shasum -a 256 src/big.bin | cut -c1-64)
t=$(until_ok 30 sh -c "$P exec -T app sha256sum /app/src/big.bin | grep -q $want") && ok "sync: a 5 MB file, whole ($t ms)" || no "sync: a 5 MB file" "$(tail -5 watch.log)"
for i in $(seq 1 200); do echo "$i" > "src/nested/many$i.txt"; done
t=$(until_ok 30 sh -c "[ \$($P exec -T app sh -c 'ls /app/src/nested/many*.txt | wc -l') -eq 200 ]") && ok "sync: 200 files at once ($t ms)" || no "sync: 200 files at once" "$(ex sh -c 'ls /app/src/nested | wc -l'; tail -5 watch.log)"
echo 'é ü' > "src/a name with spaces é.txt"
t=$(until_ok 20 sh -c "$P exec -T app cat '/app/src/a name with spaces é.txt' | grep -q 'é ü'") && ok "sync: a name with spaces and accents ($t ms)" || no "sync: odd names" "$(tail -5 watch.log)"

before=$(ex cat /started); cid=$($P ps -q app)
echo c2 > conf/app.conf
t=$(until_ok 40 sh -c "[ \"\$($P exec -T app cat /started 2>/dev/null)\" != '$before' ] && $P exec -T app cat /app/conf/app.conf | grep -qx c2") && ok "sync+restart: synced and restarted ($t ms)" || no "sync+restart" "$(ex cat /app/conf/app.conf; tail -8 watch.log)"
[ "$($P ps -q app)" = "$cid" ] && ok "sync+restart: same container" || no "sync+restart: same container" "id changed"

echo h1 > hook.txt
t=$(until_ok 20 sh -c "$P exec -T app cat /app/hook.ran | grep -qx h1") && ok "sync+exec: synced and ran ($t ms)" || no "sync+exec" "$(tail -8 watch.log)"

echo two > stamp.txt
t=$(until_ok 180 sh -c "[ \"\$($P ps -q app)\" != '$cid' ] && $P exec -T app cat /app/src/moved.txt") && ok "rebuild: a new container ($t ms)" || no "rebuild" "$(tail -15 watch.log)"
imgs=$($D images -q dzpw-app | wc -l | tr -d ' ')
[ "$imgs" -ge 1 ] && ok "rebuild: image present" || no "rebuild: image present" "$imgs"
echo v3 > src/moved.txt
t=$(until_ok 20 sh -c "$P exec -T app cat /app/src/moved.txt | grep -qx v3") && ok "sync after rebuild ($t ms)" || no "sync after rebuild" "$(tail -5 watch.log)"
if grep -qi "error" watch.log; then no "watch log has no error" "$(grep -i error watch.log | head -5)"; else ok "watch log has no error"; fi
echo "fails: $fails"
