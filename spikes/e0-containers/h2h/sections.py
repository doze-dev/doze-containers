"""The nine sections. Each takes a product and the run's sizes and returns {row: stats | unsupported | value}.
Every container, volume and network made here is named h2h-* and labelled dev.doze.h2h=1."""
import json, os, re, shutil, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor
from common import *
from products import DefaultColima, Doze, Kiri
if LINUX:
    from products_linux import memory_of

PORT = 18190   # not 18090: the engine agent's soak.py listens there on the same Mac


class Sizes:
    def __init__(self, dry, outdir=None, runs=None, idle_long=None):
        """runs (--runs N): the repetition count of every timing row instead of 10 (cold pulls: at most N);
        idle_long (--idle-short): the long idle gap of section 2 instead of 300 s (the row's name says which)."""
        self._init(dry, outdir)
        if runs:
            self.n_time = self.n_heavy = self.asleep_runs = runs
            self.n_pull = min(self.n_pull, runs)
        if idle_long:
            self.idle_long = idle_long

    def _init(self, dry, outdir):
        self.dry = dry
        self.outdir = outdir or WORK
        self.n_time = 2 if dry else 10          # every timing row: n >= 10 (owner, 2026-11-30)
        self.n_heavy = 2 if dry else 10         # heavier workloads too
        self.n_pull = 2 if dry else 3           # cold pulls of postgres:16: public.ecr.aws's anonymous rate allows few
        self.settle = 15 if dry else 60
        self.cpu_window = 15 if dry else 60
        self.idle_short = 10 if dry else 30
        self.idle_long = 20 if dry else 300
        self.pg_rows = 100_000 if dry else 1_000_000
        self.after_rm = [0, 5, 10, 20] if dry else [0, 15, 30, 60, 120]
        self.fb_conns = 20 if dry else 100
        self.rps_reqs = 400 if dry else 2000
        self.rps_procs_reqs = 800 if dry else 8000
        self.big_mb = 64 if dry else 1024
        self.asleep_runs = 2 if dry else 10
        self.files_write = 1000 if dry else 5000
        self.ping_count = 5 if dry else 20
        self.soak_runs = 20 if dry else 200
        self.soak_idle = 20 if dry else 120


# ------------------------------------------------------------------ helpers
def rm_ours(p):
    rc, out, _, _ = p.docker(["ps", "-aq", "--filter", f"label={LABEL}"], timeout=60)
    ids = out.split()
    for name in ("h2h-pg", "h2h-nginx", "h2h-nginx-sleep", "h2h-files", "h2h-git", "h2h-srv", "h2h-cli"):
        ids.append(name)
    p.docker(["rm", "-f", "-v", *ids], timeout=120)
    p.docker(["volume", "rm", "-f", "h2h-files"], timeout=60)
    p.docker(["network", "rm", "h2h-net"], timeout=60)


def pull_all(p, names=None):
    out = {}
    for k in (names or IMAGES):
        ref = IMAGES[k]
        rc, _, _, _ = p.docker(["image", "inspect", ref], timeout=60)
        if rc == 0:
            out[k] = "present"; continue
        for attempt in range(6):   # public.ecr.aws answers 429 when this Mac's anonymous rate is spent
            wait_dns()
            rc, o, e, s = p.docker(["pull", "-q", ref], timeout=900)
            if rc == 0:
                out[k] = f"pulled in {s:.1f} s"; break
            out[k] = "FAILED: " + (e or o).strip()[-200:]
            time.sleep(5 * (attempt + 1))
    return out


def fp(p):
    if LINUX:
        return memory_of(p)   # PSS of the product's processes + memory.current of its containers' cgroups
    return footprint_of(p.procs())


def lx_mem(p, note=""):
    """Linux: a memory row with the split (engine processes, containers) in its note."""
    f = memory_of(p)
    return single(f["total_mb"], note=(note + "; " if note else "") + f["split"])


def run_cmd(p, *args):
    """The product's own CLI for a run (podman for Podman)."""
    return p.native(["run", *args], timeout=600)


def timed_run(p, args, cli=None):
    rc, o, e, s = (p.docker(["run", *args], timeout=600) if cli == "docker" else run_cmd(p, *args))
    return (s * 1000 if rc == 0 else None), rc, ("" if rc == 0 else (e or o).strip()[-200:] or f"rc {rc}")


def series(fn, n, better="lower", unit="ms"):
    gate()   # the load gate, per row (run.py sets it with --wait-idle)
    at_start = mac_state()
    xs, errs = [], []
    for _ in range(n):
        try:
            v = fn()
        except Exception as e:
            v = (None, f"{type(e).__name__}: {e}")
        if isinstance(v, tuple):
            v, err = v
            if err:
                errs.append(err)
        xs.append(v)
    d = stats(xs, better, unit)
    d["mac_start"] = at_start
    if errs:
        d["errors"] = errs[:3]; d["failures"] = len(errs)
    return d


# ------------------------------------------------------------------ 1. idle
def s1_idle_linux(p, z):
    """Section 1 on a Linux host: the same rows (renamed by linux_rows), memory as PSS + cgroups, CPU from /proc;
    no energy column, no powermetrics, no default Colima."""
    r = {}
    rm_ours(p)
    p.vm_stop(); time.sleep(5)
    f = fp(p)
    never = "" if getattr(p, "has_agent", True) else "never sleeps: nothing was stopped; "
    r["processes, VM stopped (count)"] = single(f["count"], unit="processes", note=never + ", ".join(f"{x['role']} {x['pid']}" for x in f["procs"]))
    r["footprint, VM stopped"] = single(f["total_mb"], note=never + f["split"])
    r["VM state at 'stopped'"] = {"value": p.vm_state()}
    p.vm_wake(); p.wait_ready()
    time.sleep(z.settle)
    state = p.vm_state(); f = fp(p)
    r["processes, VM up, nothing running (count)"] = single(f["count"], unit="processes", note=", ".join(f"{x['role']} {x['pid']}" for x in f["procs"]))
    r[f"footprint, VM up, nothing running, {z.settle} s settle"] = single(f["total_mb"], note=f"agent {state} at measurement; " + f["split"])
    pct, wall = cpu_window(p.pids, z.cpu_window)
    r[f"CPU, idle {z.cpu_window} s (% of one core)"] = single(pct, unit="% core", note=f"utime+stime from /proc/<pid>/stat of the engine's processes; agent {p.vm_state()} at the end")
    r["energy impact (top POWER, idle, summed)"] = unsupported("not applicable on Linux")
    r["energy (powermetrics)"] = unsupported("not applicable on Linux")
    r["background: default Colima (not ours) footprint"] = unsupported("not on Linux")
    r["background: default Colima CPU over 10 s (% core)"] = unsupported("not on Linux")
    return r


