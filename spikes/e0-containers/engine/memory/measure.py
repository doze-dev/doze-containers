#!/usr/bin/env python3
"""memory/measure.py: where a warm VM's memory is, and what gives it back to macOS (memory/REPORT.md).
Needs the kernel of memory/memory.config in out/assets/Image (the balloon driver) and the helper's `balloon` op."""
import json, os, socket, subprocess, time
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
env = dict(os.environ)
for line in subprocess.run(["bash", "-c", f"source {here}/env.sh && env"], capture_output=True, text=True).stdout.splitlines():
    k, _, v = line.partition("=")
    if k.startswith("DOZE_") or k == "DZC": env[k] = v
env["DOCKER_HOST"] = env["DOZE_DOCKER_HOST"]; env["DOZE_CONTAINERS_DAEMON_ARGS"] = "--idle-exit-secs never"
A, PG = "public.ecr.aws/docker/library/alpine:3.20", "public.ecr.aws/docker/library/postgres:16"
def sh(*a): return subprocess.run(a, capture_output=True, text=True, env=env)
def admin(req):
    s = socket.socket(socket.AF_UNIX); s.connect(env["DOZE_CONTAINERS_RUN"] + "/vmm.sock"); s.sendall(json.dumps(req).encode() + b"\n"); return json.loads(s.makefile().readline())
def fp(): return admin({"op": "status"})["footprint_bytes"] >> 20
def guest():
    out = sh("docker", "run", "--rm", "--privileged", A, "sh", "-c", "awk '/^(MemTotal|MemFree|Cached|Slab):/ {printf \"%s%d \", $1, $2/1024}' /proc/meminfo").stdout
    return out.strip()
def timed(*a):
    t = time.perf_counter(); r = sh(*a); return (time.perf_counter() - t) * 1000, r
def alloc64(): return timed("docker", "run", "--rm", A, "sh", "-c", "dd if=/dev/zero of=/dev/shm/x bs=1M count=64 2>&1 | tail -1")
def fresh():
    sh(env["DZC"], "engine", "stop"); sh(env["DZC"], "engine", "wake"); time.sleep(3)
def postgres_then_gone():
    sh("docker", "run", "-d", "--name", "doze-engine-mem", "-e", "POSTGRES_PASSWORD=x", PG); time.sleep(6)
    running = fp(); sh("docker", "rm", "-f", "-v", "doze-engine-mem"); time.sleep(1); return running
def settle(target_mb, limit=30):
    admin({"op": "balloon", "target_mb": target_mb}); t = time.time(); last = fp(); steady = 0
    while time.time() - t < limit and steady < 4:
        time.sleep(0.5); now = fp(); steady = steady + 1 if abs(now - last) <= 2 else 0; last = now
    return last, time.time() - t - 2
print("uptime:", subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip())
fresh(); print(f"fresh VM, nothing running: footprint {fp()} MB | guest {guest()}")
ms, _ = alloc64(); ms2, _ = alloc64(); print(f"   baseline: first 64 MB allocation in a container {ms:.0f} ms, the next {ms2:.0f} ms; `echo hi` {timed('docker', 'run', '--rm', A, 'echo', 'hi')[0]:.0f} ms")
fresh(); running = postgres_then_gone(); print(f"postgres ran ({running} MB) and was removed: footprint {fp()} MB | guest {guest()}")
low, secs = settle(256); print(f"balloon target 256 MB: footprint {low} MB after about {secs:.1f} s | guest {guest()}")
back, secs = settle(2048, limit=6); print(f"balloon back to 2048 MB: footprint {back} MB | guest {guest()}")
ms, _ = alloc64(); ms2, _ = alloc64(); print(f"   after the balloon cycle: first 64 MB allocation {ms:.0f} ms, the next {ms2:.0f} ms; `echo hi` {timed('docker', 'run', '--rm', A, 'echo', 'hi')[0]:.0f} ms; footprint now {fp()} MB")
running = postgres_then_gone(); low, secs = settle(256); print(f"again after another postgres ({running} MB): balloon to 256 gives {low} MB in {secs:.1f} s")
ms, r = timed("docker", "run", "-d", "--name", "doze-engine-mem", "-e", "POSTGRES_PASSWORD=x", PG); time.sleep(6)
ok = sh("docker", "exec", "doze-engine-mem", "psql", "-U", "postgres", "-tc", "select 42").stdout.strip()
print(f"   postgres started WITH the balloon still at 256 MB: start {ms:.0f} ms, answers {ok!r}, footprint {fp()} MB | guest {guest()}")
sh("docker", "rm", "-f", "-v", "doze-engine-mem"); admin({"op": "balloon", "target_mb": 2048})
fresh(); sh("docker", "run", "-d", "--name", "doze-engine-mem", "-e", "POSTGRES_PASSWORD=x", PG); time.sleep(6); before = fp()
low, secs = settle(512); print(f"postgres RUNNING ({before} MB), balloon to 512 MB: footprint {low} MB in {secs:.1f} s; still answers {sh('docker', 'exec', 'doze-engine-mem', 'psql', '-U', 'postgres', '-tc', 'select 42').stdout.strip()!r}")
sh("docker", "rm", "-f", "-v", "doze-engine-mem"); admin({"op": "balloon", "target_mb": 2048})
print("uptime:", subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip())
