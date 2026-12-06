#!/usr/bin/env python3
"""differential.py [CASE...]: the same docker CLI commands against Colima's Moby and against our engine, compared.

For every case: the CLI's exit code, its standard output and its standard error, after ids, times and durations
are replaced by placeholders. Then `docker inspect` field by field, the event sequence of a run/stop/rm, the raw
bytes of `logs` over the API, and the big ones (100 MB through attach and through logs, 50 containers at once).
Both engines get the image under one name, `alpine:3` (Moby has it; ours gets a tag on the alpine it pulled from
public.ecr.aws), so every command is the same text. Everything made is named doze-engine-d-*.
Prints a table and writes out/differential.tsv. The daemon must be running and told to stay
(DOZE_CONTAINERS_DAEMON_ARGS="--idle-exit-secs never" dzc-test engine status).
"""
import hashlib, json, os, re, subprocess, sys, time

here = os.path.dirname(os.path.abspath(__file__))
ours_host = subprocess.run(["bash", "-c", f"source {here}/env.sh && echo $DOZE_DOCKER_HOST"], capture_output=True, text=True).stdout.strip()
moby_host = subprocess.run(["docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"], capture_output=True, text=True, env={k: v for k, v in os.environ.items() if k != "DOCKER_HOST"}).stdout.strip()
HOSTS = {"moby": moby_host, "ours": ours_host}
N = "doze-engine-d"
rows = []

def sh(engine, script, timeout=120, stdin=None, binary=False):
    env = dict(os.environ, DOCKER_HOST=HOSTS[engine], N=N, PTY=f"python3 {here}/withpty.py")
    try:
        p = subprocess.run(["bash", "-c", script], capture_output=True, env=env, timeout=timeout, input=stdin)
        out, err, rc = p.stdout, p.stderr, p.returncode
    except subprocess.TimeoutExpired as e:
        out, err, rc = e.stdout or b"", (e.stderr or b"") + b"[TIMEOUT]", -1
    return (rc, out, err) if binary else (rc, out.decode(errors="replace"), err.decode(errors="replace"))

def norm(text):
    text = re.sub(r"\b[0-9a-f]{64}\b", "<ID>", text)
    text = re.sub(r"\b[0-9a-f]{12}\b", "<id>", text)
    text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)", "<time>", text)
    text = re.sub(r"(Less than a second|About a minute|\d+ (second|minute)s?)( ago)?", "<dur>", text)
    text = re.sub(r"\[exit (\S+) after [\d.]+s\]", r"[exit \1]", text)
    return re.sub(r"[ \t]+", " ", text).replace("\r", "").strip()

def case(name, script, compare=("rc", "out", "err"), note="", timeout=120, cleanup=None):
    if len(sys.argv) > 1 and not any(want in name for want in sys.argv[1:]):
        return
    got = {}
    for engine in HOSTS:
        got[engine] = sh(engine, script, timeout)
        if cleanup:
            sh(engine, cleanup)
    (mrc, mout, merr), (orc, oout, oerr) = got["moby"], got["ours"]
    same = {"rc": mrc == orc, "out": norm(mout) == norm(oout), "err": norm(merr) == norm(oerr)}
    verdict = "same" if all(same[k] for k in compare) else "DIFF(" + ",".join(k for k in compare if not same[k]) + ")"
    detail = ""
    if verdict != "same":
        for key, m, o in (("out", mout, oout), ("err", merr, oerr)):
            if key in compare and not same[key]:
                detail += f" {key}: moby={norm(m)[:110]!r} ours={norm(o)[:110]!r}"
    rows.append((name, mrc, orc, verdict, note, detail))
    print(f"{name:34} moby rc {mrc:<4} ours rc {orc:<4} {verdict:14} {note}{detail}", flush=True)

sh("ours", "docker pull -q public.ecr.aws/docker/library/alpine:3.20 && docker tag public.ecr.aws/docker/library/alpine:3.20 alpine:3")
for engine in HOSTS:
    sh(engine, 'docker rm -f $(docker ps -aq --filter name=$N-) 2>/dev/null; docker volume rm $N-vol $N-v $N-m 2>/dev/null; docker network rm $(docker network ls -q --filter name=$N-) 2>/dev/null')

