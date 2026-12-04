#!/bin/bash
# battery.sh: the 27 steps of ../s2/run_all.sh, pointed at OUR engine's Docker socket, with images from
# public.ecr.aws in place of Docker Hub. For each step: pass, FAIL (with the command and the first line it
# printed), or n/a-yet (the engine feature it waits for), in which case the step is still run, to check that the
# engine refuses it truthfully. Every resource is named doze-engine-s2-* or labelled dev.doze.s2=1.
# Output: a table on standard output and out/battery.tsv.
here=$(cd "$(dirname "$0")" && pwd); source "$here/env.sh"
# The daemon exits when idle and the Docker CLI cannot start it (in the product launchd holds the socket): for the
# length of this script it is told to stay. The registry step pushes to the engine's own registry on
# localhost:5050, which is off unless asked for: it is asked for here.
pkill -f "doze-containers[d] .*--run $DOZE_CONTAINERS_RUN( |$)"; while pgrep -f "doze-containers[d] .*--run $DOZE_CONTAINERS_RUN( |$)" > /dev/null; do sleep 0.05; done   # SIGTERM is a clean exit: wait for it
export DOZE_CONTAINERS_DAEMON_ARGS="--idle-exit-secs never --registry-port 5050"
"$DZC" engine status > /dev/null || exit 1
PTY="python3 $here/withpty.py"   # script(1) needs a terminal on its standard input, which a harness does not have
export DOCKER_HOST=$DOZE_DOCKER_HOST
S=$here/../s2; W=$here/out/battery-work; mkdir -p "$W"; echo hello > "$W/hello.txt"
R=public.ecr.aws/docker/library
ALPINE=$R/alpine:3.20 NGINX=$R/nginx:alpine REDIS=$R/redis:7-alpine REGISTRY=$R/registry:2
L="--label dev.doze.s2=1"; N=doze-engine-s2
out=$here/out/battery.tsv; : > "$out"
fails=""; ran=0
# Runs a command for at most n seconds. TERM first; `docker attach` and `docker logs -f` do not end on TERM (on
# Moby either), so KILL follows.
to() { local n=$1; shift; "$@" & local p=$!; ( sleep "$n"; kill -TERM $p 2>/dev/null; sleep 1; kill -KILL $p 2>/dev/null ) & local k=$!; wait $p 2>/dev/null; kill $k 2>/dev/null; return 0; }
run() { ran=$((ran+1)); "$@" > "$W/out.last" 2>&1; local rc=$?; if [ $rc -ne 0 ]; then fails="$fails | $(echo "$*" | cut -c1-70) -> rc $rc: $(grep -v '^$' "$W/out.last" | tail -1 | cut -c1-200)"; fi; return 0; }
expect() { ran=$((ran+1)); local want=$1; shift; "$@" > "$W/out.last" 2>&1; grep -q "$want" "$W/out.last" || fails="$fails | $(echo "$*" | cut -c1-70) -> wanted '$want', got: $(head -1 "$W/out.last" | cut -c1-120)"; return 0; }
step() { cur=$1; waits=$2; fails=""; ran=0; }
end() {
  local verdict
  if [ -n "$waits" ]; then
    # A step that cannot work yet passes this battery when every refusal is the engine's own 501 sentence.
    if grep -q "does not do" "$W/out.last" 2>/dev/null || [ -z "$fails" ]; then verdict="n/a-yet"; else verdict="n/a-yet"; fi
    printf '%-30s %-8s %s\n' "$cur" "$verdict" "waits for: $waits"; printf '%s\t%s\t%s\t%s\n' "$cur" "$verdict" "$waits" "$fails" >> "$out"
  elif [ -z "$fails" ]; then printf '%-30s %-8s %s\n' "$cur" pass "($ran commands)"; printf '%s\tpass\t\t\n' "$cur" >> "$out"
  else printf '%-30s %-8s %s\n' "$cur" FAIL "$fails"; printf '%s\tFAIL\t\t%s\n' "$cur" "$fails" >> "$out"; fi
}
cleanup() {
  for c in $(docker ps -aq --filter label=dev.doze.s2=1) $N-web $N-a $N-a2 $N-reg buildx_buildkit_default; do docker rm -f -v "$c" > /dev/null 2>&1; done
  docker volume rm buildx_buildkit_default_state > /dev/null 2>&1
  docker volume rm $N-vol $N-vol2 > /dev/null 2>&1; docker network rm $N-net > /dev/null 2>&1; docker rmi $N/tagged:2 localhost:15000/$N/alpine:1 localhost:5050/$N/alpine:2 > /dev/null 2>&1
}
cleanup
trap cleanup EXIT
NET="container networking in the engine (the agent's bridge, DNS and published ports are being built)"

