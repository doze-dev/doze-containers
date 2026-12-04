"""lostexit.py [N]: the hang seen once at 22:10 (a `docker run --rm alpine true` whose exit was never recorded),
tried N times (default 200) right after a fresh boot: the VM is stopped, then one run, at most one VM start every
10 s. A run not done in 30 s is a hang: its container's state and the daemon's log tail are printed, and the run
is killed. Run with env.sh sourced and the daemon with --no-net (no network device: no vmenet)."""
import os, subprocess, sys, time

env = os.environ; N = int(sys.argv[1]) if len(sys.argv) > 1 else 200
IMG = "public.ecr.aws/docker/library/alpine:3.20"
sh = lambda *a, **k: subprocess.run(list(a), capture_output=True, text=True, **k)
print(sh("uptime").stdout.strip(), flush=True)
hangs, slow = 0, []
for i in range(N):
    began = time.time()
    sh(env["DZC"], "engine", "stop")
    t = time.time()
    try:
        r = sh("docker", "run", "--rm", IMG, "true", timeout=30)
        took = time.time() - t; slow.append(took)
        if r.returncode:
            print(f"{i}: failed {r.stderr.strip()[-200:]}", flush=True)
    except subprocess.TimeoutExpired:
        hangs += 1
        print(f"{i}: HANG at {time.strftime('%H:%M:%S')}", flush=True)
        print(sh("docker", "ps", "-a", "--format", "{{.ID}} {{.Status}} {{.Command}}").stdout, flush=True)
        print(sh("tail", "-5", os.environ.get("DOZE_CONTAINERS_LOG", os.environ["DOZE_CONTAINERS_RUN"] + "/daemon.log")).stdout, flush=True)
        sh("docker", "rm", "-f", *sh("docker", "ps", "-aq").stdout.split())
    time.sleep(max(0, 10 - (time.time() - began)))
slow.sort()
print(f"runs {N}, hangs {hangs}, cold run median {slow[len(slow)//2]*1000:.0f} ms, 95th {slow[int(len(slow)*0.95)]*1000:.0f} ms", flush=True)
print(sh("uptime").stdout.strip(), flush=True)