A = "alpine:3"
case("run --rm echo", f"docker run --rm {A} echo hi")
case("exit code 3", f"docker run --rm {A} sh -c 'echo out; echo err >&2; exit 3'")
case("exit 127 no such program", f"docker run --rm {A} nosuchprogram", compare=("rc",), note="stderr wording differs by design (no runc in ours)")
case("exit 126 not executable", f"docker run --rm {A} /etc/passwd", compare=("rc",))
case("exit 125 daemon refuses", f"docker run --rm --memory 1k {A} true", compare=("rc",))
case("exit 137 killed", f"docker run --rm {A} sh -c 'kill -9 $$'")
case("exit 143 init + stop", f"docker run -d --init --name $N-143 {A} sleep 60 >/dev/null; docker stop -t 5 $N-143 >/dev/null; docker inspect --format '{{{{.State.ExitCode}}}} {{{{.State.Status}}}}' $N-143", cleanup="docker rm -f $N-143")
case("stop without init: 137", f"docker run -d --name $N-137 {A} sleep 60 >/dev/null; docker stop -t 1 $N-137 >/dev/null; docker inspect --format '{{{{.State.ExitCode}}}}' $N-137", cleanup="docker rm -f $N-137")
case("--name conflict", f"docker run -d --name $N-dup {A} sleep 30 >/dev/null; docker run -d --name $N-dup {A} sleep 30", cleanup="docker rm -f $N-dup")
case("-e -w -u --entrypoint", f"docker run --rm -e A=1 -w /tmp -u 1000:1000 --entrypoint /bin/sh {A} -c 'echo $A; pwd; id -u; id -g; echo $HOME'")
case("--read-only", f"docker run --rm --read-only {A} sh -c 'touch /x; echo rc=$?'")
case("--tmpfs", f"docker run --rm --read-only --tmpfs /scratch {A} sh -c 'touch /scratch/a && echo ok; grep scratch /proc/mounts | cut -d\" \" -f1-3'")
case("-v named volume", f"docker run --rm -v $N-vol:/data {A} sh -c 'echo kept > /data/f'; docker run --rm -v $N-vol:/data {A} cat /data/f; docker volume ls -q --filter name=$N-vol", cleanup="docker volume rm $N-vol")
case("--memory --cpus", f"docker run --rm --memory 64m --cpus 0.5 {A} sh -c 'cat /sys/fs/cgroup/memory.max /sys/fs/cgroup/cpu.max'")
case("--restart on-failure:2", f"docker run -d --name $N-rs --restart on-failure:2 {A} sh -c 'exit 1' >/dev/null; sleep 4; docker inspect --format '{{{{.RestartCount}}}} {{{{.State.Status}}}} {{{{.State.ExitCode}}}}' $N-rs", cleanup="docker rm -f $N-rs")
case("--health-*", f"docker run -d --name $N-h --health-cmd true --health-interval 1s {A} sleep 30 >/dev/null; sleep 4; docker inspect --format '{{{{.State.Health.Status}}}}' $N-h; docker ps --filter name=$N-h --format '{{{{.Status}}}}'", cleanup="docker rm -f $N-h")
case("--init", f"docker run --rm --init {A} sh -c 'cat /proc/1/comm'", note="")
case("--cap-drop ALL", f"docker run --rm --cap-drop ALL {A} grep -E 'Cap(Prm|Eff|Bnd)' /proc/self/status")
case("--cap-add NET_ADMIN", f"docker run --rm --cap-add NET_ADMIN {A} grep -E 'Cap(Prm|Eff|Bnd)' /proc/self/status")
case("--privileged", f"docker run --rm --privileged {A} sh -c 'grep CapEff /proc/self/status; cat /proc/self/status | grep Seccomp:'", note="CapEff differs only if the two kernels know different capabilities")
case("default caps and seccomp", f"docker run --rm {A} sh -c 'grep -E \"Cap(Eff|Bnd)|Seccomp:|NoNewPrivs\" /proc/self/status'")
case("stdin piping", f"echo x | docker run --rm -i {A} cat")
case("1 MB through stdin", f"head -c 1000000 /dev/zero | docker run --rm -i {A} sha256sum")
case("interleaved out/err", f"docker run --rm {A} sh -c 'for i in 1 2 3; do echo o$i; echo e$i >&2; done'")
case("-it through a pty", f"$PTY docker run --rm -it {A} sh -c 'tty; echo ok'")
case("-t without stdin", f"docker run --rm -t {A} sh -c 'tty; echo ok'")
case("exec", f"docker run -d --name $N-x {A} sleep 60 >/dev/null; docker exec -e B=2 -w /tmp -u 1000 $N-x sh -c 'echo $B; pwd; id -u'; docker exec $N-x sh -c 'exit 9'; echo rc=$?; echo hi | docker exec -i $N-x cat", cleanup="docker rm -f $N-x")
case("exec -it through a pty", f"docker run -d --name $N-xt {A} sleep 60 >/dev/null; $PTY docker exec -it $N-xt sh -c 'tty; echo ok'", cleanup="docker rm -f $N-xt", note="ours: the agent refuses an exec with a terminal")
case("ps columns", f"docker run -d --name $N-ps {A} sleep 60 >/dev/null; docker ps --filter name=$N-ps; docker stop -t 0 $N-ps >/dev/null; docker ps -a --filter name=$N-ps --format '{{{{.Names}}}}|{{{{.Image}}}}|{{{{.Command}}}}|{{{{.Status}}}}|{{{{.State}}}}|{{{{.Ports}}}}'", cleanup="docker rm -f $N-ps")
case("logs of a stopped container", f"docker run --name $N-l {A} sh -c 'echo one; echo two >&2; echo three'; docker logs $N-l; docker logs --tail 1 $N-l 2>/dev/null; docker logs -t $N-l 2>&1 | cut -c31- | sort", cleanup="docker rm -f $N-l")
case("events of run/stop/rm", f"(docker events --filter container=$N-ev --format '{{{{.Action}}}}' > /tmp/$N-ev.$$ &) ; sleep 1; docker run -d --name $N-ev {A} sleep 60 >/dev/null; docker stop -t 0 $N-ev >/dev/null; docker rm $N-ev >/dev/null; sleep 1; pkill -f 'docker events --filter container='$N'-ev'; tr '\\n' ' ' < /tmp/$N-ev.$$; rm -f /tmp/$N-ev.$$", note="network connect/disconnect events wait for networking")
case("rm of a running container", f"docker run -d --name $N-rm {A} sleep 60 >/dev/null; docker rm $N-rm; echo rc=$?; docker rm -f $N-rm; docker rm $N-rm; echo rc=$?")
case("pause/unpause/kill/wait", f"docker run -d --name $N-pk {A} sleep 60 >/dev/null; docker pause $N-pk; docker inspect --format '{{{{.State.Status}}}}' $N-pk; docker unpause $N-pk; docker kill $N-pk; docker wait $N-pk; docker kill $N-pk; echo rc=$?", cleanup="docker rm -f $N-pk")
case("inspect of what is not there", "docker inspect $N-none; docker logs $N-none; docker stop $N-none; docker rm $N-none; docker exec $N-none true; docker start $N-none")
case("100 MB through attach", f"docker run --rm {A} sh -c 'yes 0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz | head -c 104857600' | shasum -a 256", timeout=300)
case("100 MB through logs", f"docker run --name $N-big {A} sh -c 'yes 0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz | head -c 104857600' > /dev/null; docker logs $N-big | shasum -a 256", timeout=600, cleanup="docker rm -f $N-big")
case("50 containers in parallel", f"for i in $(seq 1 50); do docker run -d --name $N-p$i {A} sleep 120 >/dev/null 2>&1 & done; wait; docker ps -q --filter name=$N-p | wc -l | tr -d ' '; docker rm -f $(docker ps -aq --filter name=$N-p) | wc -l | tr -d ' '", timeout=300)

