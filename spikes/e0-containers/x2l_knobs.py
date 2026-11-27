#!/usr/bin/env python3
"""X2l: flip guest-kernel memory settings at runtime and see whether the post-idle Valkey start penalty moves.
Each setting: apply (from a privileged helper container, sysfs is per-VM), then restart Valkey 3x after 25 s idle.
usage: x2l_knobs.py SOCKET [IDLE_S]
"""
import sys, time
from lib import *

IMG = "valkey/valkey:9-alpine"
sock = sys.argv[1]; idle = float(sys.argv[2]) if len(sys.argv) > 2 else 25
cleanup(sock); pull(sock, IMG); pull(sock, "alpine:latest")
helper = create(sock, "doze-xp-knobhelper", "alpine:latest", cmd=["sleep", "7200"], privileged=True); start(sock, helper)
def sh(c): return exec_text(sock, helper, ["sh", "-c", c])[0].strip()
print("defaults:", sh("echo THP=$(cat /sys/kernel/mm/transparent_hugepage/enabled) zswap=$(cat /sys/module/zswap/parameters/enabled 2>&1) reporting_order=$(cat /sys/module/page_reporting/parameters/page_reporting_order) pagesize=$(getconf PAGESIZE) swappiness=$(cat /proc/sys/vm/swappiness) swaps=$(wc -l < /proc/swaps) hugepagesz=$(grep Hugepagesize /proc/meminfo)"), flush=True)
print(sh("grep -E 'MemTotal|MemFree|MemAvailable|^Cached|AnonHuge|SwapTotal' /proc/meminfo | tr -s ' ' | tr '\\n' ';'"), flush=True)
cid = create(sock, "doze-xp-valkey", IMG, ports={6379: 16379}); start(sock, cid); wait_ready(probe_valkey, 16379)
def trial():
    xs = []
    for _ in range(3):
        stop(sock, cid, t=1); time.sleep(idle)
        t = time.perf_counter(); start(sock, cid); wait_ready(probe_valkey, 16379); xs.append((time.perf_counter() - t) * 1000)
    return xs
RESET = "echo always > /sys/kernel/mm/transparent_hugepage/enabled; echo Y > /sys/module/zswap/parameters/enabled 2>/dev/null; echo -1 > /sys/module/page_reporting/parameters/page_reporting_order 2>/dev/null; true"
cases = [
    ("baseline (THP always, zswap on, reporting default)", "true"),
    ("THP never", "echo never > /sys/kernel/mm/transparent_hugepage/enabled"),
    ("zswap off", "echo N > /sys/module/zswap/parameters/enabled"),
    ("free-page reporting only for 4 MB+ blocks (order 10)", "echo 10 > /sys/module/page_reporting/parameters/page_reporting_order"),
    ("THP never + zswap off + reporting order 10", "echo never > /sys/kernel/mm/transparent_hugepage/enabled; echo N > /sys/module/zswap/parameters/enabled; echo 10 > /sys/module/page_reporting/parameters/page_reporting_order"),
    ("baseline again (all reset)", "true"),
]
for name, cmd in cases:
    sh(RESET); r = sh(cmd + "; echo THP=$(cat /sys/kernel/mm/transparent_hugepage/enabled) zswap=$(cat /sys/module/zswap/parameters/enabled) order=$(cat /sys/module/page_reporting/parameters/page_reporting_order)")
    xs = trial()
    print(f"{name:55s}: " + ", ".join(f"{x:5.0f}" for x in xs) + f" ms   [{r.splitlines()[-1]}]", flush=True)
rm(sock, cid, vols=True); rm(sock, helper); cleanup(sock)
