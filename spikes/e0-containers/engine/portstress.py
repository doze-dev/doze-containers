"""portstress.py [RUNS]: h2h's requests/s row repeated (2,000 requests a run, a new connection each, 8 at once, its
own `_rps`), RUNS times back to back (default 25 = 50,000 connections) against nginx published on PORT, with the
Mac's TCP sockets in TIME_WAIT towards the VM and the daemon's descriptors and threads counted after each run.
The rate must not fall. Run with env.sh sourced; the daemon at nice 0."""
import os, subprocess, sys, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "h2h"))
import sections  # noqa: E402
from common import first_byte_ms  # noqa: E402

RUNS = int(sys.argv[1]) if len(sys.argv) > 1 else 25
PORT, N = 18096, "doze-engine-portstress"
env = os.environ
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
sh("docker", "rm", "-f", N)
sh("docker", "run", "-d", "--name", N, "-p", f"{PORT}:80", "public.ecr.aws/nginx/nginx:alpine")
for _ in range(100):
    try:
        first_byte_ms(PORT); break
    except (OSError, RuntimeError):
        time.sleep(0.1)
LINUX = sys.platform.startswith("linux")
daemon = (sh("pgrep", "-f", "doze-containers[d]( |$)") if LINUX else
          sh("pgrep", "-f", "doze-containers[d] .*--run " + env["DOZE_CONTAINERS_RUN"] + "( |$)")).stdout.split()[0]
print(sh("uptime").stdout.strip(), flush=True)
rates = []
for i in range(RUNS):
    rps, bad = sections._rps(PORT, 2000)
    rates.append(rps)
    if LINUX:
        # On a Linux host the engine carries each connection to the container's address on its own bridge.
        tw = sum(1 for l in sh("ss", "-tan", "state", "time-wait").stdout.splitlines()[1:])
        fds = len(os.listdir(f"/proc/{daemon}/fd"))
        threads = len(os.listdir(f"/proc/{daemon}/task"))
    else:
        tw = sum(1 for l in sh("netstat", "-an", "-p", "tcp").stdout.splitlines() if "TIME_WAIT" in l and "192.168.64." in l)
        fds = len(sh("lsof", "-p", daemon).stdout.splitlines())
        threads = len(sh("ps", "-M", "-p", daemon).stdout.splitlines()) - 1
    print(f"run {i + 1:2}: {rps:6.0f} req/s {bad} | sockets in TIME_WAIT {tw:5} | daemon fds {fds} threads {threads}", flush=True)
print(f"min {min(rates):.0f}, max {max(rates):.0f} req/s over {RUNS * 2000} connections; last 5 median {sorted(rates[-5:])[2]:.0f}")
sh("docker", "rm", "-f", N)
print(sh("uptime").stdout.strip(), flush=True)
