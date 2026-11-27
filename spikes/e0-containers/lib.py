"""Tiny harness for the Doze Containers experiments. Standard library only.

Talks to any Docker-compatible engine over its unix socket, so the docker CLI's own start-up time (15 to 30 ms) is not in
the numbers. Every container it makes is named doze-xp-* and labelled dev.doze.xp=1, so cleanup never touches anything else.
"""
import http.client, json, os, socket, statistics, struct, subprocess, sys, time, urllib.parse

LABEL = "dev.doze.xp"


class Unix(http.client.HTTPConnection):
    def __init__(self, path, timeout=120):
        super().__init__("localhost", timeout=timeout)
        self.path = path

    def connect(self):
        s = socket.socket(socket.AF_UNIX)
        s.settimeout(self.timeout)
        s.connect(self.path)
        self.sock = s


def api(sock, method, path, body=None, timeout=120, raw=False):
    c = Unix(sock, timeout)
    h = {}
    data = None
    if body is not None:
        data = json.dumps(body)
        h["Content-Type"] = "application/json"
    c.request(method, path, data, h)
    r = c.getresponse()
    out = r.read()
    c.close()
    if r.status >= 400:
        raise RuntimeError(f"{method} {path} -> {r.status} {out[:300]!r}")
    if raw:
        return out
    return json.loads(out) if out and out[:1] in b"{[" else out


def have_image(sock, ref):
    try:
        api(sock, "GET", "/images/" + urllib.parse.quote(ref, safe="/:") + "/json")
        return True
    except RuntimeError:
        return False


def pull(sock, ref):
    if have_image(sock, ref):
        return 0.0
    repo, _, tag = ref.partition(":")
    t = time.perf_counter()
    api(sock, "POST", f"/images/create?fromImage={urllib.parse.quote(repo, safe='/')}&tag={tag or 'latest'}", timeout=900, raw=True)
    return time.perf_counter() - t


def create(sock, name, image, cmd=None, env=None, ports=None, binds=None, volumes=None, mem=None, extra=None, privileged=False, cap_add=None):
    hc = {"PortBindings": {}, "Binds": binds or []}
    if cap_add:
        hc["CapAdd"] = cap_add
        hc["SecurityOpt"] = ["seccomp=unconfined"]
    if privileged:
        hc["Privileged"] = True
    exposed = {}
    for cport, hport in (ports or {}).items():
        exposed[f"{cport}/tcp"] = {}
        hc["PortBindings"][f"{cport}/tcp"] = [{"HostIp": "127.0.0.1", "HostPort": str(hport)}]
    if mem:
        hc["Memory"] = mem
    body = {"Image": image, "Labels": {LABEL: "1"}, "ExposedPorts": exposed, "HostConfig": hc, "Env": env or []}
    if cmd:
        body["Cmd"] = cmd
    if extra:
        body.update(extra)
    r = api(sock, "POST", "/containers/create?name=" + name, body)
    return r["Id"]


def start(sock, cid):
    api(sock, "POST", f"/containers/{cid}/start")


def stop(sock, cid, t=3):
    try:
        api(sock, "POST", f"/containers/{cid}/stop?t={t}", timeout=60)
    except RuntimeError:
        pass


def rm(sock, cid, vols=False):
    try:
        api(sock, "DELETE", f"/containers/{cid}?force=true&v={'true' if vols else 'false'}", timeout=60)
    except RuntimeError:
        pass


def cleanup(sock):
    flt = urllib.parse.quote(json.dumps({"label": [LABEL + "=1"]}))
    for c in api(sock, "GET", f"/containers/json?all=true&filters={flt}"):
        rm(sock, c["Id"], vols=True)


def exec_run(sock, cid, cmd, timeout=300):
    e = api(sock, "POST", f"/containers/{cid}/exec", {"Cmd": cmd, "AttachStdout": True, "AttachStderr": True})
    out = api(sock, "POST", f"/exec/{e['Id']}/start", {"Detach": False, "Tty": False}, timeout=timeout, raw=True)
    return out


# ---------------------------------------------------------------- readiness probes (tcp on the published port)

def _tcp(port, send=None, expect=None, t=0.5):
    try:
        s = socket.create_connection(("127.0.0.1", port), timeout=t)
    except OSError:
        return False
    try:
        if send is None:
            return True
        s.settimeout(t)
        s.sendall(send)
        d = s.recv(64)
        return expect(d) if expect else bool(d)
    except OSError:
        return False
    finally:
        s.close()


def probe_tcp(port):
    return _tcp(port)