# ---- networking, ports, volumes, compose
case("two containers by name on a network", f"docker network create $N-net >/dev/null; docker run -d --name $N-srv --network $N-net {A} sleep 60 >/dev/null; docker run --rm --network $N-net {A} sh -c 'ping -c1 -W2 '$N'-srv >/dev/null && echo reached; cat /etc/resolv.conf | grep nameserver'; docker run --rm {A} sh -c 'ping -c1 -W1 '$N'-srv 2>&1 | tail -1'; docker network rm $N-net 2>&1 | sed 's/[0-9a-f]\\{{64\\}}/ID/'", cleanup="docker rm -f $N-srv; docker network rm $N-net")
case("isolation across networks", f"docker network create $N-na >/dev/null; docker network create $N-nb >/dev/null; docker run -d --name $N-ia --network $N-na {A} sleep 60 >/dev/null; ip=$(docker inspect --format '{{{{range .NetworkSettings.Networks}}}}{{{{.IPAddress}}}}{{{{end}}}}' $N-ia); docker run --rm --network $N-nb {A} sh -c \"ping -c1 -W1 $ip >/dev/null 2>&1 && echo REACHED || echo isolated\"; docker run --rm --network $N-na {A} sh -c \"ping -c1 -W1 $ip >/dev/null 2>&1 && echo reached-on-its-own\"", cleanup="docker rm -f $N-ia; docker network rm $N-na $N-nb")
case("network connect and disconnect", f"docker network create $N-nc >/dev/null; docker run -d --name $N-c1 {A} sleep 60 >/dev/null; docker network connect $N-nc $N-c1; docker exec $N-c1 sh -c 'ip -o -4 addr | grep -c eth'; docker network disconnect $N-nc $N-c1; docker exec $N-c1 sh -c 'ip -o -4 addr | grep -c eth'; docker network disconnect $N-nc $N-c1; echo rc=$?", cleanup="docker rm -f $N-c1; docker network rm $N-nc")
case("-p reachable from the Mac", f"docker run -d --name $N-pub -p 18095:80 {A} sh -c 'mkdir /w; echo hello-from-container > /w/index.html; httpd -f -p 80 -h /w' >/dev/null; sleep 1; curl -s -m 5 http://127.0.0.1:18095/; docker port $N-pub; docker ps --filter name=$N-pub --format '{{{{.Ports}}}}'; docker run -d --name $N-pub2 -p 18095:80 {A} sleep 5 2>&1 | grep -o 'port is already allocated'", cleanup="docker rm -f $N-pub $N-pub2")
case("-p 127.0.0.1 and -P", f"docker run -d --name $N-lo -p 127.0.0.1:18096:80 --expose 81 -P {A} sh -c 'mkdir /w; echo lo > /w/index.html; httpd -f -p 80 -h /w' >/dev/null; sleep 1; curl -s -m 5 http://127.0.0.1:18096/; docker port $N-lo 80; docker port $N-lo | grep -c '^81/tcp'", cleanup="docker rm -f $N-lo")
case("a port held by a process on the Mac", f"(python3 -m http.server 18097 --bind 0.0.0.0 >/dev/null 2>&1 &) ; sleep 1; docker run -d --name $N-held -p 18097:80 {A} sleep 5 2>&1 | grep -o 'address already in use' | head -1; pkill -f 'http.server 18097'", cleanup="docker rm -f $N-held", note="")
case("--network host and none", f"docker run --rm --network none {A} sh -c 'ip -o link | wc -l'; docker run --rm --network host {A} sh -c 'ip link show docker0 >/dev/null 2>&1 && echo sees-the-vm-bridge'")
case("--network container:", f"docker run -d --name $N-ns {A} sh -c 'mkdir /w; echo shared > /w/index.html; httpd -f -p 80 -h /w' >/dev/null; sleep 1; docker run --rm --network container:$N-ns {A} wget -qO- -T3 http://127.0.0.1/", cleanup="docker rm -f $N-ns")
case("--dns and --add-host", f"docker run --rm --dns 1.1.1.1 --dns-search example.test --add-host foo:10.9.8.7 {A} sh -c 'grep -v \"^#\" /etc/resolv.conf | grep .; grep foo /etc/hosts'")
case("the outside by name", f"docker run --rm {A} sh -c 'nslookup -type=a example.com >/dev/null 2>&1 && echo resolves; wget -q -T5 -O /dev/null http://example.com && echo fetched'")
case("volumes", f"docker volume create --label a=b $N-v >/dev/null; docker volume inspect --format '{{{{.Driver}}}} {{{{.Scope}}}} {{{{.Labels}}}}' $N-v; docker volume ls -q --filter label=a=b; docker run -d --name $N-vu -v $N-v:/d {A} sleep 30 >/dev/null; docker volume rm $N-v 2>&1 | sed 's/\\[[0-9a-f]*\\]/[ID]/'; docker rm -f $N-vu >/dev/null; docker volume rm $N-v; docker volume rm $N-v 2>&1", cleanup="docker rm -f $N-vu; docker volume rm $N-v")
case("--mount and rm -v", f"docker run --name $N-mv --mount type=volume,source=$N-m,target=/m --mount type=tmpfs,target=/t {A} sh -c 'echo x > /m/f; grep -c \" /t tmpfs\" /proc/mounts'; docker rm -v $N-mv >/dev/null; docker volume ls -q --filter name=$N-m", cleanup="docker rm -f $N-mv; docker volume rm $N-m")
C = f"docker compose -f {here}/compose/diff.yaml"
case("compose up, ps, logs", f"{C} up -d --wait 2>&1 | sed 's/ *[0-9.]*s *$//' | sort; sleep 1; {C} ps --format '{{{{.Name}}}}|{{{{.Service}}}}|{{{{.State}}}}|{{{{.Image}}}}' | sort; {C} logs --no-color --no-log-prefix | sort", timeout=180)
case("compose events of down", f"({C} events > /tmp/$N-ce.$$ 2>/dev/null &) ; sleep 1; {C} down -v 2>&1 | sed 's/ *[0-9.]*s *$//' | sort; sleep 1; pkill -f 'compose -f .*diff.yaml events'; awk '{{print $3, $4}}' /tmp/$N-ce.$$ | grep container | sort | uniq -c | sed 's/^ *//'; rm -f /tmp/$N-ce.$$", timeout=180)

