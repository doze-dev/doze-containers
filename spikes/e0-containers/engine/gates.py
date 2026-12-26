#!/usr/bin/env python3
"""gates.py [--long]: the engine's own limits for wake time and memory, measured, with the numbers. Prints pass/fail per gate.

What is timed, exactly:
  cold wake   `dzc-test run --rm ALPINE echo hi` from the moment dzc-test is executed to its exit, with the daemon running and
              the VM stopped (`dzc-test engine stop` just before). So: the helper's start, the framework's VM start, the
              kernel's boot, the agent's `ready`, set-clock, list, prepare (one layer mounted), start, the output
              carried back, the exit, the removal. Also reported with no daemon running either.
  warm        the same command with the VM up.
  idle        the same after the VM has sat with nothing running for 30 s (and 5 min with --long).
Memory is `footprint` for the helper and for the process that holds the guest's memory, and `ps` RSS for the daemon.
"""
import json, os, re, socket, statistics, subprocess, sys, time

here = os.path.dirname(os.path.abspath(__file__))
env = dict(os.environ)
for line in subprocess.run(["bash", "-c", f"source {here}/env.sh && env"], capture_output=True, text=True).stdout.splitlines():
    k, _, v = line.partition("=")
    if k.startswith("DOZE_") or k == "DZC":
        env[k] = v
DZC, RUN = env["DZC"], env["DOZE_CONTAINERS_RUN"]
ALPINE = "public.ecr.aws/docker/library/alpine:3.20"
PG = "public.ecr.aws/docker/library/postgres:16"
LONG = "--long" in sys.argv
results = []
print("uptime at the start:", subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)

def dzc(*args, check=True, daemon_args="--idle-exit-secs never"):
    e = dict(env, DOZE_CONTAINERS_DAEMON_ARGS=daemon_args)
    p = subprocess.run([DZC, *args], capture_output=True, text=True, env=e)
    if check and p.returncode != 0:
        raise SystemExit(f"dzc {' '.join(args)}: {p.stderr}")
    return p

# Each cold run starts and stops a VM, which creates and removes a network interface on the Mac (the VM's NAT
# device): at most one VM start per 10 s, so that the Mac's network configuration is not churned.
last_start = [0.0]
def spaced():
    wait = 10 - (time.time() - last_start[0])
    if wait > 0: time.sleep(wait)
    last_start[0] = time.time()

def timed(*args, **kw):
    t = time.perf_counter()
    p = dzc(*args, **kw)
    ms = (time.perf_counter() - t) * 1000
    assert p.stdout.strip() == "hi", (p.stdout, p.stderr)
    return ms

def pids(pattern):
    return [int(p) for p in subprocess.run(["pgrep", "-f", pattern], capture_output=True, text=True).stdout.split()]

def kill_daemon():
    # Ours only: other sessions on this Mac run daemons and helpers of their own, with other run directories.
    subprocess.run(["pkill", "-f", f"doze-containerd.*--run {RUN}( |$)"])
    for _ in range(200):
        if not pids(f"doze-containerd.*--run {RUN}( |$)"): return
        time.sleep(0.01)

def admin(request):
    s = socket.socket(socket.AF_UNIX); s.connect(RUN + "/vmm.sock"); s.sendall(json.dumps(request).encode() + b"\n")
    return json.loads(s.makefile().readline())

def footprint_mb(*pids_):
    """What `footprint` says for each process, added up (one run per process: with several, it also prints a total)."""
    total = 0.0
    for pid in pids_:
        out = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout
        found = re.search(r"Footprint: ([\d.]+) (KB|MB|GB)", out)
        if found:
            total += float(found.group(1)) * {"KB": 1 / 1024, "MB": 1, "GB": 1024}[found.group(2)]
    return total

def vm_footprint():
    status = admin({"op": "status"})
    return footprint_mb(status["pid"], status["vm_pid"]), status["footprint_bytes"] / 1048576

def daemon_rss_mb():
    pid = pids(f"doze-containerd.*--run {RUN}( |$)")[0]
    return int(subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout) / 1024

def gate(name, ok, detail):
    results.append((name, ok, detail)); print(f"{'pass' if ok else 'FAIL':5} {name}: {detail}", flush=True)

def stats(ms):
    return f"median {statistics.median(ms):.0f} ms, worst {max(ms):.0f} ms, best {min(ms):.0f} ms ({len(ms)} runs)"

def http(path, method="GET"):
    s = socket.socket(socket.AF_UNIX); s.connect(RUN + "/docker.sock")
    t = time.perf_counter()
    s.sendall(f"{method} {path} HTTP/1.1\r\nHost: d\r\nConnection: close\r\n\r\n".encode())
    data = b""
    while chunk := s.recv(65536): data += chunk
    return (time.perf_counter() - t) * 1000, data

# ---- idle: nothing of ours runs
dzc("pull", ALPINE); dzc("pull", PG)
dzc("engine", "stop"); kill_daemon()
ours = pids(f"doze-containerd.*--run {RUN}( |$)") + pids(f"doze-vmm --run {RUN}( |$)")
gate("zero processes when idle", not ours, f"{len(ours)} processes of ours with the VM stopped and the daemon gone")

# ---- cold, with no daemon either (the daemon is started by dzc-test, as launchd would start it)
cold_all = []
for _ in range(10):
    dzc("engine", "stop"); kill_daemon(); spaced()
    cold_all.append(timed("run", "--rm", ALPINE, "echo", "hi"))
