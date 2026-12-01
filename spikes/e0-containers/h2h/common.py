"""Shared helpers for the head-to-head harness. Standard library only.

Memory is macOS `footprint` of every process of a product (never `ps` RSS: it understated a VM 50 times). CPU is the
change in each process's CPU time (`ps -o time`) over a window, as a percentage of one core.
"""
import ctypes, json, os, re, signal, socket, statistics, subprocess, threading, time
import sys

# On a Linux host the macOS helpers below are replaced at the end of this file (see linuxhost.py); on a Mac nothing
# here changes.
LINUX = sys.platform.startswith("linux")

H = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(H, "..", "..", ".."))
WORK = os.path.join(H, "work")
UID = os.getuid()
DOCKER_CONFIG = os.path.join(WORK, "dockercfg")   # private: never the user's ~/.docker
LABEL_K, LABEL_V = "dev.doze.h2h", "1"
LABEL = f"{LABEL_K}={LABEL_V}"
R = "public.ecr.aws/docker/library"
IMAGES = {
    "alpine": f"{R}/alpine:3.20",
    "nginx": f"{R}/nginx:alpine",
    "postgres": f"{R}/postgres:16",
    "node": f"{R}/node:22-alpine",
    "git": f"{R}/buildpack-deps:bookworm-scm",
    "python": f"{R}/python:3.13-alpine",
    "redis": f"{R}/redis:7-alpine",
    "registry": f"{R}/registry:2",
}
MAX_PARALLEL = os.cpu_count() or 8   # the load rule: at most 1x the cores in all

# ------------------------------------------------------------------ child processes: recorded, cleaned up on exit
CHILDREN = set()
_lock = threading.Lock()

# ------------------------------------------------------------------ every VM start and stop the harness causes
# Starting and stopping VMs reconfigures the Mac's network (vmnet, NAT, DHCP), which may be what makes DNS drop on this
# Mac: each one is recorded with its time and kind. "requested" = the harness asked for it; "observed" = a watcher saw
# the product's VM process appear or go (that also catches a product's own sleep and a wake caused by a `docker run`).
VM_EVENTS = []
QUIET = threading.Event()   # set during an idle gap before a timed run: the watcher does not poll then
GATE = None                 # run.py sets it with --wait-idle: called before every row (load and DNS)


def gate():
    if GATE:
        GATE()


def now_ns():
    """The clock tsproxy.py stamps with."""
    return time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)


def mac_state():
    """The Mac's load and memory now: free and compressor pages (vm_stat), swap in use (sysctl vm.swapusage)."""
    out = subprocess.run(["vm_stat"], capture_output=True, text=True).stdout
    page = int(re.search(r"page size of (\d+)", out).group(1)) if "page size" in out else 16384
    get = lambda k: int(re.search(rf"{k}:\s+(\d+)", out).group(1)) if re.search(rf"{k}:\s+(\d+)", out) else 0
    sw = subprocess.run(["sysctl", "-n", "vm.swapusage"], capture_output=True, text=True).stdout
    m = re.search(r"used = ([\d.]+)M", sw)
    return {"load1": round(os.getloadavg()[0], 2), "free_mb": round(get("Pages free") * page / 1048576),
            "compressor_mb": round(get("Pages occupied by compressor") * page / 1048576),
            "swap_used_mb": round(float(m.group(1))) if m else None, "at": time.strftime("%H:%M:%S")}


def vm_event(product, kind, source="requested", detail=""):
    e = {"t": time.strftime("%Y-%m-%d %H:%M:%S"), "epoch": round(time.time(), 1), "product": product, "kind": kind, "source": source, "detail": detail}
    with _lock:
        VM_EVENTS.append(e)


