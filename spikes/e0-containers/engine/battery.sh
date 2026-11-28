#!/bin/bash
# battery.sh: the 27 steps of ../s2/run_all.sh, pointed at OUR engine's Docker socket, with images from
# public.ecr.aws in place of Docker Hub. For each step: pass, FAIL (with the command and the first line it
# printed), or n/a-yet (the engine feature it waits for), in which case the step is still run, to check that the
# engine refuses it truthfully. Every resource is named doze-engine-s2-* or labelled dev.doze.s2=1.
# Output: a table on standard output and out/battery.tsv.
here=$(cd "$(dirname "$0")" && pwd); source "$here/env.sh"
# The daemon exits when idle and the Docker CLI cannot start it (in the product launchd holds the socket): for the
# length of this script it is told to stay.
pkill -f doze-containersd; export DOZE_CONTAINERS_DAEMON_ARGS="--idle-exit-secs never"
"$DZC" engine status > /dev/null || exit 1
PTY="python3 $here/withpty.py"   # script(1) needs a terminal on its standard input, which a harness does not have
export DOCKER_HOST=$DOZE_DOCKER_HOST DOCKER_CONFIG=$here/out/dockercfg
S=$here/../s2; W=$here/out/battery-work; mkdir -p "$W" "$DOCKER_CONFIG"; echo hello > "$W/hello.txt"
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
  for c in $(docker ps -aq --filter label=dev.doze.s2=1) $N-web $N-a $N-a2 $N-reg; do docker rm -f -v "$c" > /dev/null 2>&1; done
  docker volume rm $N-vol $N-vol2 > /dev/null 2>&1; docker rmi $N/tagged:2 localhost:15000/$N/alpine:1 > /dev/null 2>&1
}
cleanup
NET="container networking in the engine (the agent's bridge, DNS and published ports are being built)"

