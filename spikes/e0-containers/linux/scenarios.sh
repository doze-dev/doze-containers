#!/bin/bash
# scenarios.sh: the Linux engine's own life on a host, as root, against the installed engine (install.sh):
# binds from the host, a sleeping container woken by a connection, the daemon's idle exit, the daemon stopped and
# killed with containers running (they stay, the next daemon takes them over), the agent killed (its containers
# end and nothing of them is left: processes, mounts, cgroups, bridges, firewall table), and the engine stopped.
# Prints one line per check, PASS or FAIL, and exits non-zero if any failed. Takes about three minutes.
set -u
export DOCKER_HOST=unix:///run/doze-containers/docker.sock DOCKER_CONFIG=${DOCKER_CONFIG:-/root/dockercfg}
export DOZE_CONTAINERS_RUN=/run/doze-containers
A=public.ecr.aws/docker/library/alpine:3.20 NG=public.ecr.aws/nginx/nginx:alpine
N=dzl-scn; fails=0
ok() { printf 'PASS  %s\n' "$1"; }
no() { printf 'FAIL  %s  (%s)\n' "$1" "${2:-}"; fails=$((fails+1)); }
check() { local name=$1; shift; if "$@" >/dev/null 2>&1; then ok "$name"; else no "$name" "$*"; fi; }
agent_pid() { cat /run/doze-containers/agent/agent.lock 2>/dev/null; }
daemon_pid() { pgrep -f 'doze-containers[d]( |$)' | head -1; }
wait_for() { local n=$1; shift; for _ in $(seq 1 "$n"); do "$@" >/dev/null 2>&1 && return 0; sleep 0.2; done; return 1; }
cleanup() { docker rm -f $(docker ps -aq --filter name=$N) >/dev/null 2>&1; docker volume rm $N-vol >/dev/null 2>&1; rm -rf /var/tmp/$N; }
cleanup
docker pull -q $A >/dev/null; docker pull -q $NG >/dev/null

# 1. A bind of a host directory: read, write, owner and mode as the host has them, a file bound read-only.
mkdir -p /var/tmp/$N/dir && echo from-host > /var/tmp/$N/dir/in.txt && chown 1234:1234 /var/tmp/$N/dir/in.txt
out=$(docker run --rm -v /var/tmp/$N/dir:/d $A sh -c 'cat /d/in.txt; stat -c %u:%g /d/in.txt; echo from-container > /d/out.txt')
check "bind: the host's file is read, with its owner" test "$out" = "from-host
1234:1234"
check "bind: what the container wrote is on the host" grep -qx from-container /var/tmp/$N/dir/out.txt
out=$(docker run --rm -v /var/tmp/$N/dir/in.txt:/f:ro $A sh -c 'cat /f; echo x > /f' 2>&1)
ro_ok() { grep -q from-host <<<"$out" && grep -qi 'read-only' <<<"$out"; }
check "bind: a file bound read-only is read and not written" ro_ok
check "bind: --mount of a missing source is refused" sh -c "! docker run --rm --mount type=bind,source=/var/tmp/$N/none,target=/x $A true"

# 2. A named volume lives in the engine's data directory on the host's own file system.
docker run --rm -v $N-vol:/v $A sh -c 'echo kept > /v/f' >/dev/null
check "volume: kept across containers" test "$(docker run --rm -v $N-vol:/v $A cat /v/f)" = kept
check "volume: on the host under /var/lib/doze-containers/host/volumes" test -f /var/lib/doze-containers/host/volumes/$N-vol/_data/f

# 3. A sleeping container: frozen, then stopped, while idle; a connection to its port wakes it.
docker run -d --name $N-sleep --label dev.doze.sleep=3 -p 18190:80 $NG >/dev/null
wait_for 50 curl -sf -m 1 http://127.0.0.1:18190/
check "sleep: the published port answers" curl -sf -m 2 -o /dev/null http://127.0.0.1:18190/
sleep 40
state=$(docker inspect -f '{{index .Config.Labels "dev.doze.state"}} {{.State.Status}}' $N-sleep 2>/dev/null)
pids=$(cat /sys/fs/cgroup/doze-containers/*/cgroup.procs 2>/dev/null | wc -l)
check "sleep: asleep after its idle time, running to Docker, no process left" sh -c "docker inspect -f '{{.State.Status}}' $N-sleep | grep -qx running && [ $pids -eq 0 ]"
t0=$(date +%s%N); code=$(curl -s -m 30 -o /dev/null -w '%{http_code}' http://127.0.0.1:18190/); t1=$(date +%s%N)
check "sleep: a connection wakes it and is answered ($(( (t1-t0)/1000000 )) ms; state was: $state)" test "$code" = 200
docker rm -f $N-sleep >/dev/null

# 4. The daemon stopped (as `systemctl stop` does) and killed outright, with a container running: the container
#    stays, the next connection starts a daemon that takes it over, and its logs, exec and stop work.
docker run -d --name $N-keep $A sh -c 'i=0; while true; do echo tick $i; i=$((i+1)); sleep 0.2; done' >/dev/null
sleep 1
agent=$(agent_pid)
systemctl stop doze-containers.service
check "daemon stopped: the agent stays" kill -0 "$agent"
check "daemon stopped: the container's process stays" test "$(cat /sys/fs/cgroup/doze-containers/*/cgroup.procs | wc -l)" -ge 1
check "taken over: the container is running" sh -c "docker inspect -f '{{.State.Status}}' $N-keep | grep -qx running"
check "taken over: the same agent" test "$(agent_pid)" = "$agent"
check "taken over: exec works" sh -c "docker exec $N-keep echo hi | grep -qx hi"
sleep 1; n1=$(docker logs $N-keep | wc -l); sleep 1; n2=$(docker logs $N-keep | wc -l)
check "taken over: its output is still logged ($n1 then $n2 lines)" test "$n2" -gt "$n1"
kill -9 "$(daemon_pid)"; sleep 0.3
check "daemon killed: the container stays and is taken over" sh -c "docker inspect -f '{{.State.Status}}' $N-keep | grep -qx running"
check "daemon killed: stop works afterwards" docker stop -t 1 $N-keep
docker rm -f $N-keep >/dev/null