class VmWatcher(threading.Thread):
    """Polls a product's VM processes every `every` seconds and records each one that appears or goes."""

    def __init__(self, product, every=2.0):
        super().__init__(daemon=True)
        self.p, self.every, self.halt = product, every, threading.Event()
        self.known = None

    def vm_pids(self):
        try:
            return {pid for pid, role in self.p.procs().items() if "VM" in role}
        except Exception:
            return self.known or set()

    def run(self):
        self.known = self.vm_pids()
        while not self.halt.wait(self.every):
            if QUIET.is_set():
                continue
            now = self.vm_pids()
            for pid in now - self.known:
                vm_event(self.p.name, "VM start", "observed", f"pid {pid}")
            for pid in self.known - now:
                vm_event(self.p.name, "VM stop", "observed", f"pid {pid}")
            self.known = now

    def stop(self):
        self.halt.set(); self.join(timeout=10)


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


def base_env(extra=None):
    env = dict(os.environ)
    env.pop("DOCKER_HOST", None); env.pop("DOCKER_CONTEXT", None)
    env["DOCKER_CONFIG"] = DOCKER_CONFIG
    env["DOCKER_CLI_HINTS"] = "false"
    if extra:
        env.update(extra)
    return env


def ensure_docker_config():
    os.makedirs(DOCKER_CONFIG, exist_ok=True)
    p = os.path.join(DOCKER_CONFIG, "config.json")
    cfg = {}
    if os.path.exists(p):
        try:
            cfg = json.load(open(p))
        except Exception:
            cfg = {}
    cfg.setdefault("auths", {})
    cfg["cliPluginsExtraDirs"] = ["/opt/homebrew/lib/docker/cli-plugins"]
    json.dump(cfg, open(p, "w"), indent=1)


