#!/usr/bin/env python3
"""X2i: a timeline of one container start across the host/guest boundary.

The container's entrypoint prints the guest clock (`date +%s.%N`) and then execs valkey-server, which logs its own millisecond
timestamps ("Ready to accept connections"). The guest-to-host clock offset is measured with an exec right before each start. From
that we get, for a start after a given idle gap:
  call -> entrypoint   host start call until the container's first instruction runs (container set-up: rootfs, netns, cgroups)
  entrypoint -> ready  inside the process: valkey-server start-up until it says it is ready
  ready -> host port   from the log line until the host's probe succeeds (relay and polling)

usage: x2i_timeline.py SOCKET LABEL [REPS] [IDLE_S]
"""
import re, sys, time, datetime as dt
from lib import *

IMG = "valkey/valkey:9-alpine"
ENTRY = ["sh", "-c", "cut -d' ' -f1 /proc/uptime; valkey-server --save '' --appendonly no --port 6379 --bind 0.0.0.0 --protected-mode no >/dev/null 2>&1 & until valkey-cli -p 6379 ping 2>/dev/null | grep -q PONG; do :; done; cut -d' ' -f1 /proc/uptime; wait"]


def calibrate(sock, keeper):
    """(host time, guest uptime) pair, so a guest uptime can be mapped onto host time."""
    a = time.time()
    o, e = exec_text(sock, keeper, ["cut", "-d ", "-f1", "/proc/uptime"])
    b = time.time()
    return (a + b) / 2, float(o.strip().splitlines()[-1])


def one(sock, cid, keeper, idle):
    stop(sock, cid, t=1)
    time.sleep(idle)
    h0, u0 = calibrate(sock, keeper)
    t_call = time.time()
    start(sock, cid)
    t_ret = time.time()
    wait_ready(probe_valkey, 16379)
    t_host = time.time()
    time.sleep(0.1)
    logs = demux(api(sock, "GET", f"/containers/{cid}/logs?stdout=1&stderr=1", raw=True))[0]
    nums = [float(l.strip()) for l in logs.splitlines() if re.fullmatch(r"\d+\.\d+", l.strip())]
    if len(nums) < 2:
        return {"call_return": t_ret - t_call, "call_to_entry": None, "entry_to_ready": None, "ready_to_host": None, "total": t_host - t_call}
    ua, ub = nums[-2], nums[-1]
    ha, hb = h0 + (ua - u0), h0 + (ub - u0)
    return {"call_return": t_ret - t_call, "call_to_entry": ha - t_call, "entry_to_ready": hb - ha, "ready_to_host": t_host - hb, "total": t_host - t_call}


def main():
    sock, label = sys.argv[1], sys.argv[2]
    reps = int(sys.argv[3]) if len(sys.argv) > 3 else 5
    idle = float(sys.argv[4]) if len(sys.argv) > 4 else 25
    cleanup(sock); pull(sock, IMG); pull(sock, "alpine:latest")
    keeper = create(sock, "doze-xp-keeper", "alpine:latest", cmd=["sleep", "3600"]); start(sock, keeper)
    cid = create(sock, "doze-xp-valkey", IMG, ports={6379: 16379}, extra={"Entrypoint": ENTRY})
    start(sock, cid); wait_ready(probe_valkey, 16379)
    out = {}
    for gap in (0.2, idle):
        rows = [one(sock, cid, keeper, gap) for _ in range(reps)]
        out[str(gap)] = rows
        f = lambda k: ", ".join("n/a" if r[k] is None else f"{r[k] * 1000:5.0f}" for r in rows)
        print(f"[{label}] idle {gap:5.1f} s")
        print(f"    total (host)         {f('total')}")
        print(f"    start call returns   {f('call_return')}")
        print(f"    call -> entrypoint   {f('call_to_entry')}")
        print(f"    entrypoint -> ready  {f('entry_to_ready')}")
        print(f"    ready -> host port   {f('ready_to_host')}", flush=True)
    rm(sock, cid, vols=True); rm(sock, keeper)
    cleanup(sock)
    save(f"x2i_{label}", out)


main()
