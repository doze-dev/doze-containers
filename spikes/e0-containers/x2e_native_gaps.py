#!/usr/bin/env python3
"""X2e: control. Is the post-idle jump a property of Kiri, or of the measuring client being idle?

Spawns the native Valkey (no VM, no container, no Kiri) after idle gaps of the same lengths as x2d_knee.py and times it to the
first PONG with the same probe loop.
"""
import os, subprocess, sys, time, signal
from lib import *

VK = os.environ.get("DOZE_XP_VALKEY", "")  # path to a valkey-server binary
for w in [0.2, 5, 10, 20, 40, 75]:
    xs = []
    for _ in range(2):
        time.sleep(w)
        t0 = time.perf_counter()
        p = subprocess.Popen([VK, "--port", "16380", "--save", "", "--appendonly", "no", "--bind", "127.0.0.1"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait_ready(probe_valkey, 16380)
        xs.append(time.perf_counter() - t0)
        p.send_signal(signal.SIGTERM); p.wait()
    print(f"native valkey after {w:5.1f} s idle in the client: first answer " + ", ".join(f"{x * 1000:.0f}" for x in xs) + " ms", flush=True)