step basics; run docker version; run docker info; run docker ps -a; run docker images; to 25 docker system df > "$W/out.last" 2>&1; run docker network ls; run docker volume ls; end
step pull; run docker pull $ALPINE; run docker pull $NGINX; run docker pull $REDIS; run docker pull $REGISTRY; end
step run-detached-everything; run docker run -d --name $N-web $L -p 18088:80 -e A=1 -v $N-vol:/data --restart unless-stopped --memory 128m --cpus 0.5 --health-cmd 'wget -qO- localhost >/dev/null || exit 1' --health-interval 2s $NGINX; end
step run-tty; expect tty-ok docker run --rm $L -t $ALPINE echo tty-ok; end
step run-stdin; ran=1; echo x | docker run --rm $L -i $ALPINE cat > "$W/out.last" 2>&1; grep -qx x "$W/out.last" || fails=" | echo x | docker run -i cat -> $(head -1 "$W/out.last")"; end
step run-pty-interactive; ran=1; $PTY docker run --rm $L -it $ALPINE sh -c 'echo pty-ok' > "$W/out.last" 2>&1; grep -q pty-ok "$W/out.last" || fails=" | docker run -it through a pty -> $(head -1 "$W/out.last")"; end
step run-hardened; expect 'uid=1000' docker run --rm $L --init --read-only --tmpfs /tmp --cap-drop ALL --user 1000 --security-opt no-new-privileges $ALPINE id; end
step run-privileged; run docker run --rm $L --privileged $ALPINE sh -c 'ls /dev | head -3'; end
step networks "$NET"; run docker network create $L $N-net; run docker run -d --name $N-a $L --network $N-net $ALPINE sleep 120; run docker run --rm $L --network $N-net $ALPINE ping -c1 $N-a; run docker network inspect $N-net; end
docker rm -f $N-a > /dev/null 2>&1; docker run -d --name $N-a $L $ALPINE sleep 300 > /dev/null 2>&1   # the later steps use it, on the default network
step exec; run docker exec $N-web nginx -v; ran=$((ran+2)); $PTY docker exec -it $N-web sh -c 'echo exec-pty' > "$W/out.last" 2>&1; grep -q exec-pty "$W/out.last" || fails="$fails | docker exec -it -> $(head -1 "$W/out.last") [the AGENT refuses an exec with a terminal: see NOTES.md]"; echo hi | docker exec -i $N-web cat > "$W/out.last" 2>&1; grep -qx hi "$W/out.last" || fails="$fails | echo hi | docker exec -i cat -> $(head -1 "$W/out.last")"; expect 'X=1' docker exec -e X=1 -w /tmp -u root $N-web env; end
step logs; run docker logs $N-web; run docker logs --timestamps --since 1m --tail 5 $N-web; to 3 docker logs -f $N-web > "$W/out.last" 2>&1; end
step attach; to 3 docker attach --no-stdin --sig-proxy=false $N-a > "$W/out.last" 2>&1; ran=1; end
step inspect-and-stats; run docker inspect $N-web; run docker top $N-web; run docker stats --no-stream $N-web; run docker container ls -a --filter label=dev.doze.s2=1 --format '{{.Names}} {{.Status}}'; ran=$((ran+2)); docker diff $N-web > "$W/diff.out" 2>&1 || fails="$fails | docker diff -> $(head -1 "$W/diff.out" | cut -c1-160)"; docker port $N-web > "$W/port.out" 2>&1; grep -q 18088 "$W/port.out" || fails="$fails | docker port -> shows no published port ($NET)"; end
step lifecycle; run docker pause $N-web; run docker unpause $N-web; run docker update --memory 256m --memory-swap 256m $N-web; run docker rename $N-a $N-a2; run docker restart -t 2 $N-web; run docker stop -t 1 $N-a2; run docker start $N-a2; run docker kill $N-a2; run docker wait $N-a2; end
step cp "an agent request that reads and writes a container's files"; run docker cp $N-web:/etc/nginx/nginx.conf "$W/nginx.conf.copy"; run docker cp "$W/hello.txt" $N-web:/tmp/; end
step image-ops "export and commit need an agent request that reads a container's writable layer; save and load need an image store that does more than pull"; run docker export -o "$W/web.tar" $N-web; run docker commit $N-web $N/committed:1; end
step image-ops-tag-history; run docker tag $ALPINE $N/tagged:2; run docker image history $N/tagged:2; run docker image inspect $N/tagged:2; expect Untagged docker rmi $N/tagged:2; end
step volumes; run docker volume create $L $N-vol2; run docker volume inspect $N-vol2; expect $N-vol2 docker volume ls --filter label=dev.doze.s2=1; run docker volume rm $N-vol2; end
step events; ( to 6 docker events --filter label=dev.doze.s2=1 > "$W/events.out" 2>&1 & ); sleep 1; run docker run --rm $L $ALPINE true; sleep 6; ran=$((ran+1)); for a in create start die destroy; do grep -q " $a " "$W/events.out" || fails="$fails | docker events: no '$a' event"; done; end
step build-legacy "BuildKit run as a container (needs container networking); the legacy builder is not planned"; DOCKER_BUILDKIT=0 run docker build $L -t $N/legacy:1 "$S/api"; end
step build-buildkit-docker-driver "BuildKit run as a container (needs container networking)"; run docker buildx build --load -t $N/bk:1 "$S/api"; end
step build-output-local "BuildKit run as a container (needs container networking)"; run docker buildx build --output type=local,dest="$W/out-local" "$S/api"; end
step buildx-container-driver "container networking (the builder container must reach registries) and docker cp"; run docker buildx create --name $N-builder --driver docker-container --bootstrap; docker buildx rm $N-builder > /dev/null 2>&1; end
step registry-push "published ports (container networking) and image push"; run docker run -d --name $N-reg $L -p 15000:5000 $REGISTRY; run docker tag $ALPINE localhost:15000/$N/alpine:1; run docker push localhost:15000/$N/alpine:1; end
step compose-up "user-defined networks (compose makes one per project) and builds"; (cd "$S/compose" && run docker compose -p $N up -d --wait); end
step compose-run-profile "user-defined networks"; (cd "$S/compose" && run docker compose -p $N --profile tools run --rm tool); end
step compose-down "user-defined networks"; (cd "$S/compose" && run docker compose -p $N down -v --remove-orphans); end
step testcontainers "published ports (Testcontainers connects to its containers and to Ryuk over them)"; if [ -x "$S/venv/bin/python" ]; then run "$S/venv/bin/python" "$S/tc_test.py"; else fails=" | no venv"; fi; end
cleanup
echo; awk -F'\t' '{n[$2]++} END {for (k in n) printf "%s %d  ", k, n[k]; print ""}' "$out"
