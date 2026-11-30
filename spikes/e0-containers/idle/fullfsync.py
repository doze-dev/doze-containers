"""fullfsync.py DIR [N]: what one durable write costs on this Mac: write 1 KiB to a temporary file, F_FULLFSYNC it,
rename it over the target, F_FULLFSYNC the directory (doze-fs's write_durably), N times; and plain fsync for scale."""
import fcntl, os, statistics, sys, time
d = sys.argv[1]; n = int(sys.argv[2]) if len(sys.argv) > 2 else 20
T = lambda: time.clock_gettime_ns(time.CLOCK_UPTIME_RAW) / 1e6
def durable(full):
    t = T(); p = os.path.join(d, "idle-fsync-probe.json")
    fd = os.open(p + ".tmp", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600); os.write(fd, b"x" * 1024)
    fcntl.fcntl(fd, fcntl.F_FULLFSYNC) if full else os.fsync(fd); os.close(fd); os.rename(p + ".tmp", p)
    dfd = os.open(d, os.O_RDONLY); fcntl.fcntl(dfd, fcntl.F_FULLFSYNC) if full else os.fsync(dfd); os.close(dfd)
    return T() - t
for full in (True, False):
    xs = [durable(full) for _ in range(n)]
    print(f"{'F_FULLFSYNC' if full else 'fsync      '} durable write: median {statistics.median(xs):.1f} ms, worst {max(xs):.1f} ms")
os.remove(os.path.join(d, "idle-fsync-probe.json"))