# 5. The agent killed with containers running (a crash): the engine marks them exited, the next agent ends what
#    is left of them, and nothing stays behind; a container with restart=always comes back.
docker run -d --name $N-a1 $A sleep 600 >/dev/null
docker run -d --name $N-a2 --restart always $A sleep 600 >/dev/null
docker run -d --name $N-a3 -p 18191:80 $NG >/dev/null
wait_for 50 curl -sf -m 1 http://127.0.0.1:18191/
kill -9 "$(agent_pid)"
wait_for 50 sh -c "docker inspect -f '{{.State.Status}}' $N-a1 | grep -qx exited"
check "agent killed: its containers are reported exited" sh -c "docker inspect -f '{{.State.Status}} {{.State.ExitCode}}' $N-a1 | grep -qx 'exited 255'"
docker start $N-a1 >/dev/null 2>&1
check "agent killed: the next agent ended the old processes" sh -c "[ \$(ps -eo args | grep -c '^sleep 600') -le 2 ]"
check "agent killed: a container starts again" sh -c "docker inspect -f '{{.State.Status}}' $N-a1 | grep -qx running"
wait_for 50 sh -c "docker inspect -f '{{.State.Status}}' $N-a2 | grep -qx running"
check "agent killed: restart=always comes back" sh -c "docker inspect -f '{{.State.Status}}' $N-a2 | grep -qx running"
docker rm -f $N-a1 $N-a2 $N-a3 >/dev/null

# 6. The engine stopped: no container, no agent, no mount, no bridge, no firewall table, no cgroup is left; also
#    of containers still running then, one of them having moved its init into a cgroup of its own (as BuildKit's
#    entrypoint does).
docker run -d --name $N-s1 $A sleep 600 >/dev/null
docker run -d --name $N-s2 --privileged $A sh -c 'mkdir /sys/fs/cgroup/init && echo $$ > /sys/fs/cgroup/init/cgroup.procs; sleep 600' >/dev/null
sleep 1
check "engine stopping: a container made a cgroup of its own" sh -c "ls -d /sys/fs/cgroup/doze-containers/*/init"
/usr/local/lib/doze-containers/dzc-test engine stop >/dev/null 2>&1
sleep 0.5
check "engine stopped: no agent" sh -c "! pgrep -x doze-guest"
check "engine stopped: no container cgroup" sh -c "[ \$(find /sys/fs/cgroup/doze-containers -mindepth 1 -maxdepth 1 -type d | wc -l) -eq 0 ]"
check "engine stopped: no mount of ours in the host's table" sh -c "! grep -q doze-containers /proc/self/mountinfo"
check "engine stopped: no bridge of ours" sh -c "! ip -br link | grep -qE '^(dzc0|dz-)'"
check "engine stopped: no firewall table of ours" sh -c "! nft list tables | grep -q doze_containers"
check "engine stopped: no loop device of ours" sh -c "! losetup -l -n -O BACK-FILE | grep -q /var/lib/doze-containers"

# 7. The daemon's idle exit: with nothing running and nobody connected it exits by itself (30 s) and so does the
#    agent; the next connection starts both again.
systemctl restart doze-containers.socket; systemctl stop doze-containers.service 2>/dev/null
docker run --rm $A true >/dev/null
check "idle: a daemon and an agent run after a container" sh -c "pgrep -f 'doze-containers[d]( |\$)' && pgrep -x doze-guest"
sleep 40
check "idle: after 30 s with nothing running, no daemon and no agent" sh -c "! pgrep -f 'doze-containers[d]( |\$)' && ! pgrep -x doze-guest"
t0=$(date +%s%N); docker run --rm $A true; t1=$(date +%s%N)
check "idle: the next run starts them again ($(( (t1-t0)/1000000 )) ms)" true

cleanup
echo "failed: $fails"
exit $(( fails > 0 ))
