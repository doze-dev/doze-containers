#!/usr/bin/env python3
"""X2d: how long must a stopped container sit before its next start gets slow, with the VM running the whole time?

usage: x2d_knee.py SOCKET LABEL [REPS] [service]
"""
import sys, time
from lib import *
from x2_wake_cases import CASES

WAITS = [0.2, 2, 5, 10, 20, 40, 75]


def main():
    sock, label = sys.argv[1], sys.argv[2]
    reps = int(sys.argv[3]) if len(sys.argv) > 3 else 2
    name = sys.argv[4] if len(sys.argv) > 4 else "valkey"
    image, ports, probe, env, cmd = CASES[name]
    port = list(ports.values())[0]
    cleanup(sock)
    pull(sock, image)
    cid = create(sock, f"doze-xp-{name}", image, cmd=cmd, env=env, ports=ports)
    start(sock, cid)
    wait_ready(probe, port)
    out = {}
    for w in WAITS:
        xs = []
        for _ in range(reps):
            stop(sock, cid, t=2)
            time.sleep(w)
            t0 = time.perf_counter()
            start(sock, cid)
            t1 = time.perf_counter()
            wait_ready(probe, port)
            xs.append((t1 - t0, time.perf_counter() - t0))
        out[w] = xs
        print(f"[{label}] {name} idle {w:5.1f} s after stop: start call " + ", ".join(f"{a * 1000:.0f}" for a, b in xs) + " ms; first answer " + ", ".join(f"{b * 1000:.0f}" for a, b in xs) + " ms", flush=True)
    rm(sock, cid, vols=True)
    save(f"x2d_{label}", {str(k): v for k, v in out.items()})


main()
