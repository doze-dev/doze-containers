#!/bin/bash
# battery.sh DOCKER_HOST OUT.tsv [PRODUCT]: the 27 steps of ../s2/run_all.sh as ../engine/battery.sh adapted them for our
# engine (images from public.ecr.aws, Compose without build:), pointed at any product's Docker socket. Per step: pass,
# FAIL (the command and the last line it printed), or n/a (with why: a tool missing on this Mac, or a product's own
# feature). Everything is named h2h-s2-* or labelled dev.doze.h2h=1; ports 18188, 18189 and 15100 (not the engine
# agent's 18088, 18089, 15000). Needs DOCKER_CONFIG set by the caller (run.py uses a private one).
here=$(cd "$(dirname "$0")" && pwd)
export DOCKER_HOST=$1; out=$2; product=${3:-}
E=$here/../engine; S=$here/../s2
# Linux (a copy of h2h beside ../engine and ../idle, no ../s2): the caller says where s2 is (H2H_S2)
[ -d "$S" ] || S=${H2H_S2:-$S}
PTY="python3 $E/withpty.py"
W=$here/work/battery-work; mkdir -p "$W"; echo hello > "$W/hello.txt"
R=public.ecr.aws/docker/library
ALPINE=$R/alpine:3.20 NGINX=$R/nginx:alpine REDIS=$R/redis:7-alpine REGISTRY=$R/registry:2
L="--label dev.doze.h2h=1"; N=h2h-s2
: > "$out"; fails=""; ran=0
have_buildx=1; docker buildx version > /dev/null 2>&1 || have_buildx=0
to() { local n=$1; shift; "$@" & local p=$!; ( sleep "$n"; kill -TERM $p 2>/dev/null; sleep 1; kill -KILL $p 2>/dev/null ) & local k=$!; wait $p 2>/dev/null; kill $k 2>/dev/null; return 0; }
run() { ran=$((ran+1)); "$@" > "$W/out.last" 2>&1; local rc=$?; if [ $rc -ne 0 ]; then fails="$fails | $(echo "$*" | cut -c1-70) -> rc $rc: $(grep -v '^$' "$W/out.last" | tail -1 | cut -c1-200)"; fi; return 0; }
expect() { ran=$((ran+1)); local want=$1; shift; "$@" > "$W/out.last" 2>&1; grep -q "$want" "$W/out.last" || fails="$fails | $(echo "$*" | cut -c1-70) -> wanted '$want', got: $(head -1 "$W/out.last" | cut -c1-120)"; return 0; }
step() { cur=$1; na=$2; fails=""; ran=0; }
end() {
  if [ -n "$na" ]; then printf '%-30s %-8s %s\n' "$cur" n/a "$na"; printf '%s\tn/a\t%s\t\n' "$cur" "$na" >> "$out"
  elif [ -z "$fails" ]; then printf '%-30s %-8s %s\n' "$cur" pass "($ran commands)"; printf '%s\tpass\t\t\n' "$cur" >> "$out"
  else printf '%-30s %-8s %s\n' "$cur" FAIL "$fails"; printf '%s\tFAIL\t\t%s\n' "$cur" "$fails" >> "$out"; fi
}
cleanup() {
  for c in $(docker ps -aq --filter label=dev.doze.h2h=1) $N-web $N-a $N-a2 $N-reg; do docker rm -f -v "$c" > /dev/null 2>&1; done
  docker volume rm $N-vol $N-vol2 > /dev/null 2>&1; docker network rm $N-net > /dev/null 2>&1
  docker rmi $N/tagged:2 $N/committed:1 localhost:15100/$N/alpine:1 localhost:5050/$N/alpine:2 > /dev/null 2>&1
  (cd "$here/compose" && docker compose --profile tools down -v --remove-orphans > /dev/null 2>&1)
}
cleanup
NOBX="no buildx plugin on this Mac (not installed for anyone): not run"
[ "$(uname -s)" = Linux ] && NOBX="no buildx plugin on this host: not run"

