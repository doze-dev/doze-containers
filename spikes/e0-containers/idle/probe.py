"""probe.py KIND [--warm N] [--idle N] [--gap S]: one hop at a time, warm and after GAP s of nothing, no docker CLI.

KIND:
  echo     a round trip to a second process of ours (a Python echo server on a Unix socket): the Mac-side price of
           waking one more process after idle, with no engine involved
  dial     a fresh stream connection through our helper into the guest: connect to RUN/agent-streams.sock, send a
           hello with a ticket the agent does not know, read its one-line refusal (helper accept, VZ connect, guest
           accept, agent answer, back)
  ping     GET /_ping on our docker.sock (daemon only)            kping: the same on Kiri's socket
  version  GET /version on our docker.sock                         kversion: the same on Kiri's socket
  cliver   launch `docker --version` (the CLI, no socket)          true: launch /usr/bin/true
  exec:CMD ARGS  launch any command (quote it)
  clinone  launch `docker version` against a socket nobody listens on (the CLI up to its first connect, refused)
Results appended to work/probes.jsonl. Waits while the 1-minute load average is 4 or more.
"""
import argparse, json, os, socket, statistics, subprocess, sys, time

ap = argparse.ArgumentParser()
ap.add_argument("kind"); ap.add_argument("--warm", type=int, default=10); ap.add_argument("--idle", type=int, default=10)
ap.add_argument("--gap", type=float, default=12.0); ap.add_argument("--label", default="")
a = ap.parse_args()
E = os.environ; W = E["WORK"]; RUN = E["DOZE_CONTAINERS_RUN"]


def unix(path, payload, until=b"\n"):
    s = socket.socket(socket.AF_UNIX); s.settimeout(10); s.connect(path); s.sendall(payload)
    buf = b""
    while until not in buf:
        c = s.recv(65536)
        if not c:
            break
        buf += c
    s.close(); return buf


def http(path, url):
    return unix(path, f"GET {url} HTTP/1.1\r\nHost: d\r\nConnection: close\r\n\r\n".encode(), b"\r\n\r\n")


echo_srv = None
if a.kind == "echo":
    sp = os.path.join(W, "echo.sock")
    code = ("import socket,os\np=%r\ntry: os.unlink(p)\nexcept OSError: pass\nl=socket.socket(socket.AF_UNIX);l.bind(p);l.listen(8)\n"
            "while True:\n c,_=l.accept();d=c.recv(100);c.sendall(d);c.close()\n") % sp
    echo_srv = subprocess.Popen([sys.executable, "-c", code], start_new_session=True); time.sleep(0.5)

HELLO = b'{"hello":{"proto":1,"peer":"engine","stream":"idle-probe-no-such-ticket"}}\n'
KS = E.get("KIRI_SOCK", "")
ops = {
    "echo": lambda: unix(os.path.join(W, "echo.sock"), b"x\n"),
    "dial": lambda: unix(RUN + "/agent-streams.sock", HELLO),
    "ping": lambda: http(RUN + "/docker.sock", "/_ping"),
    "version": lambda: http(RUN + "/docker.sock", "/version"),
    "kping": lambda: http(KS, "/_ping"),
    "kversion": lambda: http(KS, "/version"),
    "cliver": lambda: subprocess.run(["docker", "--version"], capture_output=True).stdout,
    "true": lambda: subprocess.run(["/usr/bin/true"], capture_output=True).stdout,
    "clinone": lambda: subprocess.run(["docker", "-H", "unix:///tmp/idle-probe-nobody.sock", "version"], capture_output=True).stderr,
}
if a.kind.startswith("exec:"):
    argv = a.kind[5:].split()
    ops[a.kind] = lambda: subprocess.run(argv, capture_output=True).stdout
op = ops[a.kind]


def wait_quiet():
    while os.getloadavg()[0] >= 4.0:
        time.sleep(10)


def one(mode):
    t0 = time.clock_gettime_ns(time.CLOCK_UPTIME_RAW); out = op(); t1 = time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)
    rec = {"kind": a.kind, "label": a.label, "mode": mode, "ms": round((t1 - t0) / 1e6, 2), "load1": round(os.getloadavg()[0], 2),
           "answer": out[:80].decode(errors="replace")}
    open(os.path.join(W, "probes.jsonl"), "a").write(json.dumps(rec) + "\n")
    return rec["ms"]


try:
    wait_quiet(); one("untimed"); one("untimed")
    warm = [one("warm") for _ in range(a.warm)]
    idle = []
    for _ in range(a.idle):
        wait_quiet(); time.sleep(a.gap); idle.append(one(f"idle{a.gap:g}"))
    f = lambda xs: f"median {statistics.median(xs):.2f} worst {max(xs):.2f} ms {[round(x, 1) for x in xs]}"
    print(f"{a.kind} {a.label} | warm {f(warm)}\n    after {a.gap:g} s {f(idle)} | load now {os.getloadavg()[0]:.2f}", flush=True)
finally:
    if echo_srv:
        echo_srv.kill()
