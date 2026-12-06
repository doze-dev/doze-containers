#!/usr/bin/env python3
"""soak.py [MINUTES]: load, and the daemon killed under it.
  1. 500 `docker run --rm alpine true` in a row.
  2. For MINUTES (default 10): 20 `docker run --rm` at a time, a published nginx hit all the while, and the daemon
     killed with SIGKILL at random moments (30 times in all), started again by the next client call, with the VM
     kept. After every kill: `docker ps -a` must answer, the published port must serve again, and nothing may be
     left over from a run that was cut short that a later `docker rm -f` cannot remove.
  Watched throughout: the daemon's RSS, the helper's footprint, the daemon's open descriptors, the data
  directory's size, the event log's size.
At the end: no container of the soak anywhere (state or agent), no listener on the port, and the agent holds
nothing the engine does not know (`dzc-test engine status` running = 0)."""
import json, os, random, socket, subprocess, sys, threading, time
here = os.path.dirname(os.path.abspath(__file__))
env = dict(os.environ)
for line in subprocess.run(["bash", "-c", f"source {here}/env.sh && env"], capture_output=True, text=True).stdout.splitlines():
    k, _, v = line.partition("=")
    if k.startswith("DOZE_") or k == "DZC": env[k] = v
env["DOCKER_HOST"] = env["DOZE_DOCKER_HOST"]
MINUTES = float(sys.argv[1]) if len(sys.argv) > 1 else 10
# The machine is shared: at most this many runs at once (the coordinators' rule is 1x the cores in all), and
# KILLS=0 for a soak that only measures.
AT_ONCE = int(os.environ.get("AT_ONCE", "12")); KILLS = int(os.environ.get("KILLS", "30"))
env_daemon = os.environ.get("SOAK_DAEMON_ARGS", "--idle-exit-secs never")
A = "public.ecr.aws/docker/library/alpine:3.20"; PORT = 18090; N = "doze-engine-soak"
def sh(*a, timeout=120):
    try: return subprocess.run(a, capture_output=True, text=True, env=env, timeout=timeout)
    except subprocess.TimeoutExpired: return subprocess.CompletedProcess(a, 124, "", "timeout")
def daemon_up(): return sh(env["DZC"], "engine", "status").returncode == 0
def pid(): 
    out = subprocess.run(["pgrep", "-f", "doze-containers[d] .*--run " + env["DOZE_CONTAINERS_RUN"] + "( |$)"], capture_output=True, text=True).stdout.split()
    return int(out[0]) if out else None
def watch():
    p = pid(); rss = fds = 0
    if p:
        rss = int(subprocess.run(["ps", "-o", "rss=", "-p", str(p)], capture_output=True, text=True).stdout or 0) / 1024
        fds = len(subprocess.run(["lsof", "-p", str(p)], capture_output=True, text=True).stdout.splitlines())
    try:
        s = socket.socket(socket.AF_UNIX); s.connect(env["DOZE_CONTAINERS_RUN"] + "/vmm.sock"); s.sendall(b'{"op":"status"}\n'); fp = json.loads(s.makefile().readline())["footprint_bytes"] / 1048576
    except Exception: fp = 0
    du = int(subprocess.run(["du", "-sk", env["DOZE_CONTAINERS_DATA"] + "/state", env["DOZE_CONTAINERS_DATA"] + "/logs"], capture_output=True, text=True).stdout.split()[0])
    ev = os.path.getsize(env["DOZE_CONTAINERS_DATA"] + "/state/events.log") / 1024
    return f"daemon RSS {rss:.1f} MB, fds {fds}, VM footprint {fp:.0f} MB, state {du} kB, events.log {ev:.0f} kB"
def hit():
    try:
        s = socket.create_connection(("127.0.0.1", PORT), timeout=5); s.sendall(b"GET / HTTP/1.0\r\n\r\n"); ok = s.recv(1) == b"H"; s.close(); return ok
    except Exception: return False
env["DOZE_CONTAINERS_DAEMON_ARGS"] = env_daemon
subprocess.run(["pkill", "-f", "doze-containers[d] .*--run " + env["DOZE_CONTAINERS_RUN"] + "( |$)"]); time.sleep(1)
daemon_up(); sh("docker", "rm", "-f", N)
for c in sh("docker", "ps", "-aq", "--filter", "label=doze.soak=1").stdout.split(): sh("docker", "rm", "-f", c)
print("start:", watch(), flush=True)
t = time.time(); failed = 0
for i in range(500):
    failed += sh("docker", "run", "--rm", "--label", "doze.soak=1", A, "true").returncode != 0
