#!/usr/bin/env python3
"""X2j: start valkey-server as a fresh process inside an already-running container (so no container set-up is involved), after a short
and a long idle gap, plain and under strace. If the post-idle penalty reproduces for a plain process in a running container, it lives in
the guest (cache, memory, I/O), not in Kiri's container start. The strace runs show which syscalls or gaps take the time.

usage: x2j_strace.py SOCKET LABEL
"""
import re, sys, time, collections
from lib import *

IMG = "valkey/valkey:9-alpine"
VK = "valkey-server --save '' --appendonly no --port 6390 --bind 127.0.0.1 --protected-mode no"
WAIT = "timeout 10 sh -c 'until valkey-cli -p 6390 ping 2>/dev/null | grep -q PONG; do :; done'; pkill valkey-server; kill $p 2>/dev/null; wait $p 2>/dev/null"


def plain(sock, cid):
    t = time.perf_counter()
    exec_text(sock, cid, ["sh", "-c", f"{VK} >/dev/null 2>&1 & p=$!; {WAIT}"], timeout=30)
    return (time.perf_counter() - t) * 1000


def traced(sock, cid):
    t = time.perf_counter()
    o, e = exec_text(sock, cid, ["sh", "-c", f"strace -f -ttt -T -o /tmp/tr.txt {VK} >/dev/null 2>&1 & p=$!; {WAIT}; cat /tmp/tr.txt"], timeout=60)
    return (time.perf_counter() - t) * 1000, o


def analyse(trace):
    rows = []
    for l in trace.splitlines():
        m = re.match(r"(\d+)\s+(\d+\.\d+)\s+(.*?)\s+<(\d+\.\d+)>$", l)
        if m:
            rows.append((int(m.group(1)), float(m.group(2)), m.group(3), float(m.group(4))))
    if not rows:
        return "no trace parsed"
    t0 = rows[0][1]
    span = (rows[-1][1] - t0) * 1000
    slow = sorted(rows, key=lambda r: -r[3])[:6]
    # largest gaps between consecutive events of the same thread, i.e. time spent running or faulting between syscalls
    last, gaps = {}, []
    for pid, ts, call, d in rows:
        if pid in last:
            gaps.append(((ts - last[pid][0] - last[pid][1]) * 1000, pid, last[pid][2][:60], call[:60]))
        last[pid] = (ts, d, call)
    gaps.sort(reverse=True)
    out = [f"    trace: {len(rows)} syscalls over {span:.0f} ms (strace slows it)"]
    out += [f"    slow syscall {r[3] * 1000:6.1f} ms  {r[2][:90]}" for r in slow[:4]]
    out += [f"    gap {g[0]:6.1f} ms between {g[2]!r} and {g[3]!r}" for g in gaps[:4]]
    return "\n".join(out)


def main():
    sock, label = sys.argv[1], sys.argv[2]
    cleanup(sock); pull(sock, IMG)
    cid = create(sock, "doze-xp-straceholder", IMG, extra={"Entrypoint": ["sleep", "3600"]}, cap_add=["SYS_PTRACE"]); start(sock, cid)
    o, e = exec_text(sock, cid, ["sh", "-c", "apk add --no-cache strace >/dev/null 2>&1; strace -V | head -1"], timeout=180)
    print(f"[{label}] {o.strip()}", flush=True)
    for gap in (0.2, 25):
        xs = []
        for _ in range(3):
            time.sleep(gap); xs.append(plain(sock, cid))
        print(f"[{label}] idle {gap:5.1f} s, plain fresh valkey-server in the running container, time to ready: " + ", ".join(f"{x:.0f}" for x in xs) + " ms", flush=True)
        for i in range(2):
            time.sleep(gap)
            ms_, tr = traced(sock, cid)
            print(f"[{label}] idle {gap:5.1f} s, under strace #{i + 1}: {ms_:.0f} ms\n{analyse(tr)}", flush=True)
    rm(sock, cid, vols=True); cleanup(sock)

main()
