#!/usr/bin/env python3
"""trace-hops.py < journal: the daemon's request trace (DOZE_CONTAINERS_TRACE=1, `trace-run.sh`) split per run of
`docker run --rm alpine true`: each run starts at its `POST .../containers/create`. For each hop (an agent request,
or a Docker API request that is not a hijacked stream) the median and the worst over the runs, in ms; and each run's
span from the create's start to the last traced request's end. Standard library only."""
import re
import statistics
import sys

LINE = re.compile(r"trace\s+(\d+) us \+\s*(\d+) us (.*)")
runs = []
for raw in sys.stdin:
    m = LINE.search(raw)
    if not m:
        continue
    start, dur, what = int(m.group(1)), int(m.group(2)), m.group(3).strip()
    what = re.sub(r"/v1\.\d+", "", what)
    what = re.sub(r"/containers/[0-9a-f]{12,64}", "/containers/ID", what)
    what = re.sub(r"\?.*", "", what) if what.startswith("http") else what
    if what.startswith("http POST /containers/create"):
        runs.append([])
    # a line is printed when its request ends: one that began before this run's create is the last run's
    if runs and (not runs[-1] or start >= runs[-1][0][0]):
        runs[-1].append((start, dur, what))
    elif len(runs) > 1:
        runs[-2].append((start, dur, what))
skip = (len(runs) > 1 and "--keep-first" not in sys.argv)
if skip:
    runs = runs[1:]   # the first run after the daemon's start is not warm
hops = {}
spans = []
for run in runs:
    t0 = run[0][0]
    ends = [s + d for s, d, w in run if "/wait" in w] or [max(s + d for s, d, _ in run)]
    spans.append((max(ends) - t0) / 1000)
    seen = {}
    for s, d, w in run:
        seen[w] = seen.get(w, 0) + d
    for w, d in seen.items():
        hops.setdefault(w, []).append(d / 1000)
print(f"runs: {len(runs)}; span create -> wait answered: median {statistics.median(spans):.2f} ms, "
      f"worst {max(spans):.2f} ms")
for w in sorted(hops, key=lambda w: -statistics.median(hops[w])):
    v = hops[w]
    print(f"  {statistics.median(v):7.2f} ms (worst {max(v):7.2f}, n={len(v)})  {w}")
