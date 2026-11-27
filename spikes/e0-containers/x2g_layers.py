#!/usr/bin/env python3
"""X2g: after an idle gap (VM running), which operation is slow? exec into a running container, a fresh alpine run, or the start
of a stopped container?

usage: x2g_layers.py SOCKET LABEL
"""
import sys, time
from lib import *

WAITS = [0.2, 20, 45]


def t(f):
    a = time.perf_counter(); f(); return (time.perf_counter() - a) * 1000


def main():
    sock, label = sys.argv[1], sys.argv[2]
    cleanup(sock); pull(sock, "alpine:latest")
    keep = create(sock, "doze-xp-keeper", "alpine:latest", cmd=["sleep", "3600"]); start(sock, keep)
    sleeper = create(sock, "doze-xp-sleeper", "alpine:latest", cmd=["sleep", "3600"]); start(sock, sleeper); stop(sock, sleeper, t=1)
    out = {}
    for w in WAITS:
        time.sleep(w)
        ex = [t(lambda: exec_text(sock, keep, ["true"])) for _ in range(3)]
        def fresh():
            c = create(sock, "doze-xp-fresh", "alpine:latest", cmd=["true"]); start(sock, c)
            api(sock, "POST", f"/containers/{c}/wait", timeout=30, raw=True); rm(sock, c)
        fr = [t(fresh) for _ in range(2)]
        st = t(lambda: start(sock, sleeper)); stop(sock, sleeper, t=1)
        out[w] = {"exec": ex, "fresh": fr, "start_stopped": st}
        print(f"[{label}] idle {w:5.1f} s: exec true " + ", ".join(f"{x:.0f}" for x in ex) + " ms | fresh alpine run " + ", ".join(f"{x:.0f}" for x in fr) + f" ms | start a stopped container {st:.0f} ms", flush=True)
    cleanup(sock)
    save(f"x2g_{label}", {str(k): v for k, v in out.items()})


main()
