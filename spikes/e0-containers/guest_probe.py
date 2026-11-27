import time, sys, mmap
gaps = [float(x) for x in sys.argv[1].split(",")]
held = mmap.mmap(-1, 128 << 20)
for i in range(0, 128 << 20, 4096): held[i] = 1          # a region touched before the idle gap
def spin():
    t = time.perf_counter(); n = 0
    while time.perf_counter() - t < 0.02: n += 1
    return n
def cpu():
    t = time.perf_counter(); s = 0
    for i in range(300000): s += i
    return (time.perf_counter() - t) * 1000
def fresh():
    t = time.perf_counter(); m = mmap.mmap(-1, 64 << 20)
    for i in range(0, 64 << 20, 4096): m[i] = 1
    d = (time.perf_counter() - t) * 1000; m.close(); return d
def retouch():
    t = time.perf_counter(); s = 0
    for i in range(0, 128 << 20, 4096): s += held[i]
    return (time.perf_counter() - t) * 1000
def sleepy():                                             # how late does a 1 ms sleep wake
    t = time.perf_counter(); time.sleep(0.001); return (time.perf_counter() - t) * 1000
cpu(); fresh(); retouch()
for g in gaps:
    time.sleep(g)
    print(f"idle {g:5.1f} s: 1ms-sleep took {sleepy():6.2f} | cpu loop {cpu():6.1f} ms | re-touch own 128 MB {retouch():6.1f} ms | fresh 64 MB {fresh():6.1f} ms | cpu loop again {cpu():6.1f} | fresh again {fresh():6.1f}", flush=True)