# ---- network inspect, field by field
def net_inspected(engine):
    sh(engine, "docker network create --label x=y $N-ni >/dev/null; docker run -d --name $N-nic --network $N-ni alpine:3 sleep 30")
    rc, out, _ = sh(engine, "docker network inspect $N-ni")
    sh(engine, "docker rm -f $N-nic; docker network rm $N-ni")
    return json.loads(out)[0] if rc == 0 else {}
if len(sys.argv) == 1 or "netinspect" in sys.argv[1:]:
    m, o = net_inspected("moby"), net_inspected("ours")
    skip = {"Id", "Created"}
    def shape(v, path=""):
        if isinstance(v, dict):
            for k, x in v.items():
                if path == "Containers": k = "<id>"
                if not path and k in skip: continue
                yield from shape(x, f"{path}.{k}" if path else k)
        elif isinstance(v, list):
            for x in v: yield from shape(x, path + "[]")
        else:
            volatile = any(w in path for w in ("EndpointID", "MacAddress", "IPv4Address", "Subnet", "Gateway"))
            yield path, "<varies>" if volatile else json.dumps(v)
    fm, fo = dict(shape(m)), dict(shape(o))
    differ = sorted(k for k in fm if k in fo and fm[k] != fo[k]); missing = sorted(k for k in fm if k not in fo); extra = sorted(k for k in fo if k not in fm)
    note = f"{len(fm)} fields in Moby's: {len(fm) - len(differ) - len(missing)} equal, {len(differ)} differ, {len(missing)} missing from ours, {len(extra)} only in ours"
    detail = " differ: " + "; ".join(f"{k}: moby={fm[k]} ours={fo[k]}" for k in differ[:10]) + " | missing: " + ", ".join(missing[:10]) + " | extra: " + ", ".join(extra[:10])
    rows.append(("network inspect field by field", 0, 0, "same" if not differ and not missing and not extra else "DIFF", note, detail))
    print(f"{'network inspect field by field':34} {note}\n   {detail}", flush=True)

