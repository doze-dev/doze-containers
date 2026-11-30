"""bench.py LABEL SOCK [--warm N] [--idle N] [--gap S] [--cmd 'docker args']: `docker run --rm alpine true` timed
warm (back to back, after 2 untimed) and after GAP seconds with nothing of ours running, against the Docker socket SOCK.

Each run is appended to work/runs.jsonl with its monotonic start and end (CLOCK_UPTIME_RAW, the clock tsproxy.py
stamps with), so a proxy's log can be cut per run (split.py). Waits while the 1-minute load average is 4 or more.
"""
import argparse, json, os, statistics, subprocess, time

ap = argparse.ArgumentParser()
ap.add_argument("label"); ap.add_argument("sock")
ap.add_argument("--warm", type=int, default=10); ap.add_argument("--idle", type=int, default=10)
ap.add_argument("--gap", type=float, default=12.0)
ap.add_argument("--args", default="run --rm public.ecr.aws/docker/library/alpine:3.20 true")
a = ap.parse_args()
W = os.environ["WORK"]
env = dict(os.environ); env["DOCKER_HOST"] = "unix://" + a.sock


def load1():
    return os.getloadavg()[0]


def wait_quiet():
    waited = 0
    while load1() >= 4.0:
        if waited % 60 == 0:
            print(f"  load {load1():.2f}: waiting", flush=True)
        time.sleep(10); waited += 10
    return waited


def one(mode):
    t0 = time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)
    r = subprocess.run(["docker", *a.args.split()], env=env, capture_output=True, timeout=120)
    t1 = time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)
    ms = (t1 - t0) / 1e6 if r.returncode == 0 else float("nan")
    rec = {"label": a.label, "mode": mode, "t0": t0, "t1": t1, "ms": round(ms, 1), "load1": round(load1(), 2), "wall": time.time()}
    if r.returncode != 0:
        rec["err"] = r.stderr.decode()[-300:]
    with open(os.path.join(W, "runs.jsonl"), "a") as f:
        f.write(json.dumps(rec) + "\n")
    return ms


def summary(xs):
    ok = [x for x in xs if x == x]
    return f"median {statistics.median(ok):.0f} worst {max(ok):.0f} ms  {[round(x) for x in xs]}" if ok else "no run succeeded"


print(a.label, "|", subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
wait_quiet()
for _ in range(2):
    one("untimed")
warm = []
for _ in range(a.warm):
    wait_quiet(); warm.append(one("warm"))
idle = []
for _ in range(a.idle):
    w = wait_quiet()
    time.sleep(a.gap)
    if load1() >= 4.0:
        wait_quiet(); time.sleep(a.gap)
    idle.append(one(f"idle{a.gap:g}"))
print(f"  warm        {summary(warm)}")
print(f"  after {a.gap:g} s  {summary(idle)}")
print("  |", subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