def s1_idle(p, z):
    if LINUX:
        return s1_idle_linux(p, z)
    r = {}
    rm_ours(p)
    p.vm_stop(); time.sleep(5)
    f = fp(p)
    r["processes, VM stopped (count)"] = single(f["count"], unit="processes")
    r["footprint, VM stopped"] = single(f["total_mb"], note=", ".join(f"{x['role']} {x['mb']}" for x in f["procs"]) or "no process")
    r["VM state at 'stopped'"] = {"value": p.vm_state()}
    p.vm_wake(); p.wait_ready()
    time.sleep(z.settle)
    state = p.vm_state(); f = fp(p)
    r["processes, VM up, nothing running (count)"] = single(f["count"], unit="processes")
    r[f"footprint, VM up, nothing running, {z.settle} s settle"] = single(f["total_mb"], note=f"VM {state} at measurement; " + ", ".join(f"{x['role']} {x['mb']}" for x in f["procs"]))
    # CPU over an idle window, and top's energy-impact column for the same processes (powermetrics needs root)
    pids = p.pids()
    top = {}
    def topper():
        rc, out, _, _ = run(["top", "-l", "2", "-s", str(z.cpu_window), "-stats", "pid,cpu,power", "-n", "400"], timeout=z.cpu_window + 60)
        last = out.split("PID")[-1]
        for line in last.splitlines()[1:]:
            x = line.split()
            if len(x) >= 3 and x[0].isdigit():
                top[int(x[0])] = float(x[2]) if re.match(r"^[\d.]+$", x[2]) else 0.0
    th = threading.Thread(target=topper); th.start()
    pct, wall = cpu_window(p.pids, z.cpu_window)
    bg = DefaultColima()
    th.join()
    r[f"CPU, idle {z.cpu_window} s (% of one core)"] = single(pct, unit="% core", note=f"VM {p.vm_state()} at the end")
    r["energy impact (top POWER, idle, summed)"] = single(round(sum(top.get(x, 0.0) for x in pids), 2), unit="top power",
                                                         note="macOS top's unitless energy-impact column")
    rc, _, e, _ = run(["powermetrics", "-n", "1", "-i", "100"], timeout=20)
    r["energy (powermetrics)"] = unsupported("powermetrics needs root (`" + (e.strip().splitlines() or ["refused"])[0][:80] + "`)") if rc != 0 else {"value": "usable"}
    # the background: the user's default Colima, never touched
    bgp = bg.procs()
    bgcpu, _ = cpu_window(lambda: list(bgp), 10)
    r["background: default Colima (not ours) footprint"] = single(footprint_of(bgp)["total_mb"], note="the user's always-on Colima, running throughout")
    r["background: default Colima CPU over 10 s (% core)"] = single(bgcpu, unit="% core")
    return r


# ------------------------------------------------------------------ 2. start
TSPROXY = os.path.join(H, "..", "idle", "tsproxy.py")