# ---- the raw bytes of logs over the API (Docker's stdcopy framing), for a container that interleaves its streams
def raw_logs(engine):
    sh(engine, f"docker run --name $N-raw {A} sh -c 'for i in 1 2 3; do echo out$i; echo err$i >&2; done'")
    sock = HOSTS[engine].replace("unix://", "")
    rc, out, _ = sh(engine, f"curl -s --unix-socket {sock} 'http://d/v1.44/containers/{N}-raw/logs?stdout=1&stderr=1'", binary=True)
    sh(engine, "docker rm -f $N-raw")
    return out
if len(sys.argv) == 1 or "raw" in sys.argv[1:]:
    m, o = raw_logs("moby"), raw_logs("ours")
    def frames(b):
        out = []
        while len(b) >= 8:
            size = int.from_bytes(b[4:8], "big"); out.append((b[0], b[8:8 + size])); b = b[8 + size:]
        return out
    per_stream = lambda fs, s: b"".join(d for k, d in fs if k == s)
    same_bytes, fm, fo = m == o, frames(m), frames(o)
    same_streams = all(per_stream(fm, s) == per_stream(fo, s) for s in (1, 2))
    verdict = "same" if same_bytes else ("same per stream" if same_streams else "DIFF")
    rows.append(("logs: stdcopy bytes", 0, 0, verdict, f"{len(m)} bytes in {len(fm)} frames (moby), {len(o)} in {len(fo)} (ours); the order BETWEEN the two streams is the kernel's on both", ""))
    print(f"{'logs: stdcopy bytes':34} {verdict}: moby {len(m)} bytes/{len(fm)} frames, ours {len(o)} bytes/{len(fo)} frames", flush=True)

