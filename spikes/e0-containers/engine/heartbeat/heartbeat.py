"""heartbeat.py [CONFIG...]: does a host-to-guest heartbeat remove the start penalty after 10-20 s of idle, and
what does it cost while idle?

CONFIG is OP@MS (OP: stream, connect, none), e.g. none@0 stream@1000 stream@2000. For each: the helper is told the
heartbeat (admin op `heartbeat`), then `docker run --rm alpine true` is timed warm (x5), after 12 s idle (x8) and,
with LONG=1, after 60 s idle (x3); then 120 s with nothing: CPU seconds of the helper and of the VM process, and
top's power column for the VM process. Run with env.sh sourced; the daemon's args come from
DOZE_CONTAINERS_DAEMON_ARGS (use --reclaim-idle-secs never to see the heartbeat alone). Load: one run at a time.
"""
import json, os, socket, statistics, subprocess, sys, time

env = os.environ
RUN = env["DOZE_CONTAINERS_RUN"]
IMG = "public.ecr.aws/docker/library/alpine:3.20"
LONG = env.get("LONG") == "1"


def admin(req):
    s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect(RUN + "/vmm.sock")
    s.sendall((json.dumps(req) + "\n").encode()); data = b""
    while not data.endswith(b"\n"):
        chunk = s.recv(4096)
        if not chunk: break
        data += chunk
    s.close(); return json.loads(data or b"{}")


def run():
    t = time.perf_counter()
    r = subprocess.run(["docker", "run", "--rm", IMG, "true"], capture_output=True, timeout=120)
    ms = (time.perf_counter() - t) * 1000
    return ms if r.returncode == 0 else float("nan")


def cpu_s(pid):
    out = subprocess.run(["ps", "-o", "cputime=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    if not out: return 0.0
    parts = out.replace("-", ":").split(":"); secs = 0.0
    for p in parts: secs = secs * 60 + float(p)
    return secs


def power(pid):
    out = subprocess.run(["top", "-l", "2", "-s", "30", "-pid", str(pid), "-stats", "pid,power"], capture_output=True, text=True).stdout
    vals = [l.split()[1] for l in out.splitlines() if l.strip().startswith(str(pid))]
    return vals[-1] if vals else "?"


def med(xs): return f"{statistics.median(xs):.0f}" if xs else "-"


subprocess.run([env["DZC"], "engine", "wake"], capture_output=True)
print(subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
for config in sys.argv[1:] or ["none@0", "stream@2000"]:
    op, ms = config.split("@")
    admin({"op": "heartbeat", "every_ms": int(ms), "request": op})
    warm = [run() for _ in range(5)]
    idle12 = []
    for _ in range(8):
        time.sleep(12); idle12.append(run())
    idle60 = []
    if LONG:
        for _ in range(3):
            time.sleep(60); idle60.append(run())
    st = admin({"op": "status"}); helper, vm = st.get("pid", 0), st.get("vm_pid", 0)
    c0 = (cpu_s(helper), cpu_s(vm)); t0 = time.time()
    pw = power(vm)                                   # 30 s of the 120
    time.sleep(max(0, 120 - (time.time() - t0)))
    c1 = (cpu_s(helper), cpu_s(vm)); el = time.time() - t0
    print(f"{config:14} warm {med(warm)} ms | after 12 s {med(idle12)} ms (all {[int(x) for x in idle12]})"
          + (f" | after 60 s {med(idle60)} ms {[int(x) for x in idle60]}" if LONG else "")
          + f" | idle 120 s: helper {100*(c1[0]-c0[0])/el:.2f}% CPU, VM {100*(c1[1]-c0[1])/el:.2f}% CPU, VM power {pw}", flush=True)
print(subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
