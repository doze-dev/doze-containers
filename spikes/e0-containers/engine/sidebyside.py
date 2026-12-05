"""sidebyside.py RUNS DLS (the two engines' sockets are in P below): Doze and Kiri, interleaved run by run so that both see the same load, with the
head-to-head's own functions: requests/s (2,000, a connection each, 8 at once), the 1 GiB download, first byte."""
import os, statistics, subprocess, sys, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "h2h"))
import sections
from common import first_byte_ms

RUNS, DLS = int(sys.argv[1]), int(sys.argv[2])
P = {"doze": ("unix:///tmp/dzp-501/docker.sock", 18096), "kiri": ("unix:///tmp/dzp-501/kiri.sock", 18097)}


def docker(host, *a):
    return subprocess.run(["docker", *a], capture_output=True, text=True, env={**os.environ, "DOCKER_HOST": host})


for name, (host, port) in P.items():
    docker(host, "rm", "-f", "sbs-nginx")
    docker(host, "run", "-d", "--name", "sbs-nginx", "-p", f"{port}:80", "public.ecr.aws/nginx/nginx:alpine")
    for _ in range(100):
        try:
            first_byte_ms(port); break
        except Exception:
            time.sleep(0.1)
    docker(host, "exec", "sbs-nginx", "sh", "-c", "dd if=/dev/zero of=/usr/share/nginx/html/big bs=1M count=1024 2>/dev/null")
print(subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
res = {n: {"rps": [], "dl": [], "fb": []} for n in P}
for i in range(RUNS):
    line = []
    for name, (_, port) in P.items():
        rps, bad = sections._rps(port, 2000)
        res[name]["rps"].append(rps)
        line.append(f"{name} {rps:6.0f}{' ' + bad if bad else ''}")
    print(f"run {i + 1:2}: " + " | ".join(line), flush=True)
for i in range(DLS):
    line = []
    for name, (_, port) in P.items():
        mbs, n = sections._download(port)
        res[name]["dl"].append(mbs)
        line.append(f"{name} {mbs:6.0f} MB/s{'' if n == 1 << 30 else f' got {n}'}")
    print(f"download {i + 1}: " + " | ".join(line), flush=True)
for name, (_, port) in P.items():
    for _ in range(5):
        first_byte_ms(port)
for _ in range(100):
    for name, (_, port) in P.items():
        res[name]["fb"].append(first_byte_ms(port))
for name in P:
    r = res[name]
    print(f"{name}: requests/s median {statistics.median(r['rps']):.0f} min {min(r['rps']):.0f} max {max(r['rps']):.0f}; "
          f"download median {statistics.median(r['dl']):.0f} MB/s (worst {min(r['dl']):.0f}); "
          f"first byte median {statistics.median(r['fb']):.3f} ms (95th {sorted(r['fb'])[94]:.3f}, worst {max(r['fb']):.3f})")
print(subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip(), flush=True)
for name, (host, port) in P.items():
    docker(host, "rm", "-f", "sbs-nginx")
