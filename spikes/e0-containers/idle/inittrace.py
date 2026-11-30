"""inittrace.py [N]: `GODEBUG=inittrace=1 docker --version`, warm and after 12 s idle. Go prints each package's init
as `init PKG @T ms, C ms clock, ...` where T is the time since the runtime started: so the run splits into
exec + runtime start (before the first init), package inits (sum of clock), and the rest (main, exit)."""
import os, re, statistics, subprocess, sys, time
n = int(sys.argv[1]) if len(sys.argv) > 1 else 6
env = dict(os.environ, GODEBUG="inittrace=1")
def one():
    t0 = time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)
    r = subprocess.run(["docker", "--version"], env=env, capture_output=True, text=True)
    total = (time.clock_gettime_ns(time.CLOCK_UPTIME_RAW) - t0) / 1e6
    inits = [(float(a), float(b)) for a, b in re.findall(r"init \S+ @([\d.]+) ms, ([\d.]+) ms clock", r.stderr)]
    first_at = inits[0][0]; last_end = inits[-1][0] + inits[-1][1]; clock = sum(b for _, b in inits)
    slow = sorted(re.findall(r"init (\S+) @[\d.]+ ms, ([\d.]+) ms clock", r.stderr), key=lambda x: -float(x[1]))[:4]
    return {"total": total, "runtime@first init": first_at, "inits clock sum": clock, "after last init": total - last_end, "n inits": len(inits)}, slow
def wq():
    while os.getloadavg()[0] >= 4: time.sleep(10)
wq(); one(); one()
for mode in ("warm", "idle12"):
    rows = []
    for _ in range(n):
        if mode != "warm": wq(); time.sleep(12)
        row, slow = one(); rows.append(row)
        if mode != "warm": print("   slowest inits:", slow, flush=True)
    print(mode, {k: round(statistics.median([r[k] for r in rows]), 1) for k in rows[0]}, flush=True)