class Front:
    """The idle spike's timestamping proxy (../idle/tsproxy.py) in front of a product's Docker socket: the docker CLI
    talks to it, so each run splits into the CLI's own launch (to its first connection) and the engine's part (first
    connection to the last byte back). It adds about 1-2 ms and is in front of every product alike."""

    def __init__(self, p, outdir):
        self.p = p
        self.sock = f"/tmp/h2h-{UID}/front-{p.name}.sock"
        self.log = os.path.join(outdir, f"tsproxy-{p.name}.log")
        target = p.docker_host().replace("unix://", "")
        os.makedirs(os.path.dirname(self.sock), exist_ok=True)
        argv = [sys.executable, "-I", TSPROXY, self.sock, target, self.log]
        if LINUX:
            # tsproxy.py is plain Python over Unix sockets; only its clock (CLOCK_UPTIME_RAW) is macOS's: it runs
            # unchanged with that name bound to CLOCK_MONOTONIC, the clock common.now_ns reads on Linux
            boot = ("import sys, time, runpy; time.CLOCK_UPTIME_RAW = time.CLOCK_MONOTONIC; sys.argv[0] = sys.argv[1]; "
                    "del sys.argv[1]; runpy.run_path(sys.argv[0], run_name='__main__')")
            argv = [sys.executable, "-I", "-c", boot, TSPROXY, self.sock, target, self.log]
        self.proc = subprocess.Popen(argv, stdin=subprocess.DEVNULL,
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        CHILDREN.add(self.proc.pid)
        for _ in range(100):
            if os.path.exists(self.sock):
                break
            time.sleep(0.05)

    def host(self):
        return "unix://" + self.sock

    def events(self, t0, t1):
        out = []
        try:
            for line in open(self.log):
                x = line.split(" ", 4)
                if len(x) >= 4 and t0 <= int(x[0]) <= t1 + 2_000_000:
                    out.append((int(x[0]), x[1], x[2]))
        except OSError:
            pass
        return out

    def split(self, t0, t1):
        """(CLI launch -> first connection, engine: first connection -> last byte to the CLI), in ms; None if no traffic."""
        ev = self.events(t0, t1)
        opens = [t for t, _, e in ev if e == "open"]
        back = [t for t, _, e in ev if e == "s>c"]
        if not opens or not back:
            return None, None
        return (opens[0] - t0) / 1e6, (max(back) - opens[0]) / 1e6

    def close(self):
        killpg(self.proc.pid); CHILDREN.discard(self.proc.pid)


def s2_start(p, z):
    """Nothing touches the product between an idle gap and its timed run: the load gate comes before the gap, the
    VM-process watcher pauses during it, and the VM state is read after the run."""
    r = {}
    A = IMAGES["alpine"]
    p.vm_wake(); p.wait_ready()
    rm_ours(p)
    front = Front(p, z.outdir)
    native = p.name != "podman"      # podman's own CLI goes over ssh, not through the socket
    def one(via_front=True, cli=None):
        t0 = now_ns()
        if native or cli == "docker":
            rc, o, e, s = p.docker(["run", "--rm", A, "true"], timeout=600, host=front.host() if via_front else None)
        else:
            rc, o, e, s = p.native(["run", "--rm", A, "true"], timeout=600)
        t1 = now_ns()
        ok = rc == 0
        return ((t1 - t0) / 1e6 if ok else None), ("" if ok else (e or o).strip()[-200:] or f"rc {rc}"), (t0, t1)
    def row(name, fn, n, note=""):
        """fn() -> (ms, err, (t0, t1)). Adds the row and, through the proxy, its CLI and engine parts."""
        gate()
        at_start = mac_state()
        tot, errs, cli, eng = [], [], [], []
        for _ in range(n):
            ms, err, (t0, t1) = fn()
            tot.append(ms)
            if err:
                errs.append(err)
            a, b = front.split(t0, t1) if ms is not None else (None, None)
            cli.append(a); eng.append(b)
        d = stats(tot); d["mac_start"] = at_start
        if errs:
            d["errors"] = errs[:3]; d["failures"] = len(errs)
        if note:
            d["note"] = note() if callable(note) else note
        r[name] = d
        if any(x is not None for x in cli):
            r[name + ": CLI launch -> first connect"] = stats(cli)
            r[name + ": engine, first connect -> last byte"] = stats(eng)
    label = "podman run" if not native else "docker run"
    one(); one()   # discarded
    row(f"warm: {label} --rm alpine true", lambda: one(), z.n_time)
    if not native:
        row("warm: docker CLI on the compatible socket", lambda: one(cli="docker"), z.n_time)
    def after(idle, cli=None):
        def f():
            gate()                      # before the gap, never inside it
            QUIET.set()
            try:
                time.sleep(idle)
                res = one(cli=cli)
            finally:
                QUIET.clear()
            states.append(p.vm_state())   # read after the run, so it is no activity in the gap
            return res
        return f
    states = []
    row(f"after {z.idle_short} s idle", after(z.idle_short), z.n_time, lambda: "VM state after each run: " + ", ".join(states))
    states = []
    row(f"after {z.idle_long} s idle", after(z.idle_long), z.n_time, lambda: "VM state after each run: " + ", ".join(states))
    if not native:
        states = []
        row(f"after {z.idle_short} s idle, docker CLI on the compatible socket", after(z.idle_short, cli="docker"), z.n_time,
            lambda: "VM state after each run: " + ", ".join(states))
    # cold: from a stopped VM, including whatever the user must run first
    pre = p.cold_prefix()
    def cold():
        p.vm_stop(); time.sleep(2)
        t0 = now_ns()
        if pre:
            vm_event(p.name, "engine+VM start", detail="cold-start row: " + " ".join(pre))
            rc, o, e, _ = run(pre, env=base_env(), timeout=600, cwd=WORK, nice=0)
            if rc != 0:
                return None, (e or o)[-200:], (t0, now_ns())
        ms, err, (t0b, t1) = one()
        return ((t1 - t0) / 1e6 if ms is not None else None), err, (t0b, t1)
    if LINUX and not getattr(p, "has_agent", True):
        r["cold: VM stopped -> run exits"] = unsupported("never sleeps: no agent to stop (see 'cold: service stopped')")
    else:
        row("cold: VM stopped -> run exits", cold, z.n_time,
            ("`" + " ".join(pre[:3]) + "` then the run (the split is of the run alone)" if pre else "the run wakes the VM itself"))
    if LINUX:
        # every process of the product stopped; timed from what a user's first command meets (socket activation for
        # Doze and dockerd; Kiri's daemon started by hand, timed, before the run)
        def cold_service():
            p.cold_service_stop(); time.sleep(2)
            t0 = now_ns()
            ok, err = p.cold_service_start()
            if not ok:
                return None, err, (t0, now_ns())
            ms, err, (t0b, t1) = one()
            return ((t1 - t0) / 1e6 if ms is not None else None), err, (t0b, t1)
        row("cold: service stopped -> run exits", cold_service, z.n_time, p.cold_service_note + " (the split is of the run alone)")
        p.wait_ready()
    front.close()
    p.vm_wake(); p.wait_ready()
    return r


# ------------------------------------------------------------------ 3. memory over a workload
PG_SQL = """drop table if exists t; create table t as select g as id, md5(g::text) as s from generate_series(1,{n}) g;
create index on t(s); analyze t; select count(*), count(distinct substr(s,1,3)) from t; select sum(id) from t where s like 'ab%';"""


def s3_memory(p, z):
    r = {}
    p.vm_wake(); p.wait_ready(); rm_ours(p)
    r["footprint before (VM up, nothing running)"] = lx_mem(p) if LINUX else single(fp(p)["total_mb"])
    rc, o, e, _ = p.docker(["run", "-d", "--name", "h2h-pg", "--label", LABEL, "-e", "POSTGRES_PASSWORD=x", IMAGES["postgres"]])
    if rc != 0:
        return {"postgres": unsupported("could not start postgres:16: " + e[-200:])}
    ok = False
    for _ in range(240):
        rc, o, _, _ = p.docker(["exec", "h2h-pg", "psql", "-h", "127.0.0.1", "-U", "postgres", "-tAc", "select 1"], timeout=30)
        if rc == 0 and o.strip() == "1":
            ok = True; break
        time.sleep(0.5)
    if not ok:
        return {"postgres": unsupported("postgres:16 did not accept connections in 120 s")}
    peaks, times = [], []
    splits = {}   # Linux: total -> its split, for the highest sample's note
    for _ in range(z.n_heavy):
        samples = []; halt = threading.Event()
        def sampler():
            while not halt.wait(2):
                f = fp(p); samples.append(f["total_mb"])
                if LINUX:
                    splits[f["total_mb"]] = f["split"]
        th = threading.Thread(target=sampler); th.start()
        rc, o, e, s = p.docker(["exec", "h2h-pg", "psql", "-h", "127.0.0.1", "-U", "postgres", "-v", "ON_ERROR_STOP=1", "-c", PG_SQL.format(n=z.pg_rows)], timeout=1200)
        halt.set(); th.join()
        f = fp(p); samples.append(f["total_mb"])
        if LINUX:
            splits[f["total_mb"]] = f["split"]
        times.append(s * 1000 if rc == 0 else None); peaks.append(max(samples))
    r[f"workload time ({z.pg_rows:,} rows: create, index, query)"] = stats(times)
    r["footprint, highest while the workload ran"] = stats(peaks, unit="MB")
    if LINUX and peaks:
        r["footprint, highest while the workload ran"]["note"] = "the highest: " + splits.get(max(peaks), "")
    r["footprint, postgres idle after the workload"] = lx_mem(p) if LINUX else single(fp(p)["total_mb"])
    p.docker(["rm", "-f", "-v", "h2h-pg"])
    t0 = time.time()
    for at in z.after_rm:
        time.sleep(max(0, t0 + at - time.time()))
        if LINUX:
            f = fp(p)
            r[f"footprint {at} s after the container was removed"] = single(f["total_mb"], note=f"agent {p.vm_state()}; " + f["split"])
            continue
        r[f"footprint {at} s after the container was removed"] = single(fp(p)["total_mb"], note=f"VM {p.vm_state()}")
    return r


# ------------------------------------------------------------------ 4. published ports
def _rps(port, n, conc=8):
    """Requests per second with a new connection each; a request that fails or stalls 10 s counts as failed."""
    def one(_):
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=10); s.sendall(b"GET / HTTP/1.0\r\n\r\n")
            got = b""
            while True:
                c = s.recv(65536)
                if not c:
                    break
                got += c[:16]
            s.close()
            return got.startswith(b"HTTP/1")
        except OSError:
            return False
    t = time.perf_counter()
    with ThreadPoolExecutor(conc) as ex:
        ok = list(ex.map(one, range(n)))
    wall = time.perf_counter() - t
    bad = ok.count(False)
    return sum(ok) / wall, (f"{bad} of {n} requests failed or stalled 10 s" if bad else "")


