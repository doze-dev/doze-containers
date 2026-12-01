"""pressure.py PID: a bounded memory-pressure burst. Allocates and touches 256 MB at a time until the Mac's free pages
fall under 400 MB or 9 GB are held, holds for at most 6 s, then frees everything. Prints PID's footprint at each step
(the VM's process: does macOS take back the pages the balloon gave up once it needs memory?). Run at nice 10."""
import mmap, os, re, subprocess, sys, time
BLOCK = os.urandom(16384)   # incompressible pages: the compressor cannot absorb them
pid = sys.argv[1]
def fp():
    out = subprocess.run(["footprint", "-p", pid], capture_output=True, text=True).stdout
    m = re.search(r"Footprint: ([\d.]+) (MB|GB)", out)
    return (float(m.group(1)) * (1024 if m.group(2) == "GB" else 1)) if m else -1
def region():
    out = subprocess.run(["vmmap", "--summary", pid], capture_output=True, text=True).stdout
    tag = [l for l in out.splitlines() if l.startswith("App-Specific Tag 1")]
    return "/".join(tag[0].split()[4:7]) if tag else "?"
def level():
    return int(subprocess.run(["sysctl", "-n", "kern.memorystatus_vm_pressure_level"], capture_output=True, text=True).stdout or 0)
def free_mb():
    out = subprocess.run(["vm_stat"], capture_output=True, text=True).stdout
    return int(re.search(r"Pages free:\s+(\d+)", out).group(1)) * 16384 >> 20
held = []
t0 = time.time()
print(f"start: free {free_mb()} MB, VM footprint {fp()} MB", flush=True)
UNTIL_WARN = len(sys.argv) > 2 and sys.argv[2] == "warn"
while (level() < 2 if UNTIL_WARN else free_mb() > 400) and len(held) < (56 if UNTIL_WARN else 36) and time.time() - t0 < 60:
    m = mmap.mmap(-1, 256 << 20)
    for off in range(0, 256 << 20, 16384):
        m[off:off + 16384] = BLOCK
    held.append(m)
    print(f"held {len(held) * 256} MB: free {free_mb()} MB, level {level()}, VM footprint {fp()} MB", flush=True)
for i in range(int(sys.argv[3]) if len(sys.argv) > 3 else 6):
    time.sleep(1)
    print(f"hold {i + 1} s: free {free_mb()} MB, level {level()}, VM footprint {fp()} MB, region {region()}", flush=True)
for m in held:
    m.close()
held.clear()
time.sleep(1)
print(f"released: free {free_mb()} MB, VM footprint {fp()} MB", flush=True)