print("      cold, no daemon and no VM -> output:", stats(cold_all), flush=True)

# ---- cold wake: daemon running, VM stopped
cold = []
for _ in range(10):
    dzc("engine", "stop"); spaced()
    cold.append(timed("run", "--rm", ALPINE, "echo", "hi"))
# D20 (UX section 8): the cold wake is the platform's cost and is not gated as a number. The gate is "not slower
# than the previous build": the last run's median is kept in out/, and this run may not be more than 20% over it
# (the spread between two runs of the same build on this shared machine is that large).
previous_path = here + "/out/gates-previous.json"
previous = json.load(open(previous_path)) if os.path.exists(previous_path) else {}
median = statistics.median(cold)
print("      cold wake (a measurement): VM stopped -> `echo hi` printed and exited: " + stats(cold), flush=True)
was = previous.get("cold_median_ms")
gate("cold wake not slower than the previous build", was is None or median <= was * 1.2, f"median {median:.0f} ms now, {was if was is None else round(was)} ms in the previous run")
json.dump({"cold_median_ms": median, "at": time.strftime("%Y-%m-%d %H:%M")}, open(previous_path, "w"))
# where a cold start's time goes: the daemon logs the stages of each wake (the last ten are these runs')
stages = {}
for line in open(os.environ.get("DOZE_CONTAINERS_LOG", os.environ["DOZE_CONTAINERS_RUN"] + "/daemon.log")).read().splitlines()[-200:]:
    if line.startswith("cold start stages:"):
        for part in line.split(":", 1)[1].split(";"):
            name, _, ms = part.strip().rpartition(" ms")[0].rpartition(" ")
            if name: stages.setdefault(name, []).append(float(ms))
known = 0.0
for name, values in stages.items():
    values = values[-10:]; known += statistics.median(values)
    print(f"        {name:36} median {statistics.median(values):6.1f} ms  worst {max(values):6.1f} ms", flush=True)
print(f"        {'the rest (dzc-test, create, attach, first output, exit, removal)':36} about {statistics.median(cold) - known:.0f} ms of the median", flush=True)

# ---- warm
warm = [timed("run", "--rm", ALPINE, "echo", "hi") for _ in range(10)]
print("      warm VM -> output:", stats(warm), flush=True)

# ---- answered without waking the VM
dzc("create", "--name", "doze-engine-gate", ALPINE, "true", check=False)
dzc("engine", "stop")
for path in ["/_ping", "/v1.54/containers/json?all=1", "/v1.54/containers/doze-engine-gate/json", "/v1.54/images/json", "/v1.54/version"]:
    ms = [http(path)[0] for _ in range(100)]
    asleep = '"vm": "asleep"' in dzc("engine", "status").stdout
    gate(f"{path} without waking the VM", asleep and statistics.median(ms) < 10, f"median {statistics.median(ms):.2f} ms, worst {max(ms):.2f} ms over 100; VM still asleep: {asleep}")
dzc("rm", "doze-engine-gate", check=False)

# ---- memory
dzc("engine", "wake"); time.sleep(3)
tool, own = vm_footprint()
gate("warm VM footprint at most 300 MB", tool <= 300, f"`footprint` of the helper and the VM's process: {tool:.0f} MB (the helper's own report: {own:.0f} MB), nothing running, 3 s after boot")
rss = daemon_rss_mb()
gate("daemon resident at most 20 MB", rss <= 20, f"ps RSS {rss:.1f} MB with the VM awake")
dzc("run", "-d", "--name", "doze-engine-gate-pg", "-e", "POSTGRES_PASSWORD=x", PG); time.sleep(8)
tool, _ = vm_footprint()
gate("one postgres under 300 MB", tool <= 300, f"VM footprint {tool:.0f} MB with postgres:16 running (8 s after start); daemon RSS {daemon_rss_mb():.1f} MB")
dzc("rm", "-f", "doze-engine-gate-pg")
removed, _ = vm_footprint()
time.sleep(25)  # the engine's idle reclaim: 10 s of nothing running, then the balloon until the footprint settles
tool, _ = vm_footprint()
status = json.loads(dzc("engine", "status").stdout)["engine"]
last = status.get("last_reclaim") or {}
gate("idle-warm under 150 MB after the reclaim", tool <= 150, f"{removed:.0f} MB when postgres was removed, {tool:.0f} MB 25 s later; the engine's last reclaim: {last.get('before_bytes', 0) >> 20} -> {last.get('after_bytes', 0) >> 20} MB in {last.get('took_ms', 0)} ms")
# ---- the macOS idle penalty
for secs in [30] + ([300] if LONG else []):
    dzc("engine", "stop"); dzc("engine", "wake"); time.sleep(secs)
    first = timed("run", "--rm", ALPINE, "echo", "hi"); second = timed("run", "--rm", ALPINE, "echo", "hi")
    print(f"      after the VM sat idle for {secs} s: first run {first:.0f} ms, the next {second:.0f} ms", flush=True)

dzc("engine", "stop"); kill_daemon()
print("uptime at the end:", subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
failed = [n for n, ok, _ in results if not ok]
print("\nGATES:", "all pass" if not failed else "FAILED: " + "; ".join(failed))
