"""resident.py FILE [GAP...]: how much of FILE is in the Mac's page cache (mincore on a read-only mapping, which
touches no page), right after one launch of it and again after each GAP seconds with nothing launched. Also logs
vm_stat's page-out and purge counters around each wait. Usage: resident.py /opt/homebrew/bin/docker 2 5 12 20
resident.py --now FILE...: the share of each FILE in the page cache now, nothing launched."""
import ctypes, mmap, os, re, subprocess, sys, time

libc = ctypes.CDLL(None, use_errno=True)
libc.mmap.restype = ctypes.c_void_p
libc.mmap.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_long]
libc.mincore.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_char_p]
PAGE = os.sysconf("SC_PAGE_SIZE")


def resident(path):
    size = os.path.getsize(path); fd = os.open(path, os.O_RDONLY)
    addr = libc.mmap(None, size, mmap.PROT_READ, mmap.MAP_SHARED, fd, 0); os.close(fd)
    n = (size + PAGE - 1) // PAGE; vec = ctypes.create_string_buffer(n)
    if libc.mincore(ctypes.c_void_p(addr), size, vec) != 0:
        raise OSError(ctypes.get_errno(), "mincore")
    libc.munmap(ctypes.c_void_p(addr), ctypes.c_size_t(size))
    return sum(1 for b in vec.raw if b & 1), n


def vmstat():
    out = subprocess.run(["vm_stat"], capture_output=True, text=True).stdout
    g = lambda k: int(re.search(k + r":\s+(\d+)", out).group(1))
    return {"free": g("Pages free"), "purged": g("Pages purged"), "pageouts": g("Pageouts"), "swapouts": g("Swapouts"),
            "file-backed": g("File-backed pages"), "speculative": g("Pages speculative"), "inactive": g("Pages inactive")}


if sys.argv[1] == "--now":
    for f in sys.argv[2:]:
        r, n = resident(os.path.realpath(f)); print(f"{r:6}/{n:<6} pages resident  {f}")
    sys.exit(0)
path = os.path.realpath(sys.argv[1]); gaps = [float(x) for x in sys.argv[2:]] or [12.0]
for gap in gaps:
    subprocess.run([sys.argv[1], "--version"], capture_output=True)
    r0, n = resident(path); v0 = vmstat()
    time.sleep(gap)
    r1, _ = resident(path); v1 = vmstat()
    t0 = time.clock_gettime_ns(time.CLOCK_UPTIME_RAW); subprocess.run([sys.argv[1], "--version"], capture_output=True)
    ms = (time.clock_gettime_ns(time.CLOCK_UPTIME_RAW) - t0) / 1e6
    d = {k: v1[k] - v0[k] for k in v0}
    print(f"gap {gap:4.0f} s: resident {r0}/{n} pages after a launch -> {r1}/{n} after the gap; next launch {ms:.1f} ms; "
          f"vm_stat change over the gap (pages of {PAGE} B): {d}; free now {v1['free']}", flush=True)
