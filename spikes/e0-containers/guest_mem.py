import time, sys, mmap
gaps = [float(x) for x in sys.argv[1].split(",")]
held = mmap.mmap(-1, 128 << 20)
for i in range(0, 128 << 20, 4096): held[i] = 1
def fresh(mb=64):
    t = time.perf_counter(); m = mmap.mmap(-1, mb << 20)
    for i in range(0, mb << 20, 4096): m[i] = 1
    d = (time.perf_counter() - t) * 1000; m.close(); return d
def retouch():
    t = time.perf_counter(); s = 0
    for i in range(0, 128 << 20, 4096): s += held[i]
    return (time.perf_counter() - t) * 1000
fresh(); fresh(); retouch()
for g in gaps:
    time.sleep(g)
    a = fresh(); b = retouch(); c = fresh()
    print(f"idle {g:5.1f} s: fresh 64 MB {a:6.1f} ms | re-touch held 128 MB {b:6.1f} ms | fresh 64 MB again {c:6.1f} ms", flush=True)
