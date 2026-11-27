#!/usr/bin/env python3
"""X4: memory. Resident size of the daemon and the VM process at each step, and whether memory comes back.

usage: x4_memory.py SOCKET LABEL [DAEMON_PATTERN]
New com.apple.Virtualization.VirtualMachine processes (not there at the start) are taken to be this engine's VM.
"""
import subprocess, sys, time
from lib import *


def vms():
    return engine_vms()


def main():
    sock, label = sys.argv[1], sys.argv[2]
    daemon = sys.argv[3] if len(sys.argv) > 3 else "kiri daemon"
    base = set()
    cleanup(sock)
    pull(sock, "alpine:latest")
    pull(sock, "node:22-alpine")
    rows = []

    def sample(step, wait=3):
        time.sleep(wait)
        pids = [p for p in vms() if p not in base]
        v = sum(footprint_mb(p) for p in pids)
        d = rss_mb(daemon)[0]
        rows.append((step, d, v))
        print(f"[{label}] {step:44s} daemon rss {d:6.1f} MB   VM footprint {v:8.1f} MB", flush=True)

    sample("start: nothing running", 1)
    ids = [create(sock, f"doze-xp-s{i}", "alpine:latest", cmd=["sleep", "3600"]) for i in range(10)]
    for c in ids:
        start(sock, c)
    sample("10 idle alpine containers")
    big = create(sock, "doze-xp-big", "node:22-alpine", cmd=["node", "-e", "const b=Buffer.alloc(1.5e9,1);setTimeout(()=>{},600000)"])
    start(sock, big)
    sample("+ one container holding 1.5 GB", 6)
    stop(sock, big, t=1)
    rm(sock, big)
    sample("1.5 GB container stopped, +3 s", 3)
    sample("... +30 s", 30)
    sample("... +60 s", 30)
    for c in ids:
        rm(sock, c)
    sample("all containers removed, +5 s", 5)
    sample("... +30 s", 25)
    t = time.perf_counter()
    while time.perf_counter() - t < 150:
        if not {p for p in vms() if p not in base}:
            break
        time.sleep(2)
    sample("after idle sleep", 1)
    save(f"x4_{label}", {"label": label, "rows": rows})


main()
