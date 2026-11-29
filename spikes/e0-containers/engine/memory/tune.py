#!/usr/bin/env python3
"""memory/tune.py [SIZES_MB...]: the reclaim tuned from measurements (memory/REPORT.md, "Tuning").
For each guest size: a fresh VM's footprint; then, after a postgres with a 300,000-row table has run and been
removed, each way of reclaiming in turn (the balloon to a floor and held for H seconds; compaction first; two
inflates), with the footprint after, how long until the footprint stopped falling, and the CPU time the VM's
process spent. The engine's own idle reclaim is off for this (`--reclaim-idle-secs never`). Runs at nice 10."""
import json, os, re, socket, subprocess, sys, time
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
env = dict(os.environ)
for line in subprocess.run(["bash", "-c", f"source {here}/env.sh && env"], capture_output=True, text=True).stdout.splitlines():
    k, _, v = line.partition("=")
    if k.startswith("DOZE_") or k == "DZC": env[k] = v
env["DOCKER_HOST"] = env["DOZE_DOCKER_HOST"]
A, PG = "public.ecr.aws/docker/library/alpine:3.20", "public.ecr.aws/docker/library/postgres:16"
def sh(*a, timeout=180):
    try: return subprocess.run(a, capture_output=True, text=True, env=env, timeout=timeout)
    except subprocess.TimeoutExpired: return subprocess.CompletedProcess(a, 124, "", "timeout")
def admin(req):
    s = socket.socket(socket.AF_UNIX); s.settimeout(10); s.connect(env["DOZE_CONTAINERS_RUN"] + "/vmm.sock"); s.sendall(json.dumps(req).encode() + b"\n"); return json.loads(s.makefile().readline())
def fp(): return admin({"op": "status"})["footprint_bytes"] >> 20
def cpu():
    out = subprocess.run(["ps", "-o", "time=", "-p", str(admin({"op": "status"})["vm_pid"])], capture_output=True, text=True).stdout.strip()
    m, _, s = out.rpartition(":"); return float(s or 0) + 60 * float(m.split(":")[-1] or 0) + (3600 * float(m.split(":")[0]) if m.count(":") else 0)
def guest(extra=""):
    return sh("docker", "run", "--rm", "--privileged", A, "sh", "-c", extra + "awk '/^(MemFree|Cached|Slab|PageTables|KernelStack|Percpu):/ {printf \"%s%d \", $1, $2/1024}' /proc/meminfo").stdout.strip()
def daemon(size):
    subprocess.run(["pkill", "-f", "doze-containers[d]"]); time.sleep(1); subprocess.run(["pkill", "-f", "doze-vm[m]"]); time.sleep(1)
    env["DOZE_CONTAINERS_DAEMON_ARGS"] = f"--idle-exit-secs never --reclaim-idle-secs never --memory {size}"
    sh(env["DZC"], "engine", "wake"); time.sleep(3)
def grow():
    sh("docker", "run", "-d", "--name", "doze-engine-tune", "-e", "POSTGRES_PASSWORD=x", PG); time.sleep(6)
    sh("docker", "exec", "doze-engine-tune", "psql", "-U", "postgres", "-c", "create table t as select g, md5(g::text) m from generate_series(1,300000) g; select count(*) from t")
    top = fp(); sh("docker", "rm", "-f", "-v", "doze-engine-tune"); time.sleep(1); return top
def reclaim(size, floor, hold, compact=False, twice=False):
    if compact: guest("sync; echo 3 > /proc/sys/vm/drop_caches; echo 1 > /proc/sys/vm/compact_memory; ")
    before, c0, t0 = fp(), cpu(), time.time()
    for _ in range(2 if twice else 1):
        admin({"op": "balloon", "target_mb": floor}); time.sleep(hold); admin({"op": "balloon", "target_mb": size}); time.sleep(0.5)
    last, steady = fp(), 0
    while steady < 3 and time.time() - t0 < hold * 2 + 20:
        time.sleep(0.5); now = fp(); steady = steady + 1 if abs(now - last) <= 1 else 0; last = now
    return before, last, time.time() - t0 - 1.5, cpu() - c0
print("uptime:", subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
for size in [int(s) for s in sys.argv[1:]] or [2048, 4096, 8192]:
    daemon(size)
    print(f"\n== guest {size} MB: fresh VM {fp()} MB | {guest()}", flush=True)
    for label, kw in [("floor 128, hold 1 s", dict(floor=128, hold=1)), ("floor 128, hold 3 s", dict(floor=128, hold=3)),
                      ("floor 128, hold 6 s", dict(floor=128, hold=6)), ("floor 256, hold 3 s", dict(floor=256, hold=3)),
                      ("compaction, then floor 128 hold 3 s", dict(floor=128, hold=3, compact=True)), ("two inflates, floor 128 hold 3 s", dict(floor=128, hold=3, twice=True))]:
        top = grow(); before, after, took, used = reclaim(size, **kw)
        print(f"   {label:38} postgres {top} MB, removed {before} MB -> {after} MB; {took:.1f} s; VM CPU {used:.2f} s | {guest()}", flush=True)
    t = time.perf_counter(); sh("docker", "run", "--rm", A, "true"); print(f"   next `docker run --rm alpine true`: {(time.perf_counter() - t) * 1000:.0f} ms", flush=True)
subprocess.run(["pkill", "-f", "doze-containers[d]"])
print("uptime:", subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip())
