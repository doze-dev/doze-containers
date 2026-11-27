#!/usr/bin/env python3
"""X2b: the same services, woken while the engine's VM is asleep. This is what a Doze container pays for a request that
arrives after everything has been idle: VM boot + container start + the app's own start-up.

For each service: create once, start once (data init), stop; then R times: wait for the VM to disappear, start the stopped
container, time it to the first protocol-level answer.

usage: x2b_asleep.py SOCKET LABEL [R] [only,list]
"""
import os, subprocess, sys, time
from lib import *
from x2_wake_cases import CASES


def vms():
    return set(engine_vms())


def main():
    sock, label = sys.argv[1], sys.argv[2]
    reps = int(sys.argv[3]) if len(sys.argv) > 3 else 3
    only = sys.argv[4].split(",") if len(sys.argv) > 4 else list(CASES)
    base = set()
    out = {"label": label, "cases": {}}
    cleanup(sock)
    for name in only:
        image, ports, probe, env, cmd = CASES[name]
        port = list(ports.values())[0]
        pull(sock, image)
        cid = create(sock, f"doze-xp-{name}", image, cmd=cmd, env=env, ports=ports)
        start(sock, cid)
        wait_ready(probe, port)
        stop(sock, cid, t=2)
        ts, calls = [], []
        for r in range(reps):
            t0 = time.perf_counter()
            fixed = float(os.environ.get("FIXED_WAIT", "0"))
            if fixed:
                time.sleep(fixed)
            else:
                while vms() - base:
                    if time.perf_counter() - t0 > 240:
                        break
                    time.sleep(1)
            idle = time.perf_counter() - t0
            vm_mb = sum(engine_vms().values())
            a = time.perf_counter()
            start(sock, cid)
            b = time.perf_counter()
            wait_ready(probe, port, timeout=60)
            c = time.perf_counter()
            ts.append(c - a)
            calls.append(b - a)
            print(f"[{label}] {name} asleep-wake {r + 1}: start call {1000 * (b - a):.0f} ms, first answer {1000 * (c - a):.0f} ms (waited {idle:.0f} s; VM process holds {vm_mb:.0f} MB)", flush=True)
            stop(sock, cid, t=2)
        out["cases"][name] = {"answer_s": ts, "start_call_s": calls}
        rm(sock, cid, vols=True)
    cleanup(sock)
    save(f"x2b_{label}", out)


main()
