#!/usr/bin/env python3
"""X2c: is the slow wake after VM sleep the VM boot, or the guest's empty page cache?

With the VM awake: start a stopped service (warm), then stop it, drop the guest's page, dentry and inode caches from a
privileged helper container, and start it again (cold cache, VM already booted). Compare.

usage: x2c_cache.py SOCKET LABEL [N] [only,list]
"""
import sys, time
from lib import *
from x2_wake_cases import CASES


def drop_caches(sock):
    cid = create(sock, "doze-xp-drop", "alpine:latest", cmd=["sh", "-c", "sync; echo 3 > /proc/sys/vm/drop_caches; echo dropped"], privileged=True)
    start(sock, cid)
    api(sock, "POST", f"/containers/{cid}/wait", timeout=60, raw=True)
    logs = api(sock, "GET", f"/containers/{cid}/logs?stdout=1&stderr=1", raw=True)
    rm(sock, cid)
    return b"dropped" in logs


def main():
    sock, label = sys.argv[1], sys.argv[2]
    n = int(sys.argv[3]) if len(sys.argv) > 3 else 8
    only = sys.argv[4].split(",") if len(sys.argv) > 4 else ["valkey", "postgres", "node"]
    out = {"label": label, "cases": {}}
    cleanup(sock)
    pull(sock, "alpine:latest")
    for name in only:
        image, ports, probe, env, cmd = CASES[name]
        port = list(ports.values())[0]
        pull(sock, image)
        cid = create(sock, f"doze-xp-{name}", image, cmd=cmd, env=env, ports=ports)
        start(sock, cid)
        wait_ready(probe, port)
        warm, cold = [], []
        for _ in range(n):
            stop(sock, cid, t=2)
            time.sleep(0.2)
            t = time.perf_counter(); start(sock, cid); wait_ready(probe, port); warm.append(time.perf_counter() - t)
            stop(sock, cid, t=2)
            ok = drop_caches(sock)
            t = time.perf_counter(); start(sock, cid); wait_ready(probe, port); cold.append(time.perf_counter() - t)
        out["cases"][name] = {"warm": summarize(warm), "cold_cache": summarize(cold), "drop_ok": ok}
        print(line(f"{name} warm cache", summarize(warm)))
        print(line(f"{name} caches dropped (drop ok={ok})", summarize(cold)), flush=True)
        rm(sock, cid, vols=True)
    cleanup(sock)
    save(f"x2c_{label}", out)


main()