def probe_valkey(port):
    return _tcp(port, b"PING\r\n", lambda d: d.startswith(b"+PONG"))


def probe_http(port, path="/"):
    return _tcp(port, f"GET {path} HTTP/1.0\r\nHost: x\r\n\r\n".encode(), lambda d: d.startswith(b"HTTP/1") and b" 200" in d[:16])


def probe_pg(port):
    # StartupMessage, protocol 3.0, user=postgres database=postgres. 'R' = the server accepted the session (ready);
    # 'E' = still starting up.
    params = b"user\x00postgres\x00database\x00postgres\x00\x00"
    msg = struct.pack("!II", 8 + len(params), 196608) + params
    return _tcp(port, msg, lambda d: d[:1] == b"R")


def wait_ready(probe, port, timeout=90, interval=0.002):
    t0 = time.perf_counter()
    while time.perf_counter() - t0 < timeout:
        if probe(port):
            return time.perf_counter() - t0
        time.sleep(interval)
    raise TimeoutError(f"not ready after {timeout}s")


# ---------------------------------------------------------------- stats

def summarize(xs):
    xs = sorted(xs)
    n = len(xs)
    q = lambda p: xs[min(n - 1, int(round(p * (n - 1))))]
    return {"n": n, "min": xs[0], "p50": statistics.median(xs), "p90": q(0.9), "p99": q(0.99), "max": xs[-1], "mean": statistics.fmean(xs)}


def ms(x):
    return f"{x * 1000:8.1f}"


def line(label, st):
    return f"{label:34s} n={st['n']:3d}  min {ms(st['min'])}  p50 {ms(st['p50'])}  p90 {ms(st['p90'])}  max {ms(st['max'])}  ms"


def save(name, obj):
    d = os.path.join(os.path.dirname(os.path.abspath(__file__)), "results")
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, name + ".json"), "w") as f:
        json.dump(obj, f, indent=1)


def rss_mb(pattern):
    """Sum of resident memory (MB) of processes whose command matches the pattern (ps -axo rss,command)."""
    out = subprocess.run(["ps", "-axo", "rss=,command="], capture_output=True, text=True).stdout
    tot, n = 0, 0
    for l in out.splitlines():
        parts = l.strip().split(None, 1)
        if len(parts) == 2 and pattern in parts[1]:
            tot += int(parts[0])
            n += 1
    return tot / 1024.0, n


def demux(raw):
    """Docker's multiplexed exec/attach stream -> (stdout, stderr) text."""
    o, e, i = b"", b"", 0
    while i + 8 <= len(raw):
        kind, size = raw[i], struct.unpack("!I", raw[i + 4:i + 8])[0]
        chunk = raw[i + 8:i + 8 + size]
        if kind == 2:
            e += chunk
        else:
            o += chunk
        i += 8 + size
    return o.decode(errors="replace"), e.decode(errors="replace")


def exec_text(sock, cid, cmd, timeout=600):
    return demux(exec_run(sock, cid, cmd, timeout))


def _etime_s(e):
    e = e.strip()
    d = 0
    if "-" in e:
        d, e = e.split("-")
        d = int(d)
    p = [int(x) for x in e.split(":")]
    while len(p) < 3:
        p.insert(0, 0)
    return d * 86400 + p[0] * 3600 + p[1] * 60 + p[2]


def engine_vms(daemon_pattern="kiri daemon"):
    """pid -> rss MB of Virtualization XPC processes that started after the engine's daemon did (so: its VM, not Colima's)."""
    out = subprocess.run(["ps", "-axo", "pid=,etime=,rss=,command="], capture_output=True, text=True).stdout
    rows = []
    for l in out.splitlines():
        p = l.split(None, 3)
        if len(p) == 4:
            rows.append((int(p[0]), _etime_s(p[1]), int(p[2]) / 1024.0, p[3]))
    d = [r for r in rows if daemon_pattern in r[3] and "ps -axo" not in r[3]]
    if not d:
        return {}
    age = max(r[1] for r in d)
    return {r[0]: r[2] for r in rows if "com.apple.Virtualization.VirtualMachine" in r[3] and r[1] < age}


def footprint_mb(pid):
    """Physical footprint of a process in MB (what the machine really holds, compressed pages included). ps's RSS understates a VM."""
    import re
    out = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout
    m = re.search(r"Footprint: ([\d.]+) (KB|MB|GB)", out)
    if not m:
        return 0.0
    v = float(m.group(1))
    return v * 1024 if m.group(2) == "GB" else (v / 1024 if m.group(2) == "KB" else v)