# One client process of _rps_procs: connects once to warm up, says "ready", waits for a line on stdin, then makes
# its share of the requests and prints how many answered.
_RPS_CHILD = r"""
import socket, sys
port, k = int(sys.argv[1]), int(sys.argv[2])
def one():
    try:
        s = socket.create_connection(("127.0.0.1", port), timeout=10); s.sendall(b"GET / HTTP/1.0\r\n\r\n"); got = b""
        while True:
            c = s.recv(65536)
            if not c:
                break
            got += c[:16]
        s.close()
        return got.startswith(b"HTTP/1")
    except OSError:
        return False
one()
print("ready", flush=True); sys.stdin.readline()
print(sum(one() for _ in range(k)), flush=True)
"""


def _rps_procs(port, n, procs=8):
    """Requests per second with a new connection each, from `procs` client processes at once. The thread pool of
    _rps shares one interpreter lock: on Linux 6.8 (3 Dec) it kept 8 threads to about 11k req/s whatever the path
    (CPU 50% busy, the client's threads in the lock's handoff), while 8 processes reached 50-66k through the kernel's
    translation and 16k through a relay. Timed from the go to the last child's answer."""
    kids = [subprocess.Popen([sys.executable, "-I", "-c", _RPS_CHILD, str(port), str(n // procs)], stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, text=True, preexec_fn=lambda: os.nice(10)) for _ in range(procs)]
    try:
        for k in kids:
            k.stdout.readline()
        t = time.perf_counter()
        for k in kids:
            k.stdin.write("go\n"); k.stdin.flush()
        ok = sum(int(k.stdout.readline() or 0) for k in kids)
        wall = time.perf_counter() - t
    finally:
        for k in kids:
            k.kill(); k.wait()
    bad = n // procs * procs - ok
    return ok / wall, (f"{bad} of {n} requests failed or stalled 10 s" if bad else "")


def _download(port):
    import http.client
    t = time.perf_counter(); c = http.client.HTTPConnection("127.0.0.1", port, timeout=60); c.request("GET", "/big"); resp = c.getresponse(); n = 0
    while True:
        ch = resp.read(1 << 20)
        if not ch:
            break
        n += len(ch)
    c.close()
    return n / (time.perf_counter() - t) / 1e6, n


import socket


def s4_ports(p, z):
    r = {}
    p.vm_wake(); p.wait_ready(); rm_ours(p)
    rc, o, e, _ = p.docker(["run", "-d", "--name", "h2h-nginx", "--label", LABEL, "-p", f"{PORT}:80", IMAGES["nginx"]])
    if rc != 0 or not wait_http(PORT, 60):
        return {"published port": unsupported("nginx -p did not answer: " + e[-200:])}
    p.docker(["exec", "h2h-nginx", "sh", "-c", f"dd if=/dev/zero of=/usr/share/nginx/html/big bs=1M count={z.big_mb} 2>/dev/null"], timeout=600)
    for _ in range(5):
        first_byte_ms(PORT)
    r[f"connect to first byte ({z.fb_conns} connections)"] = series(lambda: first_byte_ms(PORT), z.fb_conns)
    r[f"requests/s ({z.rps_reqs} requests, a connection each, 8 at once)"] = series(lambda: _rps(PORT, z.rps_reqs), z.n_heavy, "higher", "req/s")
    r[f"requests/s ({z.rps_procs_reqs} requests, a connection each, 8 client processes)"] = series(
        lambda: _rps_procs(PORT, z.rps_procs_reqs), z.n_heavy, "higher", "req/s")
    def dl():
        mbps, n = _download(PORT)
        return (mbps, "" if n == z.big_mb << 20 else f"got {n} bytes")
    r[f"{z.big_mb} MiB download through the port"] = series(dl, z.n_heavy, "higher", "MB/s")
    p.docker(["rm", "-f", "h2h-nginx"])
    if not p.sleep_label:
        r["first byte, container asleep (Doze only)"] = unsupported("no per-container sleep (Doze's dev.doze.sleep label)")
        r["first byte, container and VM asleep (Doze only)"] = unsupported("no per-container sleep")
        return r
    rc, o, e, _ = p.docker(["run", "-d", "--name", "h2h-nginx-sleep", "--label", LABEL, "--label", "dev.doze.sleep=3", "-p", f"{PORT + 1}:80", IMAGES["nginx"]])
    wait_http(PORT + 1, 60)
    def phase():
        rc, o, _, _ = p.dzc_("inspect", "h2h-nginx-sleep")
        try:
            return json.loads(o)["container"]["phase"]
        except Exception:
            return "?"
    def asleep(vm_too):
        # asleep by the rule (frozen after 3 s, stopped 3 s later); not checked before the request, which would touch
        # the daemon in the gap: the phase is read after it instead (it should then be running again)
        gate(); QUIET.set()
        try:
            time.sleep(10)
            if vm_too:
                p.vm_stop()
            ms = first_byte_ms(PORT + 1)
        finally:
            QUIET.clear()
        phases.append(phase())
        return ms, ""
    phases = []
    r["first byte, container asleep (Doze only)"] = series(lambda: asleep(False), z.asleep_runs)
    r["first byte, container asleep (Doze only)"]["note"] = "phase after each request: " + ", ".join(phases); phases.clear()
    r["first byte, container and VM asleep (Doze only)"] = series(lambda: asleep(True), z.asleep_runs)
    r["first byte, container and VM asleep (Doze only)"]["note"] = "phase after each request: " + ", ".join(phases)
    p.docker(["rm", "-f", "h2h-nginx-sleep"])
    return r


# ------------------------------------------------------------------ 5. files
FILES_JS = r"""
const fs=require('fs'),path=require('path');const [op,dir,arg]=process.argv.slice(1);const ms=t=>Number(process.hrtime.bigint()-t)/1e6;
function walk(d,a){for(const e of fs.readdirSync(d,{withFileTypes:true})){const p=path.join(d,e.name);if(e.isDirectory())walk(p,a);else{fs.statSync(p);a.push(p)}}}
let o={};
if(op==='walkread'){let t=process.hrtime.bigint();const f=[];walk(dir,f);o.walk_ms=ms(t);t=process.hrtime.bigint();let n=0;for(const x of f)n+=fs.readFileSync(x).length;o.read_ms=ms(t);o.files=f.length;o.bytes=n}
if(op==='write'){const d=path.join(dir,'w'+process.pid+'-'+Date.now());fs.mkdirSync(d);const b=Buffer.alloc(1024,97);let t=process.hrtime.bigint();
 for(let i=0;i<+arg;i++){if(i%100===0)fs.mkdirSync(path.join(d,''+(i/100|0)));fs.writeFileSync(path.join(d,''+(i/100|0),'f'+i+'.js'),b)}o.write_ms=ms(t);fs.rmSync(d,{recursive:true,force:true})}
if(op==='seqw'){const b=Buffer.alloc(1<<20,7);const f=path.join(dir,'big.bin');let t=process.hrtime.bigint();const fd=fs.openSync(f,'w');for(let i=0;i<+arg;i++)fs.writeSync(fd,b);fs.fsyncSync(fd);fs.closeSync(fd);o.seqw_ms=ms(t)}
if(op==='seqr'){const f=path.join(dir,'big.bin');const b=Buffer.alloc(1<<20);let t=process.hrtime.bigint();const fd=fs.openSync(f,'r');let n=0,k;while((k=fs.readSync(fd,b,0,b.length,null))>0)n+=k;fs.closeSync(fd);o.seqr_ms=ms(t);o.bytes=n;fs.rmSync(f)}
console.log(JSON.stringify(o));
"""
NPK, PER = 2500, 8   # 20,000 files


def make_fixtures():
    base = "/var/tmp/h2h-files" if LINUX else os.path.join(WORK, "files")   # Linux: a host directory, not the home
    tree, repo = os.path.join(base, "tree"), os.path.join(base, "repo")
    if not os.path.exists(os.path.join(tree, ".done")):
        shutil.rmtree(tree, ignore_errors=True)
        for i in range(NPK):
            d = os.path.join(tree, "node_modules", f"pkg{i:04d}")
            os.makedirs(os.path.join(d, "lib")); os.makedirs(os.path.join(d, "test"))
            open(os.path.join(d, "index.js"), "w").write(f"module.exports = {i};\n" + "// filler " * 40)
            open(os.path.join(d, "package.json"), "w").write(json.dumps({"name": f"pkg{i}", "version": "1.0.0"}) + "\n" * 20)
            for f in ("lib/a.js", "lib/b.js", "lib/c.js", "test/t.js", "README.md", "LICENSE"):
                open(os.path.join(d, f), "w").write(("x" * 60 + "\n") * 40)
        open(os.path.join(tree, ".done"), "w").write("")
    if not os.path.exists(os.path.join(repo, ".git", "h2h-done")):
        shutil.rmtree(repo, ignore_errors=True)
        for i in range(1500):
            d = os.path.join(repo, f"src{i // 100:02d}", f"mod{i:04d}"); os.makedirs(d)
            for j in range(10):
                open(os.path.join(d, f"f{j}.txt"), "w").write(f"{i} {j}\n" * 30)
        g = lambda *a: subprocess.run(["git", "-C", repo, *a], capture_output=True, check=True)
        g("init", "-q"); g("add", "-A"); g("-c", "user.name=h2h", "-c", "user.email=h2h@localhost", "commit", "-qm", "fixture")
        open(os.path.join(repo, ".git", "h2h-done"), "w").write("")
    os.makedirs(os.path.join(base, "scratch"), exist_ok=True)
    return base


def s5_files(p, z):
    r = {}
    base = make_fixtures()
    p.vm_wake(); p.wait_ready(); rm_ours(p)
    p.docker(["volume", "create", "--label", LABEL, "h2h-files"])
    rc, o, e, _ = p.docker(["run", "-d", "--name", "h2h-files", "--label", LABEL, "-v", f"{base}:/b", "-v", "h2h-files:/v", IMAGES["node"], "sleep", "36000"])
    if rc != 0:
        return {"files": unsupported("node container with a bind mount and a volume: " + (e or o)[-200:])}
    ex = lambda *cmd, t=1800: p.docker(["exec", "h2h-files", *cmd], timeout=t)
    rc, o, e, _ = ex("sh", "-c", "ls /b/tree/node_modules | wc -l")
    if rc != 0 or int((o.strip() or "0")) < NPK:
        r["bind mount"] = unsupported(("the bind mount does not show the host's tree: " if LINUX else "the bind mount does not show the Mac's tree: ") + (o + e).strip()[-160:])
    t = time.perf_counter(); ex("sh", "-c", "rm -rf /v/tree && cp -a /b/tree /v/tree"); r["copy 20,000 files bind -> volume (once)"] = single((time.perf_counter() - t) * 1000, unit="ms")
    ex("sh", "-c", "rm -rf /l && mkdir -p /l && cp -a /v/tree /l/tree")
    places = [("bind mount", "/b"), ("named volume", "/v"), ("container layer", "/l")]
    js = lambda *a: ex("node", "-e", FILES_JS, *a)
    def val(key, *a):
        rc, o, e, _ = js(*a)
        try:
            return json.loads(o.strip().splitlines()[-1])[key], ""
        except Exception:
            return None, (e or o).strip()[-200:]
    for where, root in places:
        if where in r:
            continue
        wr = [js("walkread", root + "/tree") for _ in range(z.n_heavy)]
        parsed = []
        for rc, o, e, _ in wr:
            try:
                parsed.append(json.loads(o.strip().splitlines()[-1]))
            except Exception:
                parsed.append(None)
        r[f"{where}: stat walk of 20,000 files"] = stats([x["walk_ms"] if x else None for x in parsed])
        r[f"{where}: read 20,000 files"] = stats([x["read_ms"] if x else None for x in parsed])
        scratch = root + ("/scratch" if root == "/b" else "")
        r[f"{where}: write {z.files_write:,} small files"] = series(lambda: val("write_ms", "write", scratch, str(z.files_write)), z.n_heavy)
        w, rd = [], []
        for _ in range(z.n_heavy):
            a, _e = val("seqw_ms", "seqw", scratch, str(z.big_mb)); b, _e2 = val("seqr_ms", "seqr", scratch)
            w.append(z.big_mb / (a / 1000) if a else None); rd.append(z.big_mb / (b / 1000) if b else None)
        r[f"{where}: {z.big_mb} MiB sequential write (fsync)"] = stats(w, "higher", "MiB/s")
        r[f"{where}: {z.big_mb} MiB sequential read (just written: may be cached)"] = stats(rd, "higher", "MiB/s")
    p.docker(["rm", "-f", "h2h-files"])
    # git status on a ~15,000-file repository
    rc, o, e, _ = p.docker(["run", "-d", "--name", "h2h-git", "--label", LABEL, "-v", f"{base}:/b", "-v", "h2h-files:/v", IMAGES["git"], "sleep", "36000"])
    if rc == 0:
        gx = lambda *cmd: p.docker(["exec", "h2h-git", *cmd], timeout=1800)
        gx("sh", "-c", "rm -rf /v/repo && cp -a /b/repo /v/repo && rm -rf /l && mkdir -p /l && cp -a /b/repo /l/repo")
        for where, root in places:
            if where in r:
                continue
            def gs():
                rc, o, e, _ = gx("bash", "-c", f"cd {root}/repo && a=$(date +%s%N); git -c safe.directory='*' status --porcelain >/dev/null; b=$(date +%s%N); echo $(( (b-a)/1000 ))")
                try:
                    return int(o.strip().splitlines()[-1]) / 1000, ""
                except Exception:
                    return None, (e or o)[-200:]
            d = series(gs, z.n_heavy); d["note"] = "the first run refreshes the index (stat data differ from the Mac's)"
            if LINUX:
                d["note"] = "the first run refreshes the index (stat data differ from the host's)"
            r[f"{where}: git status, 15,000 files"] = d
        p.docker(["rm", "-f", "h2h-git"])
    else:
        r["git status"] = unsupported((e or o)[-200:])
    p.docker(["volume", "rm", "-f", "h2h-files"])
    return r


# ------------------------------------------------------------------ 6. network between containers
SINK = "import socket\ns=socket.socket();s.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1);s.bind(('0.0.0.0',5001));s.listen(4)\nwhile True:\n c,_=s.accept();n=0\n while True:\n  d=c.recv(1<<20)\n  if not d: break\n  n+=len(d)\n c.sendall(str(n).encode());c.close()\n"
SOURCE = "import socket,sys,time\nmb=int(sys.argv[1]);b=b'x'*(1<<20);c=socket.create_connection(('h2h-srv',5001));t=time.perf_counter()\nfor _ in range(mb): c.sendall(b)\nc.shutdown(socket.SHUT_WR);n=int(c.recv(64));dt=time.perf_counter()-t\nprint(n/dt/1e6 if n==mb<<20 else -1)\n"


def s6_network(p, z):
    r = {}
    p.vm_wake(); p.wait_ready(); rm_ours(p)
    rc, o, e, _ = p.docker(["network", "create", "--label", LABEL, "h2h-net"])
    if rc != 0:
        return {"user network": unsupported(e[-200:])}
    p.docker(["run", "-d", "--name", "h2h-srv", "--label", LABEL, "--network", "h2h-net", IMAGES["python"], "python3", "-c", SINK])
    p.docker(["run", "-d", "--name", "h2h-cli", "--label", LABEL, "--network", "h2h-net", IMAGES["python"], "sleep", "36000"])
    time.sleep(2)
    def ping():
        rc, o, e, _ = p.docker(["exec", "h2h-cli", "ping", "-c", str(z.ping_count), "-i", "0.2", "h2h-srv"], timeout=120)
        m = re.search(r"= [\d.]+/([\d.]+)/", o)
        return (float(m.group(1)), "") if m else (None, (o + e).strip()[-200:])
    r[f"ping round trip by name (average of {z.ping_count})"] = series(ping, z.n_heavy)
    def tput():
        rc, o, e, _ = p.docker(["exec", "h2h-cli", "python3", "-c", SOURCE, str(z.big_mb)], timeout=600)
        try:
            v = float(o.strip().splitlines()[-1]); return (v if v > 0 else None), ""
        except Exception:
            return None, (o + e).strip()[-200:]
    r[f"TCP throughput, {z.big_mb} MiB container to container"] = series(tput, z.n_heavy, "higher", "MB/s")
    p.docker(["rm", "-f", "h2h-srv", "h2h-cli"]); p.docker(["network", "rm", "h2h-net"])
    return r


# ------------------------------------------------------------------ 7. soak
def s7_soak(p, z):
    r = {}
    p.vm_wake(); p.wait_ready(); rm_ours(p)
    r["footprint before"] = lx_mem(p) if LINUX else single(fp(p)["total_mb"])
    def one(_):
        rc, o, e, s = p.native(["run", "--rm", "--label", LABEL, IMAGES["alpine"], "true"], timeout=300)
        return s * 1000, rc, (e or o).strip()[-150:]
    t = time.perf_counter()
    with ThreadPoolExecutor(8) as ex:
        res = list(ex.map(one, range(z.soak_runs)))
    wall = time.perf_counter() - t
    ok = [ms for ms, rc, _ in res if rc == 0]
    errs = [e for _, rc, e in res if rc != 0]
    r[f"{z.soak_runs} runs, 8 at once: time per run"] = stats(ok)
    r["failures"] = single(len(errs), unit="runs", note="; ".join(sorted(set(errs)))[:300])
    r["runs per second"] = single(round(z.soak_runs / wall, 2), "higher", "runs/s")
    r["footprint right after"] = lx_mem(p) if LINUX else single(fp(p)["total_mb"])
    time.sleep(z.soak_idle)
    if LINUX:
        f = fp(p)
        r[f"footprint after {z.soak_idle} s idle"] = single(f["total_mb"], note=f"agent {p.vm_state()}; " + f["split"])
    else:
        r[f"footprint after {z.soak_idle} s idle"] = single(fp(p)["total_mb"], note=f"VM {p.vm_state()}")
    rc, o, _, _ = p.docker(["ps", "-aq", "--filter", f"label={LABEL}"])
    r["containers left over"] = single(len(o.split()), unit="containers")
    return r


# ------------------------------------------------------------------ 8. correctness
DIFF = [
    ("run --rm echo", "docker run --rm $A echo hi", ("rc", "out", "err")),
    ("exit code 3 with out and err", "docker run --rm $A sh -c 'echo out; echo err >&2; exit 3'", ("rc", "out", "err")),
    ("exit 127 no such program", "docker run --rm $A nosuchprogram", ("rc",)),
    ("exit 126 not executable", "docker run --rm $A /etc/passwd", ("rc",)),
    ("exit 125 refused (--memory 1k)", "docker run --rm --memory 1k $A true", ("rc",)),
    ("exit 137 killed", "docker run --rm $A sh -c 'kill -9 $$'", ("rc", "out")),
    ("stop without init: 137", "docker run -d --name h2h-d137 $A sleep 60 >/dev/null; docker stop -t 1 h2h-d137 >/dev/null; docker inspect --format '{{.State.ExitCode}}' h2h-d137; docker rm -f h2h-d137 >/dev/null", ("rc", "out")),
    ("--name conflict", "docker run -d --name h2h-ddup $A sleep 30 >/dev/null; docker run -d --name h2h-ddup $A sleep 30 >/dev/null; echo rc=$?; docker rm -f h2h-ddup >/dev/null", ("rc", "out")),
    ("-e -w -u --entrypoint", "docker run --rm -e A=1 -w /tmp -u 1000:1000 --entrypoint /bin/sh $A -c 'echo $A; pwd; id -u; id -g'", ("rc", "out", "err")),
    ("--read-only", "docker run --rm --read-only $A sh -c 'touch /x 2>/dev/null; echo rc=$?'", ("rc", "out")),
    ("--tmpfs", "docker run --rm --read-only --tmpfs /scratch $A sh -c 'touch /scratch/a && echo ok'", ("rc", "out", "err")),
    ("-v named volume kept", "docker run --rm -v h2h-dvol:/data $A sh -c 'echo kept > /data/f'; docker run --rm -v h2h-dvol:/data $A cat /data/f; docker volume rm h2h-dvol >/dev/null", ("rc", "out", "err")),
    ("--memory --cpus in the cgroup", "docker run --rm --memory 64m --cpus 0.5 $A sh -c 'cat /sys/fs/cgroup/memory.max /sys/fs/cgroup/cpu.max'", ("rc", "out")),
    ("--restart on-failure:2", "docker run -d --name h2h-drs --restart on-failure:2 $A sh -c 'exit 1' >/dev/null; sleep 5; docker inspect --format '{{.RestartCount}} {{.State.Status}} {{.State.ExitCode}}' h2h-drs; docker rm -f h2h-drs >/dev/null", ("rc", "out")),
    ("stdin piping", "echo x | docker run --rm -i $A cat", ("rc", "out", "err")),
    ("1 MB through stdin", "head -c 1000000 /dev/zero | docker run --rm -i $A sha256sum", ("rc", "out")),
    ("interleaved out/err", "docker run --rm $A sh -c 'for i in 1 2 3; do echo o$i; echo e$i >&2; done' 2>/dev/null", ("rc", "out")),
    ("exec env, dir, user, exit, stdin", "docker run -d --name h2h-dx $A sleep 60 >/dev/null; docker exec -e B=2 -w /tmp -u 1000 h2h-dx sh -c 'echo $B; pwd; id -u'; docker exec h2h-dx sh -c 'exit 9'; echo rc=$?; echo hi | docker exec -i h2h-dx cat; docker rm -f h2h-dx >/dev/null", ("rc", "out")),
    ("logs of a stopped container", "docker run --name h2h-dl $A sh -c 'echo one; echo three' >/dev/null; docker logs h2h-dl; docker logs --tail 1 h2h-dl; docker rm -f h2h-dl >/dev/null", ("rc", "out")),
    ("what is not there", "docker inspect h2h-none >/dev/null 2>&1; echo $?; docker stop h2h-none >/dev/null 2>&1; echo $?; docker rm h2h-none >/dev/null 2>&1; echo $?", ("rc", "out")),
]


def norm(text):
    text = re.sub(r"\b[0-9a-f]{64}\b", "<ID>", text); text = re.sub(r"\b[0-9a-f]{12}\b", "<id>", text)
    text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)", "<time>", text)
    return re.sub(r"[ \t]+", " ", text).replace("\r", "").strip()


def s8_correctness(p, z):
    r = {}
    p.vm_wake(); p.wait_ready(); rm_ours(p)
    out = os.path.join(WORK, f"battery-{p.name}.tsv")
    env = p.env()
    if LINUX:
        env["H2H_S2"] = os.path.join(REPO, "spikes", "e0-containers", "s2")   # ../s2 is not copied beside ~/e0/h2h
    rc, o, e, s = run(["bash", os.path.join(H, "battery.sh"), p.docker_host(), out], env=env, timeout=3600)
    steps = {}
    if os.path.exists(out):
        for line in open(out):
            x = line.rstrip("\n").split("\t")
            if len(x) >= 2:
                steps[x[0]] = {"verdict": x[1], "detail": (x[3] if len(x) > 3 else "")[:300]}
    r["battery"] = {"steps": steps, "seconds": round(s, 1), "tail": o[-600:]}
    n = sum(1 for v in steps.values() if v["verdict"] == "pass")
    r["S2 battery: steps passed"] = single(n, "higher", "steps", note=f"of {len(steps)}")
    diff = {}
    for name, script, keys in DIFF:
        rc, o, e, _ = run(script, env=dict(p.env(), A=IMAGES["alpine"]), timeout=180)
        diff[name] = {"rc": rc, "out": norm(o), "err": norm(e), "compare": list(keys)}
    r["differential"] = diff
    rm_ours(p)
    return r


# ------------------------------------------------------------------ 9. images and disk
def _same_fs(path, top):
    try:
        return os.lstat(path).st_dev == os.lstat(top).st_dev
    except OSError:
        return False


def du_mb(paths):
    """Space allocated on the Mac's disk (st_blocks, so sparse disk images count what they hold), hard links once."""
    seen, tot = set(), 0
    for top in paths:
        if not os.path.exists(top):
            continue
        if not os.path.isdir(top):
            st = os.lstat(top); tot += st.st_blocks * 512; continue
        for root, dirs, files in os.walk(top):
            if LINUX:
                # one file system, as `du -x`: a container's overlay or a layer mounted under the data directory is not
                # counted twice (its files are counted where they are stored)
                dirs[:] = [d for d in dirs if _same_fs(os.path.join(root, d), top)]
            for f in files + dirs:
                try:
                    st = os.lstat(os.path.join(root, f))
                except OSError:
                    continue
                if (st.st_dev, st.st_ino) in seen:
                    continue
                seen.add((st.st_dev, st.st_ino)); tot += st.st_blocks * 512
    return round(tot / 1048576, 1)


def s9_images(p, z):
    r = {}
    p.vm_wake(); p.wait_ready(); rm_ours(p)
    PG = IMAGES["postgres"]
    pulls, firsts, errs = [], [], []
    for _ in range(z.n_pull):
        p.docker(["rmi", "-f", PG], timeout=300)
        p.native(["image", "prune", "-f"], timeout=300)
        dns_ok_now = wait_dns()[0]
        rc, o, e, s = p.native(["pull", "-q", PG], timeout=1200)
        if rc != 0:
            errs.append((e or o)[-150:]); pulls.append(None); firsts.append(None); time.sleep(10); continue
        pulls.append(s * 1000)
        rc, o, e, s = p.native(["run", "--rm", PG, "postgres", "--version"], timeout=600)
        firsts.append(s * 1000 if rc == 0 else None)
    d = stats(pulls); d["note"] = "from public.ecr.aws: the registry and the network are in this number"
    if errs:
        d["errors"] = errs
    r["pull postgres:16, cold image cache"] = d
    r["first run of postgres:16 after the pull (postgres --version)"] = stats(firsts)
    pull_all(p)
    r["disk used on the Mac (du, allocated), images of the run present"] = single(du_mb(p.data_paths()), note=", ".join(p.data_paths()))
    r["install size on the Mac"] = single(du_mb(p.install_paths()))
    rc, o, _, _ = p.docker(["system", "df"], timeout=120)
    r["docker system df"] = {"value": o.strip()[:800]}
    return r


SECTIONS = {"1": ("Idle", s1_idle), "2": ("Start", s2_start), "3": ("Memory over a workload", s3_memory),
            "4": ("Published ports", s4_ports), "5": ("Files", s5_files), "6": ("Network between containers", s6_network),
            "7": ("Soak", s7_soak), "8": ("Correctness", s8_correctness), "9": ("Images and disk", s9_images)}

if LINUX:
    # The rows' names on a Linux host: memory is PSS + cgroups, not `footprint`; the agent stands for the VM
    LINUX_NAMES = (("VM state", "agent state"), ("footprint", "memory"), ("VM up", "engine up"),
                   ("VM stopped", "agent stopped"), ("VM asleep", "agent asleep"), ("on the Mac", "on the host"))

    def linux_rows(fn):
        def f(p, z):
            out = {}
            for k, v in fn(p, z).items():
                for a, b in LINUX_NAMES:
                    k = k.replace(a, b)
                out[k] = v
            return out
        return f

    SECTIONS = {k: (t, linux_rows(fn)) for k, (t, fn) in SECTIONS.items()}
