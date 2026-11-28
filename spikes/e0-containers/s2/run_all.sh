#!/bin/bash
# S2: drive the real Docker clients through the logging proxy. Every resource is named doze-s2-* or labelled dev.doze.s2=1.
S=$(cd "$(dirname "$0")" && pwd); cd $S
export DOCKER_HOST=unix://${DZ_PROXY_SOCK:-$HOME/.dz2/p.sock} DOCKER_CONFIG=$S/dockercfg
mkdir -p $S/work; echo hello > $S/work/hello.txt
STEPS=$S/steps.log; : > $STEPS
L="--label dev.doze.s2=1"; export TOK=s3cret
step() { echo "$1 $(perl -MTime::HiRes=time -e 'printf "%.3f", time')" >> $STEPS; echo "== $1"; }
to() { local n=$1; shift; "$@" & local p=$!; ( sleep $n; kill -TERM $p 2>/dev/null ) & local k=$!; wait $p 2>/dev/null; kill $k 2>/dev/null; return 0; }
run() { "$@" > $S/out.last 2>&1; local rc=$?; [ $rc -ne 0 ] && { echo "   FAIL($rc): $*"; head -c 300 $S/out.last; echo; }; return 0; }

step basics;   run docker version; run docker info; run docker ps -a; run docker images; to 25 docker system df > out.last 2>&1; run docker network ls; run docker volume ls
step pull;     run docker pull alpine:3.20; run docker pull nginx:alpine; run docker pull redis:7-alpine; run docker pull registry:2
step run-detached-everything; run docker run -d --name doze-s2-web $L -p 18088:80 -e A=1 -v doze-s2-vol:/data --restart unless-stopped --memory 128m --cpus 0.5 --health-cmd 'wget -qO- localhost >/dev/null || exit 1' --health-interval 2s nginx:alpine
step run-tty;  run docker run --rm $L -t alpine:3.20 echo tty-ok
step run-stdin; echo x | docker run --rm $L -i alpine:3.20 cat > out.last 2>&1
step run-pty-interactive; script -q /dev/null docker run --rm $L -it alpine:3.20 sh -c 'echo pty-ok' > out.last 2>&1
step run-hardened; run docker run --rm $L --init --read-only --tmpfs /tmp --cap-drop ALL --user 1000 --security-opt no-new-privileges alpine:3.20 id
step run-privileged; run docker run --rm $L --privileged alpine:3.20 sh -c 'ls /dev | head -3'
step networks; run docker network create $L doze-s2-net; run docker run -d --name doze-s2-a $L --network doze-s2-net alpine:3.20 sleep 120; run docker run --rm $L --network doze-s2-net alpine:3.20 ping -c1 doze-s2-a; run docker network inspect doze-s2-net; run docker network connect doze-s2-net doze-s2-web; run docker network disconnect doze-s2-net doze-s2-web
step exec;     run docker exec doze-s2-web nginx -v; script -q /dev/null docker exec -it doze-s2-web sh -c 'echo exec-pty' > out.last 2>&1; echo hi | docker exec -i doze-s2-web cat > out.last 2>&1; run docker exec -e X=1 -w /tmp -u root doze-s2-web env
step logs;     run docker logs doze-s2-web; run docker logs --timestamps --since 1m --tail 5 doze-s2-web; to 3 docker logs -f doze-s2-web > out.last 2>&1
step attach;   to 3 docker attach --no-stdin doze-s2-a > out.last 2>&1
step inspect-and-stats; run docker inspect doze-s2-web; run docker top doze-s2-web; run docker stats --no-stream doze-s2-web; run docker diff doze-s2-web; run docker port doze-s2-web; run docker container ls -a --filter label=dev.doze.s2=1 --format '{{.Names}}'
step lifecycle; run docker pause doze-s2-web; run docker unpause doze-s2-web; run docker update --memory 256m doze-s2-web; run docker rename doze-s2-a doze-s2-a2; run docker restart doze-s2-web; run docker stop doze-s2-a2; run docker start doze-s2-a2; run docker kill doze-s2-a2; run docker wait doze-s2-a2
step cp;       run docker cp doze-s2-web:/etc/nginx/nginx.conf $S/work/nginx.conf.copy; run docker cp $S/work/hello.txt doze-s2-web:/tmp/; docker cp doze-s2-web:/etc/hostname - > out.last 2>&1
step image-ops; run docker export -o $S/work/web.tar doze-s2-web; run docker commit doze-s2-web doze-s2/committed:1; run docker tag doze-s2/committed:1 doze-s2/committed:2; run docker image history doze-s2/committed:1; run docker image inspect doze-s2/committed:1; run docker save -o $S/work/c.tar doze-s2/committed:1; run docker rmi doze-s2/committed:2; run docker load -i $S/work/c.tar; run docker image prune -f --filter label=dev.doze.s2=1
step volumes;  run docker volume create $L doze-s2-vol2; run docker volume inspect doze-s2-vol2; run docker volume ls --filter label=dev.doze.s2=1; run docker volume rm doze-s2-vol2
step events;   ( to 6 docker events --filter label=dev.doze.s2=1 > out.last 2>&1 & ); sleep 1; run docker run --rm $L alpine:3.20 true; sleep 6
step build-legacy; DOCKER_BUILDKIT=0 run docker build $L -t doze-s2/legacy:1 $S/api
step build-buildkit-docker-driver; run docker buildx build --load -t doze-s2/bk:1 --secret id=tok,src=$S/work/hello.txt $S/api
step build-output-local; run docker buildx build --output type=local,dest=$S/work/out-local $S/api
step buildx-container-driver; run docker buildx create --name doze-s2-builder --driver docker-container --bootstrap; run docker buildx build --builder doze-s2-builder --load -t doze-s2/bk2:1 --cache-to type=local,dest=$S/work/cache --cache-from type=local,src=$S/work/cache $S/api; run docker buildx rm doze-s2-builder
step registry-push; run docker run -d --name doze-s2-reg $L -p 15000:5000 registry:2; sleep 2; run docker tag alpine:3.20 localhost:15000/doze-s2/alpine:1; run docker push localhost:15000/doze-s2/alpine:1; run docker rmi localhost:15000/doze-s2/alpine:1; run docker pull localhost:15000/doze-s2/alpine:1
step compose-up; (cd compose && run docker compose up -d --build --wait && run docker compose ps && run docker compose logs --no-color --tail 3 && run docker compose exec -T web nginx -v && run docker compose top && run docker compose images && run docker compose config)
step compose-run-profile; (cd compose && run docker compose --profile tools run --rm tool && to 4 docker compose events > out.last 2>&1; run docker compose stop && run docker compose start && run docker compose restart api)
step compose-down; (cd compose && run docker compose down -v --remove-orphans)
step testcontainers; $S/venv/bin/python $S/tc_test.py > tc.out 2>&1; tail -c 400 tc.out
step cleanup
docker rm -f $(docker ps -aq --filter label=org.testcontainers=true) > /dev/null 2>&1; for c in $(docker ps -aq --filter label=dev.doze.s2=1) doze-s2-web doze-s2-a doze-s2-a2 doze-s2-reg; do docker rm -f -v $c > /dev/null 2>&1; done
docker network rm doze-s2-net > /dev/null 2>&1; docker volume rm doze-s2-vol > /dev/null 2>&1; docker rmi -f doze-s2c-api > /dev/null 2>&1
for i in doze-s2/committed:1 doze-s2/legacy:1 doze-s2/bk:1 doze-s2/bk2:1 localhost:15000/doze-s2/alpine:1; do docker rmi -f $i > /dev/null 2>&1; done
step done