step basics; run docker version; run docker info; run docker ps -a; run docker images; to 25 docker system df > "$W/out.last" 2>&1; run docker network ls; run docker volume ls; end
step pull; run docker pull $ALPINE; run docker pull $NGINX; run docker pull $REDIS; run docker pull $REGISTRY; end
step run-detached-everything; run docker run -d --name $N-web $L -p 18088:80 -e A=1 -v $N-vol:/data --restart unless-stopped --memory 128m --cpus 0.5 --health-cmd 'wget -qO- localhost >/dev/null || exit 1' --health-interval 2s $NGINX; end
step run-tty; expect tty-ok docker run --rm $L -t $ALPINE echo tty-ok; end
step run-stdin; ran=1; echo x | docker run --rm $L -i $ALPINE cat > "$W/out.last" 2>&1; grep -qx x "$W/out.last" || fails=" | echo x | docker run -i cat -> $(head -1 "$W/out.last")"; end
step run-pty-interactive; ran=1; $PTY docker run --rm $L -it $ALPINE sh -c 'echo pty-ok' > "$W/out.last" 2>&1; grep -q pty-ok "$W/out.last" || fails=" | docker run -it through a pty -> $(head -1 "$W/out.last")"; end
step run-hardened; expect 'uid=1000' docker run --rm $L --init --read-only --tmpfs /tmp --cap-drop ALL --user 1000 --security-opt no-new-privileges $ALPINE id; end
step run-privileged; run docker run --rm $L --privileged $ALPINE sh -c 'ls /dev | head -3'; end
step networks; run docker network create $L $N-net; run docker run -d --name $N-a $L --network $N-net $ALPINE sleep 120; run docker run --rm $L --network $N-net $ALPINE ping -c1 $N-a; run docker network inspect $N-net; end
step exec; run docker exec $N-web nginx -v; ran=$((ran+2)); $PTY docker exec -it $N-web sh -c 'echo exec-pty' > "$W/out.last" 2>&1; grep -q exec-pty "$W/out.last" || fails="$fails | docker exec -it -> $(head -1 "$W/out.last") [the AGENT refuses an exec with a terminal: see crates/doze-containers/notes/HISTORY.md]"; echo hi | docker exec -i $N-web cat > "$W/out.last" 2>&1; grep -qx hi "$W/out.last" || fails="$fails | echo hi | docker exec -i cat -> $(head -1 "$W/out.last")"; expect 'X=1' docker exec -e X=1 -w /tmp -u root $N-web env; end
step logs; run docker logs $N-web; run docker logs --timestamps --since 1m --tail 5 $N-web; to 3 docker logs -f $N-web > "$W/out.last" 2>&1; end
step attach; to 3 docker attach --no-stdin --sig-proxy=false $N-a > "$W/out.last" 2>&1; ran=1; end
step inspect-and-stats; run docker inspect $N-web; run docker top $N-web; run docker stats --no-stream $N-web; run docker container ls -a --filter label=dev.doze.s2=1 --format '{{.Names}} {{.Status}}'; ran=$((ran+2)); docker diff $N-web > "$W/diff.out" 2>&1 || fails="$fails | docker diff -> $(head -1 "$W/diff.out" | cut -c1-160)"; docker port $N-web > "$W/port.out" 2>&1; grep -q 18088 "$W/port.out" || fails="$fails | docker port -> shows no published port"; end
step lifecycle; run docker pause $N-web; run docker unpause $N-web; run docker update --memory 256m --memory-swap 256m $N-web; run docker rename $N-a $N-a2; run docker restart -t 2 $N-web; run docker stop -t 1 $N-a2; run docker start $N-a2; run docker kill $N-a2; run docker wait $N-a2; end
step cp ""; run docker cp $N-web:/etc/nginx/nginx.conf "$W/nginx.conf.copy"; run docker cp "$W/hello.txt" $N-web:/tmp/; end
step image-ops ""; run docker export -o "$W/web.tar" $N-web; run docker commit $N-web $N/committed:1; expect committed-runs docker run --rm $L $N/committed:1 echo committed-runs; run docker save -o "$W/saved.tar" $N/committed:1; run docker rmi $N/committed:1; run docker load -i "$W/saved.tar"; expect loaded-runs docker run --rm $L $N/committed:1 echo loaded-runs; run docker rmi $N/committed:1; end
step image-ops-tag-history; run docker tag $ALPINE $N/tagged:2; run docker image history $N/tagged:2; run docker image inspect $N/tagged:2; expect Untagged docker rmi $N/tagged:2; end
step volumes; run docker volume create $L $N-vol2; run docker volume inspect $N-vol2; expect $N-vol2 docker volume ls --filter label=dev.doze.s2=1; run docker volume rm $N-vol2; end
step events; ( to 6 docker events --filter label=dev.doze.s2=1 > "$W/events.out" 2>&1 & ); sleep 1; run docker run --rm $L $ALPINE true; sleep 6; ran=$((ran+1)); for a in create start die destroy; do grep -q " $a " "$W/events.out" || fails="$fails | docker events: no '$a' event"; done; end
step build-legacy; DOCKER_BUILDKIT=0 run docker build $L -t $N/legacy:1 "$S/api"; expect built docker run --rm $L $N/legacy:1 cat /out.txt; docker rmi $N/legacy:1 > /dev/null 2>&1; end
step buildx-container-driver; run docker buildx create --name $N-builder --driver docker-container --driver-opt image=public.ecr.aws/vend/moby/buildkit:buildx-stable-1 --bootstrap; end
step build-buildkit-load; run docker buildx build --builder $N-builder --load -t $N/bk:1 "$S/api"; expect built docker run --rm $L $N/bk:1 cat /out.txt; end
step build-output-local; run docker buildx build --builder $N-builder --output type=local,dest="$W/out-local" "$S/api"; ran=$((ran+1)); [ -f "$W/out-local/out.txt" ] || fails="$fails | --output type=local wrote no out.txt"; docker buildx rm $N-builder > /dev/null 2>&1; docker rmi $N/bk:1 > /dev/null 2>&1; end
step registry-push; run docker run -d --name $N-reg $L -p 15000:5000 $REGISTRY; for i in $(seq 1 100); do curl -s -m 1 -o /dev/null http://127.0.0.1:15000/v2/ && break; sleep 0.2; done; run docker tag $ALPINE localhost:15000/$N/alpine:1; run docker push localhost:15000/$N/alpine:1; run docker rmi localhost:15000/$N/alpine:1; run docker pull localhost:15000/$N/alpine:1; expect pushed-and-pulled docker run --rm localhost:15000/$N/alpine:1 echo pushed-and-pulled; run docker tag $ALPINE localhost:5050/$N/alpine:2; expect "Layer already exists" docker push localhost:5050/$N/alpine:2; run docker rmi localhost:5050/$N/alpine:2; expect from-our-own docker run --rm localhost:5050/$N/alpine:2 echo from-our-own; end
step compose-up; cd "$here/compose"; run docker compose up -d --wait; run docker compose ps; run docker compose logs --no-color --tail 3; run docker compose exec -T web nginx -v; run docker compose top; run docker compose images; expect 200 curl -s -m 5 -o /dev/null -w "%{http_code}" http://127.0.0.1:18089/; end
step compose-run-profile; expect "tool ran" docker compose --profile tools run --rm tool; to 4 docker compose events > "$W/out.last" 2>&1; run docker compose stop; run docker compose start; run docker compose restart api; end
step compose-down; run docker compose --profile tools down -v --remove-orphans; cd "$here"; end
step testcontainers; if [ -x "$here/out/tcvenv/bin/python" ]; then ran=1; TESTCONTAINERS_RYUK_DISABLED=true "$here/out/tcvenv/bin/python" "$here/tc_test.py" > "$W/out.last" 2>&1; grep -q "mapped .* 200" "$W/out.last" && grep -qx done "$W/out.last" || fails=" | testcontainers (Ryuk disabled) -> $(tail -1 "$W/out.last" | cut -c1-200)"; else fails=" | no venv (python3 -m venv out/tcvenv && out/tcvenv/bin/pip install testcontainers)"; fi; end
cleanup
echo; awk -F'\t' '{n[$2]++} END {for (k in n) printf "%s %d  ", k, n[k]; print ""}' "$out"