def run(cmd, env=None, timeout=600, input=None, cwd=None, nice=10):
    """Runs cmd (a list, or a string for bash), returns (rc, out, err, seconds). Recorded while it runs.
    nice: what the command runs at (the load rule: 10 for anything that makes load; 0 for starting and stopping a
    product, so its daemon and VM run as a user's would). The harness itself must run at nice 0 for that."""
    t = time.perf_counter()
    shell = isinstance(cmd, str)
    argv = ["bash", "-c", cmd] if shell else list(cmd)
    add = max(0, nice - os.nice(0))
    if add:
        argv = ["nice", "-n", str(add)] + argv
    p = subprocess.Popen(argv, env=env, cwd=cwd, stdin=subprocess.PIPE if input is not None else subprocess.DEVNULL,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
    with _lock:
        CHILDREN.add(p.pid)
    try:
        out, err = p.communicate(input=input.encode() if isinstance(input, str) else input, timeout=timeout)
        rc = p.returncode
    except subprocess.TimeoutExpired:
        killpg(p.pid)
        out, err = p.communicate()
        rc = -9
        err = (err or b"") + b"[TIMEOUT]"
    finally:
        with _lock:
            CHILDREN.discard(p.pid)
    return rc, out.decode(errors="replace"), err.decode(errors="replace"), time.perf_counter() - t


def killpg(pid, sig=signal.SIGTERM):
    for s in (sig, signal.SIGKILL):
        try:
            os.killpg(pid, s)
        except (ProcessLookupError, PermissionError):
            return
        time.sleep(0.5)


def kill_children():
    with _lock:
        pids = list(CHILDREN)
    for pid in pids:
        killpg(pid)


# ------------------------------------------------------------------ processes, memory and CPU
def _cputime(s):
    s = s.strip()
    days = 0
    if "-" in s:
        d, s = s.split("-", 1); days = int(d)
    parts = [float(x) for x in s.split(":")]
    secs = 0.0
    for x in parts:
        secs = secs * 60 + x
    return days * 86400 + secs


def ps_table():
    """pid -> dict(ppid, nice, cpu seconds, command)."""
    out = subprocess.run(["ps", "-axww", "-o", "pid=,ppid=,nice=,time=,command="], capture_output=True, text=True).stdout
    t = {}
    for line in out.splitlines():
        p = line.split(None, 4)
        if len(p) == 5:
            try:
                t[int(p[0])] = {"ppid": int(p[1]), "nice": p[2], "cpu": _cputime(p[3]), "cmd": p[4]}
            except ValueError:
                pass
    return t


VZ = "com.apple.Virtualization.VirtualMachine"
TOOLS = {"zsh", "-zsh", "bash", "-bash", "sh", "grep", "python3", "python", "ps", "sed", "awk", "tail", "cat", "pgrep", "pkill", "lsof", "footprint", "timeout", "nice", "env", "until"}


def is_tool(cmd):
    """A shell or tool whose command line merely mentions a product (a grep, this harness): not the product."""
    first = cmd.split(None, 1)[0] if cmd else ""
    return first.rsplit("/", 1)[-1] in TOOLS
_files_cache = {}


def open_files(pid):
    """The paths a process has open (cached per pid and start time)."""
    st = subprocess.run(["ps", "-o", "lstart=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    key = (pid, st)
    if key not in _files_cache:
        out = subprocess.run(["lsof", "-n", "-P", "-Fn", "-p", str(pid)], capture_output=True, text=True).stdout
        _files_cache[key] = [l[1:] for l in out.splitlines() if l.startswith("n")]
    return _files_cache[key]


def vz_pids_with(marker_dirs, table=None):
    """Virtualization.framework VM processes (launched by launchd, so not children of the product) that hold a file
    under one of marker_dirs: the VM's disk image tells whose VM it is."""
    table = table or ps_table()
    found = []
    for pid, r in table.items():
        if VZ in r["cmd"] and not r["cmd"].startswith("ps "):
            files = open_files(pid)
            if any(f.startswith(m) for f in files for m in marker_dirs):
                found.append(pid)
    return found


_resp = None


def responsible_pid(pid):
    global _resp
    try:
        if _resp is None:
            _resp = ctypes.CDLL(None).responsibility_get_pid_responsible_for_pid
            _resp.restype = ctypes.c_int; _resp.argtypes = [ctypes.c_int]
        return _resp(pid)
    except Exception:
        return -1


def footprint_mb(pid):
    out = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout
    m = re.search(r"Footprint: ([\d.]+) (B|KB|MB|GB)", out)
    if not m:
        return None
    return float(m.group(1)) * {"B": 1 / 1048576, "KB": 1 / 1024, "MB": 1, "GB": 1024}[m.group(2)]


def footprint_of(procs):
    """procs: pid -> role. Returns {total_mb, count, procs: [{pid, role, mb}]}."""
    rows = []
    t = ps_table()
    for pid, role in sorted(procs.items()):
        mb = footprint_mb(pid)
        if mb is not None:
            rows.append({"pid": pid, "role": role, "mb": round(mb, 1), "nice": t.get(pid, {}).get("nice")})
    return {"total_mb": round(sum(r["mb"] for r in rows), 1), "count": len(rows), "procs": rows}


def cpu_window(pids_fn, secs):
    """CPU used by the processes pids_fn() returns, over secs of wall time, in % of one core. Processes that appear
    during the window count from zero; ones that vanish count up to their last sample."""
    t0 = ps_table(); p0 = set(pids_fn()); w0 = time.time()
    seen = {pid: t0[pid]["cpu"] for pid in p0 if pid in t0}
    last = dict(seen)
    end = w0 + secs
    while time.time() < end:
        time.sleep(min(5, max(0.1, end - time.time())))
        t = ps_table()
        for pid in pids_fn():
            if pid in t:
                seen.setdefault(pid, 0.0)
                last[pid] = t[pid]["cpu"]
    wall = time.time() - w0
    used = sum(last[p] - seen[p] for p in last)
    return round(100.0 * used / wall, 2), round(wall, 1)


def top_cpu(secs=3, n=5, exclude=()):
    """The n processes using most CPU over secs (from CPU-time deltas): [(pid, %, command)]."""
    a = ps_table(); time.sleep(secs); b = ps_table()
    rows = []
    for pid, r in b.items():
        if pid in a and pid not in exclude:
            pct = 100.0 * (r["cpu"] - a[pid]["cpu"]) / secs
            rows.append((pid, round(pct, 1), r["cmd"][:110]))
    rows.sort(key=lambda x: -x[1])
    return rows[:n]


def uptime():
    return subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip()


def load_snapshot():
    l1, l5, l15 = os.getloadavg()
    return {"at": time.strftime("%Y-%m-%d %H:%M:%S"), "uptime": uptime(), "load1": round(l1, 2), "load5": round(l5, 2),
            "load15": round(l15, 2), "top5": top_cpu(3, 5, exclude=(os.getpid(),))}


DNS_NAMES = ("public.ecr.aws", "registry-1.docker.io")


def dns_ok():
    """Whether the Mac resolves public names now (a fresh lookup each time; mDNSResponder caches, so two names)."""
    for name in DNS_NAMES:
        try:
            socket.getaddrinfo(name, 443, proto=socket.IPPROTO_TCP)
        except OSError as e:
            return False, f"{name}: {e}"
    return True, ""


def wait_dns(max_wait=2 * 3600):
    """Refuses to go on while name resolution fails: a pull or test that hit a DNS outage would be recorded as the
    product's failure. Returns (ok, seconds waited, reason)."""
    t0 = time.time(); reason = ""
    while time.time() - t0 < max_wait:
        ok, reason = dns_ok()
        if ok:
            return True, round(time.time() - t0), ""
        log("  waiting for DNS:", reason); time.sleep(15)
    return False, round(time.time() - t0), reason


def wait_idle(product_pids_fn, threshold, quiet_secs=30, max_wait=4 * 3600, busy_pct=20.0, allow=()):
    """Waits until the 1- and 5-minute load are below threshold and no process other than the product's (and this
    harness) used more than busy_pct of a core over quiet_secs. Returns (ok, seconds waited, last reason)."""
    t0 = time.time(); reason = ""
    while time.time() - t0 < max_wait:
        l1, l5, _ = os.getloadavg()
        if l1 >= threshold or l5 >= threshold:
            reason = f"load {l1:.2f}/{l5:.2f} >= {threshold}"
            log("  waiting for idle:", reason); time.sleep(30); continue
        a = ps_table(); time.sleep(quiet_secs); b = ps_table()
        mine = set(product_pids_fn()) | {os.getpid()}
        busy = []
        for pid, r in b.items():
            if pid in a and pid not in mine and not any(x in r["cmd"] for x in allow):
                pct = 100.0 * (r["cpu"] - a[pid]["cpu"]) / quiet_secs
                if pct > busy_pct:
                    busy.append((pid, round(pct), r["cmd"][:80]))
        if not busy:
            return True, round(time.time() - t0), ""
        reason = f"busy: {busy[:3]}"
        log("  waiting for idle:", reason)
    return False, round(time.time() - t0), reason


# ------------------------------------------------------------------ statistics
def stats(xs, better="lower", unit="ms"):
    xs = [x for x in xs if x is not None]
    if not xs:
        return {"n": 0, "unit": unit, "better": better, "runs": [], "mac": mac_state()}
    s = sorted(xs)
    med = statistics.median(s)
    mad = statistics.median([abs(x - med) for x in s]) if len(s) >= 3 else (s[-1] - s[0]) / 2
    worst = s[-1] if better == "lower" else s[0]
    best = s[0] if better == "lower" else s[-1]
    return {"n": len(s), "median": round(med, 3), "worst": round(worst, 3), "best": round(best, 3), "mad": round(mad, 3),
            "unit": unit, "better": better, "runs": [round(x, 3) for x in xs], "mac": mac_state()}


def single(v, better="lower", unit="MB", note=""):
    d = stats([v], better, unit)
    if note:
        d["note"] = note
    return d


def unsupported(reason):
    return {"unsupported": reason}


# ------------------------------------------------------------------ the published port's client side
def first_byte_ms(port, host="127.0.0.1", timeout=60):
    t = time.perf_counter()
    s = socket.create_connection((host, port), timeout=timeout)
    s.sendall(b"GET / HTTP/1.0\r\nHost: x\r\n\r\n")
    b = s.recv(1)
    ms = (time.perf_counter() - t) * 1000
    try:
        while s.recv(65536):
            pass
    finally:
        s.close()
    if b != b"H":
        raise RuntimeError(f"no HTTP answer: {b!r}")
    return ms


def wait_http(port, secs=60):
    end = time.time() + secs
    while time.time() < end:
        try:
            first_byte_ms(port, timeout=3); return True
        except Exception:
            time.sleep(0.2)
    return False


# ------------------------------------------------------------------ a Linux host: the macOS helpers replaced
# Every function above that calls ps_table, mac_state or now_ns looks the name up when it runs, so rebinding them here
# is enough (cpu_window, top_cpu, wait_idle, stats work unchanged). Memory is PSS here, plus the containers' cgroups
# (products_linux.memory_of); there is no `footprint`, `lsof` VM matching or responsibility on Linux.
if LINUX:
    import linuxhost

    def _repo():
        """The repository: $H2H_REPO, else the one this folder is in, else the read-only mount of the Mac's."""
        cands = [os.environ.get("H2H_REPO", ""), REPO, "/Users/srini/Code/doze-dev/wt-cutover", "/Users/srini/Code/doze-dev/doze-rs"]
        for c in cands:
            if c and os.path.isdir(os.path.join(c, "spikes", "e0-containers")):
                return c
        return REPO

    REPO = _repo()
    DOCKER_CONFIG = "/root/h2h-dockercfg"   # the harness runs as root: never /root/.docker

    def now_ns():
        """The clock tsproxy.py stamps with on Linux (sections.Front runs it with CLOCK_UPTIME_RAW mapped to this)."""
        return time.clock_gettime_ns(time.CLOCK_MONOTONIC)

    def mac_state():
        """The host's load and memory now (/proc/meminfo); the name stays so that every caller is unchanged."""
        return linuxhost.host_state()

    def ps_table():
        """pid -> dict(ppid, nice, cpu seconds, command, comm, exe), from /proc."""
        return linuxhost.proc_table()

    def footprint_of(procs):
        """procs: pid -> role. PSS of each (no `footprint` on Linux). Returns {total_mb, count, procs: [{pid, role, mb}]}."""
        rows = []
        t = ps_table()
        for pid, role in sorted(procs.items()):
            mb = linuxhost.pss_mb(pid)
            if mb is not None:
                rows.append({"pid": pid, "role": role, "mb": round(mb, 1), "nice": t.get(pid, {}).get("nice")})
        return {"total_mb": round(sum(r["mb"] for r in rows), 1), "count": len(rows), "procs": rows}

    def vz_pids_with(marker_dirs, table=None):
        return []

    def _agent_pids(self):
        """Linux: the VM's counterpart is the product's agent (doze-guest, kiri-init); dockerd has none."""
        try:
            return set(self.p.agent_pids())
        except Exception:
            return self.known or set()

    VmWatcher.vm_pids = _agent_pids

    def ensure_docker_config():
        os.makedirs(DOCKER_CONFIG, exist_ok=True)
        p = os.path.join(DOCKER_CONFIG, "config.json")
        cfg = {}
        if os.path.exists(p):
            try:
                cfg = json.load(open(p))
            except Exception:
                cfg = {}
        cfg.setdefault("auths", {})
        # the distribution's plugin directories (compose, buildx) are searched by default
        cfg.pop("cliPluginsExtraDirs", None)
        json.dump(cfg, open(p, "w"), indent=1)
