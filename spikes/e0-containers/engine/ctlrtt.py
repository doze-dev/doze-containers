"""ctlrtt.py RUN N: the agent's control connection, round trip of N `list` requests one after another, (a) through
the helper's copying bridge (agent-control.sock) and (b) on a vsock connection handed over (vsock.sock, port
10240). Takes the control connection from the daemon: run on a scratch instance, then restart its daemon."""
import array, socket, statistics, sys, time

run, n = sys.argv[1], int(sys.argv[2])
GAP = float(sys.argv[3]) if len(sys.argv) > 3 else 0


def handed():
    s = socket.socket(socket.AF_UNIX)
    s.connect(run + "/vsock.sock")
    for _ in range(100):
        s.sendall(b"10240 1\n")
        msg, anc, _, _ = s.recvmsg(1, socket.CMSG_LEN(4))
        if msg == b"k":
            num = b""
            while len(num) < 8:
                num += s.recv(8 - len(num))
            fds = array.array("i")
            fds.frombytes(anc[0][2][:4])
            return socket.socket(fileno=fds[0]), s
        time.sleep(0.01)
    raise RuntimeError("no connection handed over")


def bridged():
    c = socket.socket(socket.AF_UNIX)
    c.connect(run + "/agent-control.sock")
    return c, None


def measure(make):
    c, keep = make()
    f = c.makefile("rwb", buffering=0)
    c.sendall(b'{"proto":1,"peer":"engine","version":"rtt"}\n')
    r = c.makefile("rb")
    r.readline(); r.readline()  # hello, ready
    for i in range(50):
        c.sendall(b'{"id":%d,"op":"list"}\n' % i); r.readline()
    times = []
    for i in range(n):
        if GAP: time.sleep(GAP)
        t = time.perf_counter()
        c.sendall(b'{"id":%d,"op":"list"}\n' % (1000 + i))
        line = r.readline()
        times.append((time.perf_counter() - t) * 1e6)
    c.close()
    if keep:
        keep.close()
    times.sort()
    return statistics.median(times), times[int(len(times) * 0.95)]


for round_ in range(3):
    for name, make in (("bridge", bridged), ("handed", handed)):
        med, p95 = measure(make)
        print(f"{name}: median {med:.0f} us, 95th {p95:.0f} us ({n} requests)", flush=True)
        time.sleep(0.5)
