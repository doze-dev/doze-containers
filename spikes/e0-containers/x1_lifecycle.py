#!/usr/bin/env python3
"""X1: what an engine costs in each state, and how fast it comes back.

  A. cold: daemon up, no VM yet. Time the first `alpine true` (VM boot + pull + unpack + run).
  B. warm: N x `alpine true` through the API (create + start + wait).
  C. idle sleep: wait until the VM goes away, note when, then time the first run again (VM wake + run). Repeat R times.

usage: x1_lifecycle.py SOCKET LABEL [N] [R] [DAEMON_PATTERN]
The VM is spotted as a new com.apple.Virtualization.VirtualMachine XPC process that was not there at the start.
"""
import subprocess, sys, time
from lib import *


def vm_pids():
    out = subprocess.run(["ps", "-axo", "pid=,rss=,command="], capture_output=True, text=True).stdout
    r = {}
    for l in out.splitlines():
        if "com.apple.Virtualization.VirtualMachine" in l:
            p = l.split(None, 2)
            r[int(p[0])] = int(p[1]) / 1024.0
    return r


def run_true(sock):
    t0 = time.perf_counter()
    cid = create(sock, "doze-xp-true", "alpine:latest", cmd=["true"])
    t1 = time.perf_counter()
    start(sock, cid)
    api(sock, "POST", f"/containers/{cid}/wait", timeout=60, raw=True)
    t2 = time.perf_counter()
    rm(sock, cid)
    return t1 - t0, t2 - t1, t2 - t0


def main():
    sock, label = sys.argv[1], sys.argv[2]
    n = int(sys.argv[3]) if len(sys.argv) > 3 else 30
    reps = int(sys.argv[4]) if len(sys.argv) > 4 else 3
    daemon = sys.argv[5] if len(sys.argv) > 5 else "kiri daemon"
    out = {"label": label}
    base = set(vm_pids())
    cleanup(sock)
    print(f"[{label}] daemon rss before any VM: {rss_mb(daemon)[0]:.1f} MB; new VMs: 0", flush=True)
    # A. cold
    t0 = time.perf_counter()
    pt = pull(sock, "alpine:latest")
    t1 = time.perf_counter()
    c, s, tot = run_true(sock)
    new = {p: r for p, r in vm_pids().items() if p not in base}
    out["cold"] = {"pull_incl_vm_boot_s": t1 - t0, "first_run_s": tot}
    print(f"[{label}] cold: pull alpine (incl. VM boot + unpack) {1000 * (t1 - t0):.0f} ms; first run {1000 * tot:.0f} ms", flush=True)
    print(f"[{label}] after first run: VM rss {sum(new.values()):.0f} MB; daemon rss {rss_mb(daemon)[0]:.1f} MB", flush=True)
    # B. warm
    creates, starts, tots = [], [], []
    for _ in range(n):
        c, s, tot = run_true(sock)
        creates.append(c); starts.append(s); tots.append(tot)
    out["warm"] = {"create": summarize(creates), "start_to_exit": summarize(starts), "total": summarize(tots)}
    print(line(f"[{label}] warm create", summarize(creates)))
    print(line(f"[{label}] warm start->exit", summarize(starts)))
    print(line(f"[{label}] warm total", summarize(tots)), flush=True)
    # C. idle sleep and wake
    wakes, sleeps = [], []
    for r in range(reps):
        t_idle = time.perf_counter()
        gone = None
        while time.perf_counter() - t_idle < 240:
            time.sleep(1)
            if not {p for p in vm_pids() if p not in base}:
                gone = time.perf_counter() - t_idle
                break
        sleeps.append(gone)
        print(f"[{label}] idle {r + 1}: VM gone after {gone if gone is None else round(gone, 1)} s; daemon rss {rss_mb(daemon)[0]:.1f} MB", flush=True)
        c, s, tot = run_true(sock)
        wakes.append(tot)
        print(f"[{label}] wake {r + 1}: first run after sleep {1000 * tot:.0f} ms (create {1000 * c:.0f}, start->exit {1000 * s:.0f})", flush=True)
    out["sleep_after_s"] = sleeps
    out["wake_run_s"] = wakes
    cleanup(sock)
    save(f"x1_{label}", out)


main()
