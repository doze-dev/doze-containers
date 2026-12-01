#!/bin/bash
# pgmem.sh DOCKER_HOST: postgres:16 up, then a 100,000-row workload; its cgroup memory by kind (root, Linux).
export DOCKER_HOST=$1
P=public.ecr.aws/docker/library/postgres:16
docker rm -f pgm >/dev/null 2>&1; docker run -d --name pgm -e POSTGRES_PASSWORD=x $P >/dev/null
for i in $(seq 120); do docker exec pgm psql -h 127.0.0.1 -U postgres -tAc "select 1" 2>/dev/null | grep -q 1 && break; sleep 0.5; done
pid=$(docker inspect -f {{.State.Pid}} pgm); cg=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/$pid/cgroup)
echo "cgroup $cg"; echo "after init: $(( $(cat $cg/memory.current) >> 20 )) MB"
docker exec pgm psql -h 127.0.0.1 -U postgres -q -c "create table t as select g as id, md5(g::text) as v from generate_series(1,100000) g; create index on t(v); select count(*) from t where v like 'ab%';" >/dev/null
echo "after workload: $(( $(cat $cg/memory.current) >> 20 )) MB"
grep -E "^(anon|file|shmem|file_mapped|kernel|active_file|inactive_file|file_dirty) " $cg/memory.stat | awk '{printf "%s %d MB\n", $1, $2/1048576}'
docker rm -f pgm >/dev/null