print(f"1. 500 runs in a row: {failed} failed, {time.time() - t:.0f} s ({(time.time() - t) * 2:.0f} ms each)   |", watch(), flush=True)
assert sh("docker", "run", "-d", "--name", N, "--restart", "always", "-p", f"127.0.0.1:{PORT}:80", "public.ecr.aws/docker/library/nginx:alpine").returncode == 0
time.sleep(2)
stop = time.time() + MINUTES * 60; counts = {"runs": 0, "run_failed": 0, "hits": 0, "hit_failed": 0, "kills": 0, "recover_failed": 0}
lock = threading.Lock(); killing = threading.Event(); durations = []
def runner():
    while time.time() < stop:
        t0 = time.perf_counter(); r = sh("docker", "run", "--rm", "--label", "doze.soak=1", A, "sh", "-c", "echo x; sleep 0.2"); took = time.perf_counter() - t0
        with lock:
            counts["runs"] += 1
            durations.append(took)
            if r.returncode != 0 and not killing.is_set(): counts["run_failed"] += 1
def hitter():
    while time.time() < stop:
        ok = hit()
        with lock:
            counts["hits"] += 1
            if not ok and not killing.is_set(): counts["hit_failed"] += 1
        time.sleep(0.05)
threads = [threading.Thread(target=runner) for _ in range(AT_ONCE)] + [threading.Thread(target=hitter)]
timeline = []
def sampler():
    while time.time() < stop:
        time.sleep(15)
        try:
            s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect(env["DOZE_CONTAINERS_RUN"] + "/vmm.sock"); s.sendall(b'{"op":"status"}\n'); timeline.append(json.loads(s.makefile().readline())["footprint_bytes"] >> 20)
        except Exception: timeline.append(-1)
threads.append(threading.Thread(target=sampler))
for th in threads: th.start()
kills = sorted(random.uniform(5, MINUTES * 60 - 15) for _ in range(KILLS))
for at in kills:
    time.sleep(max(0, stop - MINUTES * 60 + at - time.time()))
    killing.set(); p = pid()
    if p: os.kill(p, 9)
    time.sleep(0.2); up = daemon_up()                      # the next client call starts it again; it finds the VM
    ok = up and sh("docker", "ps", "-a", "-q").returncode == 0
    served = False
    for _ in range(100):
        if hit(): served = True; break
        time.sleep(0.1)
    time.sleep(1.5); killing.clear()
    with lock:
        counts["kills"] += 1
        if not (ok and served): counts["recover_failed"] += 1; print("   kill", counts["kills"], "did not recover: daemon", up, "ps", ok, "port", served, flush=True)
    if counts["kills"] % 10 == 0: print(f"   after {counts['kills']} kills:", watch(), counts, flush=True)
for th in threads: th.join()
print("2.", counts, "|", watch(), flush=True)
ds = sorted(durations); print(f"   docker run --rm (sleep 0.2): {len(ds) / (MINUTES * 60):.1f} per second; median {ds[len(ds)//2]*1000:.0f} ms, 95th {ds[int(len(ds)*0.95)]*1000:.0f} ms" if ds else "   no runs")
print("   VM footprint every 15 s (MB):", " ".join(str(v) for v in timeline), flush=True)
with lock: pass
# what is left
time.sleep(3); sh("docker", "rm", "-f", N)
left = sh("docker", "ps", "-aq", "--filter", "label=doze.soak=1").stdout.split()
for c in left: sh("docker", "rm", "-f", c)
after = sh("docker", "ps", "-aq", "--filter", "label=doze.soak=1").stdout.split()
status = json.loads(sh(env["DZC"], "engine", "status").stdout)["engine"]
listening = hit()
print(f"3. containers left by cut-short runs: {len(left)} (removed: {len(left) - len(after)}); running by the engine's count now: {status['running']}; port still answers: {listening}")
print("end:", watch())
ok = failed == 0 and counts["recover_failed"] == 0 and not after and status["running"] == 0 and not listening
print("SOAK:", "ok" if ok else "PROBLEMS")
subprocess.run(["pkill", "-f", "doze-containers[d] .*--run " + env["DOZE_CONTAINERS_RUN"] + "( |$)"])
