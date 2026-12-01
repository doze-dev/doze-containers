#!/usr/bin/env python3
"""holes.py DOCKER_HOST N: the h2h's 1 GiB write with fsync (FILES_JS seqw) on a named volume, alternating:
'reused' = right after the previous 1 GiB was read and deleted (no trim between: its blocks still allocated on the
Mac), 'holes' = the same after an explicit fstrim (the image has holes where it writes). MiB/s."""
import json, os, re, statistics as st, subprocess, sys, time
H2H = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../h2h")
JS = re.search(r'FILES_JS = r"""(.*?)"""', open(os.path.join(H2H, "sections.py")).read(), re.S).group(1)
host, n = sys.argv[1], int(sys.argv[2]); env = dict(os.environ, DOCKER_HOST=host)
d = lambda *a: subprocess.run(["docker", *a], env=env, capture_output=True, text=True)
d("rm", "-f", "hb"); d("volume", "rm", "-f", "hb")
d("run", "-d", "--privileged", "--name", "hb", "-v", "hb:/v", "public.ecr.aws/docker/library/node:22-alpine", "sleep", "3600")
op = lambda *a: json.loads(d("exec", "hb", "node", "-e", JS, *a).stdout.strip().splitlines()[-1])
op("seqw", "/v", "1024"); op("seqr", "/v")
res = {"reused": [], "holes": []}
for i in range(n):
    for kind in ("reused", "holes") if i % 2 == 0 else ("holes", "reused"):
        if kind == "holes":
            d("exec", "hb", "fstrim", "/v")
        w = op("seqw", "/v", "1024")["seqw_ms"]; op("seqr", "/v")
        res[kind].append(round(1024 / (w / 1000), 1))
d("rm", "-f", "hb"); d("volume", "rm", "-f", "hb")
for k, xs in res.items():
    print(k, "median", st.median(xs), xs)
