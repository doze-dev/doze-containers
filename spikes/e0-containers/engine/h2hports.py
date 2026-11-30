"""h2hports.py [PORT]: the head-to-head's published-port rows (spikes/e0-containers/h2h, imported read-only:
first byte, requests/s with a connection each 8 at once, a 64 MiB download) against this engine, and the same
against the VM's own address (the floor a relay can reach). nginx is started here as doze-engine-h2hports.
Run with env.sh sourced. Load: one client at a time, 8 threads for the requests/s row."""
import os, statistics, subprocess, sys, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "h2h"))
from common import first_byte_ms          # noqa: E402
import sections                            # noqa: E402

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 18095
N = "doze-engine-h2hports"
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
sh("docker", "rm", "-f", N)
sh("docker", "run", "-d", "--name", N, "-p", f"{PORT}:80", "public.ecr.aws/nginx/nginx:alpine")
for _ in range(100):
    try:
        first_byte_ms(PORT); break
    except (OSError, RuntimeError):
        time.sleep(0.1)
sh("docker", "exec", N, "sh", "-c", "dd if=/dev/zero of=/usr/share/nginx/html/big bs=1M count=64 2>/dev/null")
vm = sh("docker", "exec", N, "sh", "-c", "ip -4 addr show eth0 | sed -n 's/.*inet \\([0-9.]*\\).*/\\1/p'").stdout.strip()
print(sh("uptime").stdout.strip(), flush=True)
for _ in range(5): first_byte_ms(PORT)
fb = [first_byte_ms(PORT) for _ in range(100)]
print(f"first byte (100): median {statistics.median(fb):.2f} ms, 95th {sorted(fb)[94]:.2f} ms", flush=True)
for i in range(3):
    rps, bad = sections._rps(PORT, 2000)
    print(f"requests/s (2000, 8 at once): {rps:.0f} {bad}", flush=True)
for i in range(3):
    mbs, n = sections._download(PORT)
    print(f"64 MiB download: {mbs:.0f} MB/s", flush=True)
print(sh("uptime").stdout.strip(), flush=True)
sh("docker", "rm", "-f", N)
