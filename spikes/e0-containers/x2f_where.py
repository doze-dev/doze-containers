#!/usr/bin/env python3
"""X2f: where does the post-idle time go? After an idle gap, start a stopped Valkey container and time, separately:
  - the start call,
  - readiness INSIDE the guest (an exec that loops valkey-cli ping until it answers),
  - readiness at the host's published port.
If the guest is already ready quickly but the host port is late, the delay is in the host/relay path; if the guest itself is late,
it is in the container start or the guest.

usage: x2f_where.py SOCKET LABEL [REPS]
"""
import sys, time
from lib import *

WAITS = [0.2, 20, 45]


def main():
    sock, label = sys.argv[1], sys.argv[2]
    reps = int(sys.argv[3]) if len(sys.argv) > 3 else 3
    image = "valkey/valkey:9-alpine"
    cleanup(sock); pull(sock, image)
    cid = create(sock, "doze-xp-valkey", image, ports={6379: 16379})
    start(sock, cid); wait_ready(probe_valkey, 16379)
    out = {}
    for w in WAITS:
        rows = []
        for _ in range(reps):
            stop(sock, cid, t=2)
            time.sleep(w)
            t0 = time.perf_counter()
            start(sock, cid)
            t1 = time.perf_counter()
            exec_text(sock, cid, ["sh", "-c", "until valkey-cli -p 6379 ping 2>/dev/null | grep -q PONG; do :; done"], timeout=30)
            t2 = time.perf_counter()
            wait_ready(probe_valkey, 16379)
            t3 = time.perf_counter()
            rows.append((t1 - t0, t2 - t0, t3 - t0))
        out[w] = rows
        print(f"[{label}] idle {w:5.1f} s: " + " | ".join(f"start {a * 1000:4.0f}  guest ready {b * 1000:4.0f}  host port {c * 1000:4.0f}" for a, b, c in rows), flush=True)
    rm(sock, cid, vols=True)
    save(f"x2f_{label}", {str(k): v for k, v in out.items()})


main()
