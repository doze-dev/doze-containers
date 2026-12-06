#!/usr/bin/env python3
"""ports.py: a published port on the Mac, measured. nginx:alpine with `-p 127.0.0.1:18081:80` and the sleep rule
`dev.doze.sleep=3` (frozen after 3 s idle, stopped after 3 more).
  connect-to-first-byte of `GET /`, 10 runs each: hot (the container just served), frozen (4 s idle), asleep (the
  container stopped by the engine, 8 s idle, VM up), and with the VM asleep too (`dzc-test engine stop` after that).
  1 GiB download and small requests per second, through the relay (127.0.0.1) and straight to the VM's address
  (the agent's DNAT), where the Mac can reach it.
The daemon must be running and told to stay."""
import http.client, json, os, socket, statistics, subprocess, sys, time
here = os.path.dirname(os.path.abspath(__file__))
env = dict(os.environ)
for line in subprocess.run(["bash", "-c", f"source {here}/env.sh && env"], capture_output=True, text=True).stdout.splitlines():
    k, _, v = line.partition("=")
    if k.startswith("DOZE_") or k == "DZC": env[k] = v
env["DOCKER_HOST"] = env["DOZE_DOCKER_HOST"]; env["DOZE_CONTAINERS_DAEMON_ARGS"] = "--idle-exit-secs never"
def sh(*a): return subprocess.run(a, capture_output=True, text=True, env=env)
N, PORT = "doze-engine-port", 18081
def first_byte(host="127.0.0.1", port=PORT):
    t = time.perf_counter(); s = socket.create_connection((host, port), timeout=30)
    s.sendall(b"GET / HTTP/1.0\r\nHost: x\r\n\r\n"); b = s.recv(1); ms = (time.perf_counter() - t) * 1000
    assert b == b"H", b
    while s.recv(65536): pass
    s.close(); return ms
def show(name, ms): print(f"{name:34} median {statistics.median(ms):7.1f} ms  worst {max(ms):7.1f} ms  best {min(ms):7.1f} ms  ({len(ms)} runs)", flush=True)
def state():
    out = sh(env["DZC"], "inspect", N).stdout
    return json.loads(out)["container"]["phase"] if out else "?"
def wake_tests():
    sh("docker", "rm", "-f", N)
    r = sh("docker", "run", "-d", "--name", N, "--label", "dev.doze.sleep=3", "-p", f"127.0.0.1:{PORT}:80", "-p", "18082:80", "public.ecr.aws/docker/library/nginx:alpine")
    assert r.returncode == 0, r.stderr
    for _ in range(100):  # nginx's entrypoint takes a moment before it listens: this waits for the server, once
        try: first_byte(); break
        except AssertionError: time.sleep(0.1)
    show("hot", [first_byte() for _ in range(10)])
    frozen = []
    for _ in range(10): time.sleep(4.2); frozen.append(first_byte())
    show("frozen (4 s idle)", frozen)
    asleep = []
    for _ in range(10):
        time.sleep(8); assert state() == "asleep", state(); asleep.append(first_byte())
    show("asleep (container stopped, VM up)", asleep)
    print("   docker ps while asleep:", end=" ", flush=True); time.sleep(8); print(sh("docker", "ps", "--filter", f"name={N}", "--format", "{{.State}} {{.Status}} {{.Label \"dev.doze.state\"}}").stdout.strip(), flush=True)
    cold = []
    for _ in range(10):
        time.sleep(10); assert state() == "asleep", state()  # at most one VM start per 10 s (the Mac's network)
        sh(env["DZC"], "engine", "stop"); assert '"asleep"' in sh(env["DZC"], "engine", "status").stdout
        cold.append(first_byte())
    show("asleep and the VM asleep", cold)
if "throughput" not in sys.argv:
    wake_tests()
# throughput and rate, through the relay and straight to the VM's address
sh("docker", "rm", "-f", N)
r = sh("docker", "run", "-d", "--name", N, "-p", f"127.0.0.1:{PORT}:80", "-p", "18082:80", "public.ecr.aws/docker/library/nginx:alpine")
assert r.returncode == 0, r.stderr
for _ in range(100):
    try: first_byte(); break
    except AssertionError: time.sleep(0.1)
sh("docker", "exec", N, "sh", "-c", "dd if=/dev/zero of=/usr/share/nginx/html/big bs=1M count=1024 2>/dev/null")
vm = None
try:
    lines = open(env["DOZE_CONTAINERS_RUN"] + "/console.log").read().splitlines()
    vm = [l for l in lines if "eth0: " in l][-1].split("eth0: ")[1].split("/")[0]
except Exception as e: print("   no VM address:", e)
def download(host, port):
    t = time.perf_counter(); c = http.client.HTTPConnection(host, port, timeout=30); c.request("GET", "/big"); r = c.getresponse(); n = 0
    while chunk := r.read(1 << 20): n += len(chunk)
    return n / (time.perf_counter() - t) / 1e6, n
def rate(host, port, count=2000):
    t = time.perf_counter()
    for _ in range(count):
        s = socket.create_connection((host, port), timeout=10); s.sendall(b"GET / HTTP/1.0\r\n\r\n")
        while s.recv(65536): pass
        s.close()
    return count / (time.perf_counter() - t)
for name, host, port in [("relay 127.0.0.1", "127.0.0.1", PORT)] + ([("direct to the VM's address", vm, 18082)] if vm else []):
    try:
        first_byte(host, port)
        speeds = [download(host, port) for _ in range(3)]
        print(f"{name:28} 1 GiB download: {', '.join(f'{s:.0f}' for s, _ in speeds)} MB/s ({speeds[0][1]} bytes); {rate(host, port):.0f} requests/s (a connection each)", flush=True)
    except Exception as e:
        print(f"{name:28} failed: {e}", flush=True)
sh("docker", "rm", "-f", N)