step basics; run docker version; run docker info; run docker ps -a; run docker images; to 25 docker system df > "$W/out.last" 2>&1; run docker network ls; run docker volume ls; end
step pull; run docker pull $ALPINE; run docker pull $NGINX; run docker pull $REDIS; run docker pull $REGISTRY; end
step run-detached-everything; run docker run -d --name $N-web $L -p 18188:80 -e A=1 -v $N-vol:/data --restart unless-stopped --memory 128m --cpus 0.5 --health-cmd 'wget -qO- localhost >/dev/null || exit 1' --health-interval 2s $NGINX; end
step run-tty; expect tty-ok docker run --rm $L -t $ALPINE echo tty-ok; end
step run-stdin; ran=1; echo x | docker run --rm $L -i $ALPINE cat > "$W/out.last" 2>&1; grep -qx x "$W/out.last" || fails=" | echo x | docker run -i cat -> $(head -1 "$W/out.last")"; end
step run-pty-interactive; ran=1; $PTY docker run --rm $L -it $ALPINE sh -c 'echo pty-ok' > "$W/out.last" 2>&1; grep -q pty-ok "$W/out.last" || fails=" | docker run -it through a pty -> $(head -1 "$W/out.last")"; end
step run-hardened; expect 'uid=1000' docker run --rm $L --init --read-only --tmpfs /tmp --cap-drop ALL --user 1000 --security-opt no-new-privileges $ALPINE id; end
step run-privileged; run docker run --rm $L --privileged $ALPINE sh -c 'ls /dev | head -3'; end
step networks; run docker network create $L $N-net; run docker run -d --name $N-a $L --network $N-net $ALPINE sleep 120; run docker run --rm $L --network $N-net $ALPINE ping -c1 $N-a; run docker network inspect $N-net; end
step exec; run docker exec $N-web nginx -v; ran=$((ran+2)); $PTY docker exec -it $N-web sh -c 'echo exec-pty' > "$W/out.last" 2>&1; grep -q exec-pty "$W/out.last" || fails="$fails | docker exec -it -> $(head -1 "$W/out.last")"; echo hi | docker exec -i $N-web cat > "$W/out.last" 2>&1; grep -qx hi "$W/out.last" || fails="$fails | echo hi | docker exec -i cat -> $(head -1 "$W/out.last")"; expect 'X=1' docker exec -e X=1 -w /tmp -u root $N-web env; end
step logs; run docker logs $N-web; run docker logs --timestamps --since 1m --tail 5 $N-web; to 3 docker logs -f $N-web > "$W/out.last" 2>&1; end
step attach; to 3 docker attach --no-stdin --sig-proxy=false $N-a > "$W/out.last" 2>&1; ran=1; end
step inspect-and-stats; run docker inspect $N-web; run docker top $N-web; run docker stats --no-stream $N-web; run docker container ls -a --filter label=dev.doze.h2h=1 --format '{{.Names}} {{.Status}}'; ran=$((ran+2)); docker diff $N-web > "$W/diff.out" 2>&1 || fails="$fails | docker diff -> $(head -1 "$W/diff.out" | cut -c1-160)"; docker port $N-web > "$W/port.out" 2>&1; grep -q 18188 "$W/port.out" || fails="$fails | docker port -> shows no published port"; end
step lifecycle; run docker pause $N-web; run docker unpause $N-web; run docker update --memory 256m --memory-swap 256m $N-web; run docker rename $N-a $N-a2; run docker restart -t 2 $N-web; run docker stop -t 1 $N-a2; run docker start $N-a2; run docker kill $N-a2; run docker wait $N-a2; end
step cp; run docker cp $N-web:/etc/nginx/nginx.conf "$W/nginx.conf.copy"; run docker cp "$W/hello.txt" $N-web:/tmp/; end
step image-ops; run docker export -o "$W/web.tar" $N-web; run docker commit $N-web $N/committed:1; end
step image-ops-tag-history; run docker tag $ALPINE $N/tagged:2; run docker image history $N/tagged:2; run docker image inspect $N/tagged:2; expect Untagged docker rmi $N/tagged:2; end
step volumes; run docker volume create $L $N-vol2; run docker volume inspect $N-vol2; expect $N-vol2 docker volume ls --filter label=dev.doze.h2h=1; run docker volume rm $N-vol2; end
step events; ( to 6 docker events --filter label=dev.doze.h2h=1 > "$W/events.out" 2>&1 & ); sleep 1; run docker run --rm $L $ALPINE true; sleep 6; ran=$((ran+1)); for a in create start die destroy; do grep -q " $a " "$W/events.out" || fails="$fails | docker events: no '$a' event"; done; end
step build-legacy; DOCKER_BUILDKIT=0 run docker build $L -t $N/legacy:1 "$S/api"; docker rmi $N/legacy:1 > /dev/null 2>&1; end
if [ $have_buildx = 1 ]; then
step build-buildkit-docker-driver; run docker buildx build --load -t $N/bk:1 "$S/api"; end
step build-output-local; run docker buildx build --output type=local,dest="$W/out-local" "$S/api"; end
step buildx-container-driver; run docker buildx create --name $N-builder --driver docker-container --bootstrap; docker buildx rm $N-builder > /dev/null 2>&1; end
else
step build-buildkit-docker-driver "$NOBX"; end; step build-output-local "$NOBX"; end; step buildx-container-driver "$NOBX"; end
fi
step registry-push; run docker run -d --name $N-reg $L -p 15100:5000 $REGISTRY; sleep 2; run docker tag $ALPINE localhost:15100/$N/alpine:1; run docker push localhost:15100/$N/alpine:1; run docker rmi localhost:15100/$N/alpine:1; run docker pull localhost:15100/$N/alpine:1; expect pushed-and-pulled docker run --rm localhost:15100/$N/alpine:1 echo pushed-and-pulled; end
step compose-up; cd "$here/compose"; run docker compose up -d --wait; run docker compose ps; run docker compose logs --no-color --tail 3; run docker compose exec -T web nginx -v; run docker compose top; run docker compose images; expect 200 curl -s -m 5 -o /dev/null -w "%{http_code}" http://127.0.0.1:18189/; end
step compose-run-profile; expect "tool ran" docker compose --profile tools run --rm tool; to 4 docker compose events > "$W/out.last" 2>&1; run docker compose stop; run docker compose start; run docker compose restart api; end
step compose-down; run docker compose --profile tools down -v --remove-orphans; cd "$here"; end
step testcontainers; if [ -x "$E/out/tcvenv/bin/python" ]; then ran=1; TESTCONTAINERS_RYUK_DISABLED=true "$E/out/tcvenv/bin/python" "$E/tc_test.py" > "$W/out.last" 2>&1; grep -q "mapped .* 200" "$W/out.last" && grep -qx done "$W/out.last" || fails=" | testcontainers (Ryuk disabled) -> $(tail -1 "$W/out.last" | cut -c1-200)"; else na="no testcontainers venv at ../engine/out/tcvenv"; fi; end
cleanup
echo; awk -F'\t' '{n[$2]++} END {for (k in n) printf "%s %d  ", k, n[k]; print ""}' "$out"
