#!/usr/bin/env python3
"""copybench.py DOCKER_HOST N [OUT.jsonl] [LABEL]: the h2h's "copy 20,000 files bind -> volume (once)" row N times, each
as the h2h has it: the guest's caches dropped first (so the bind tree is read cold in the guest, as in the h2h's
first touch), a new node container with the fixture tree bound at /b and a new named volume at /v, `ls` of the tree,
then `rm -rf /v/tree && cp -a /b/tree /v/tree` timed through `docker exec`. The volume is removed after each. Waits
for a 1-min load under 4 before each."""
import json, os, subprocess, sys, time
R = "public.ecr.aws/docker/library"
NODE, ALP = f"{R}/node:22-alpine", f"{R}/alpine:3.20"
BASE = os.environ.get("FB_FIXTURES", os.path.expanduser("~/.doze-engine-dev/storage-fixtures"))
host, n = sys.argv[1], int(sys.argv[2])
out = sys.argv[3] if len(sys.argv) > 3 else None
label = sys.argv[4] if len(sys.argv) > 4 else ""
env = dict(os.environ, DOCKER_HOST=host)
d = lambda *a: subprocess.run(["docker", *a], env=env, capture_output=True, text=True, timeout=600)
def load_ok():
    while float(subprocess.run(["sysctl", "-n", "vm.loadavg"], capture_output=True, text=True).stdout.split()[1]) >= 4:
        time.sleep(5)
xs = []
for i in range(n):
    d("rm", "-f", "cb"); d("volume", "rm", "-f", "cb")
    d("run", "--rm", "--privileged", ALP, "sh", "-c", "sync; echo 3 > /proc/sys/vm/drop_caches")
    load_ok()
    d("volume", "create", "cb")
    p = d("run", "-d", "--name", "cb", "-v", f"{BASE}:/b", "-v", "cb:/v", NODE, "sleep", "3600")
    assert p.returncode == 0, p.stderr
    d("exec", "cb", "sh", "-c", "ls /b/tree/node_modules | wc -l")
    t = time.perf_counter(); p = d("exec", "cb", "sh", "-c", "rm -rf /v/tree && cp -a /b/tree /v/tree"); ms = (time.perf_counter() - t) * 1000
    assert p.returncode == 0, p.stderr
    xs.append(round(ms, 1)); print(label, i, round(ms, 1), flush=True)
    d("rm", "-f", "cb"); d("volume", "rm", "-f", "cb")
    if out:
        open(out, "a").write(json.dumps({"label": label, "i": i, "ms": round(ms, 1), "t": time.time()}) + "\n")
s = sorted(xs); print(label, "median", s[len(s) // 2] if len(s) % 2 else (s[len(s)//2-1] + s[len(s)//2]) / 2, "all", xs)