# ---- inspect, field by field
IGNORED = {  # fields that legitimately differ: ids, times, paths of the engine's own, driver names, the network's addresses
    "Id", "Created", "Image", "ResolvConfPath", "HostnamePath", "HostsPath", "LogPath", "Driver", "GraphDriver", "State.Pid",
    "State.StartedAt", "State.FinishedAt", "Config.Hostname", "NetworkSettings", "HostConfig.Runtime", "HostConfig.LogConfig",
    "HostConfig.CgroupnsMode", "AppArmorProfile", "Name", "ImageManifestDescriptor", "Storage",
}
def flat(value, prefix=""):
    if isinstance(value, dict):
        for k, v in value.items():
            path = f"{prefix}.{k}" if prefix else k
            if path in IGNORED: continue
            yield from flat(v, path)
    else:
        yield prefix, json.dumps(value, sort_keys=True)
def inspected(engine):
    sh(engine, f"docker run -d --name $N-in -e A=1 -w /tmp --label x=y --memory 64m --restart on-failure:3 -v $N-vol:/data {A} sleep 60")
    rc, out, _ = sh(engine, "docker inspect $N-in")
    sh(engine, "docker rm -f $N-in; docker volume rm $N-vol")
    return dict(flat(json.loads(out)[0])) if rc == 0 else {}
if len(sys.argv) == 1 or "inspect" in sys.argv[1:]:
    m, o = inspected("moby"), inspected("ours")
    empty = {"null", "[]", "{}", '""', "0", "false"}
    equal = [k for k in m if k in o and m[k] == o[k]]
    alike = [k for k in m if k in o and m[k] != o[k] and m[k] in empty and o[k] in empty]
    differ = sorted(k for k in m if k in o and m[k] != o[k] and k not in alike)
    missing = sorted(k for k in m if k not in o and m[k] not in empty)
    extra = sorted(k for k in o if k not in m)
    note = f"{len(m)} fields in Moby's: {len(equal)} equal, {len(alike)} differ only as empty values (null vs [] vs \"\"), {len(differ)} differ, {len(missing)} with a value missing from ours, {len(extra)} only in ours"
    detail = " differ: " + "; ".join(f"{k}: moby={m[k][:40]} ours={o[k][:40]}" for k in differ[:14]) + " | missing: " + ", ".join(missing[:14])
    rows.append(("inspect field by field", 0, 0, "same" if not differ and not missing else "DIFF", note, detail))
    print(f"{'inspect field by field':34} {note}\n   {detail}", flush=True)

with open(f"{here}/out/differential.tsv", "w") as f:
    for row in rows:
        f.write("\t".join(str(c) for c in row) + "\n")
print(f"\n{sum(1 for r in rows if r[3].startswith('same'))} of {len(rows)} cases the same")
