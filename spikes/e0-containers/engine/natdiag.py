"""diag.py HOST PORT MODE [args]: connections that each send GET / HTTP/1.0 and read to the end.

MODE burst RUNS [N] [linger0]  : RUNS runs of N (2000) connections, 8 at once (h2h's _rps)
MODE rate R SECS [linger0]     : R connections a second, paced, for SECS
MODE probe SECS                : one connection every second for SECS, prints its outcome
Each line: req/s or outcome, failures by kind, Mac TIME_WAIT sockets towards 192.168.64.x, TCP stats deltas."""
import errno, socket, struct, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor

HOST, PORT, MODE = sys.argv[1], int(sys.argv[2]), sys.argv[3]
LINGER0 = "linger0" in sys.argv


def one(timeout=10):
    t = time.perf_counter()
    try:
        s = socket.socket()
        s.settimeout(timeout)
        if LINGER0:
            s.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
        s.connect((HOST, PORT))
        s.sendall(b"GET / HTTP/1.0\r\n\r\n")
        got = b""
        while True:
            c = s.recv(65536)
            if not c:
                break
            got += c[:16]
        s.close()
        return ("ok" if got.startswith(b"HTTP/1") else "short"), time.perf_counter() - t
    except socket.timeout:
        return "timeout", time.perf_counter() - t
    except OSError as e:
        return errno.errorcode.get(e.errno, str(e)), time.perf_counter() - t


def tw():
    out = subprocess.run(["netstat", "-an", "-p", "tcp"], capture_output=True, text=True).stdout
    return sum(1 for l in out.splitlines() if "TIME_WAIT" in l and "192.168.64." in l)


def stats():
    out = subprocess.run(["netstat", "-s", "-p", "tcp"], capture_output=True, text=True).stdout
    want = {}
    for l in out.splitlines():
        l = l.strip()
        for key in ("connection requests", "connections established", "retransmit timeouts", "connections dropped by rexmit timeout", "dropped by keepalive", "embryonic connections dropped"):
            if l.endswith(key) or (key in l and l.split()[0].isdigit() and key == " ".join(l.split()[1:])):
                want[key] = int(l.split()[0])
    return want


def delta(a, b):
    return " ".join(f"{k.split()[-2] if len(k.split())>1 else k}:{b[k]-a.get(k,0)}" for k in b if b[k] != a.get(k, 0))


def summary(results):
    kinds = {}
    for k, _ in results:
        kinds[k] = kinds.get(k, 0) + 1
    worst = max(d for _, d in results)
    return " ".join(f"{k}={v}" for k, v in sorted(kinds.items())) + f" worst={worst*1000:.0f}ms"


if MODE == "burst":
    runs = int(sys.argv[4]); n = int(sys.argv[5]) if len(sys.argv) > 5 and sys.argv[5].isdigit() else 2000
    for i in range(runs):
        a = stats(); t = time.perf_counter()
        with ThreadPoolExecutor(8) as ex:
            res = list(ex.map(lambda _: one(), range(n)))
        wall = time.perf_counter() - t
        ok = sum(1 for k, _ in res if k == "ok")
        print(f"{time.strftime('%H:%M:%S')} run {i+1:2}: {ok/wall:7.0f} req/s | {summary(res)} | TW {tw()} | {delta(a, stats())}", flush=True)
elif MODE == "rate":
    rate, secs = float(sys.argv[4]), float(sys.argv[5])
    res, lock = [], threading.Lock()
    start = time.perf_counter(); a = stats(); nxt = start; sec = 0
    ex = ThreadPoolExecutor(8)
    futs = []
    while time.perf_counter() - start < secs:
        now = time.perf_counter()
        if now < nxt:
            time.sleep(nxt - now)
        futs.append(ex.submit(one, 3)); nxt += 1 / rate
        if time.perf_counter() - start >= sec + 5:
            sec += 5
            done = [f.result() for f in futs if f.done()]
            futs = [f for f in futs if not f.done()]
            print(f"{time.strftime('%H:%M:%S')} t={sec:4}s {summary(done) if done else '-'} pending={len(futs)} TW {tw()}", flush=True)
    ex.shutdown()
    print("end", delta(a, stats()))
elif MODE == "probe":
    for i in range(int(sys.argv[4])):
        t = time.time()
        k, d = one(2)
        print(f"{time.strftime('%H:%M:%S')} {k} {d*1000:.1f}ms TW {tw()}", flush=True)
        time.sleep(max(0, 1 - (time.time() - t)))
elif MODE == "cap":
    # connections as fast as 8 threads go (timeout 0.5 s) until 40 have failed: how many fit
    limit = int(sys.argv[4]) if len(sys.argv) > 4 and sys.argv[4].isdigit() else 30000
    count = {"ok": 0, "bad": 0}; lock = threading.Lock(); t = time.perf_counter(); first_bad = [None]
    def worker():
        while True:
            with lock:
                if count["bad"] >= 40 or count["ok"] + count["bad"] >= limit:
                    return
            k, _ = one(0.5)
            with lock:
                if k == "ok":
                    count["ok"] += 1
                else:
                    count["bad"] += 1
                    if first_bad[0] is None:
                        first_bad[0] = count["ok"]
    ths = [threading.Thread(target=worker) for _ in range(8)]
    [x.start() for x in ths]; [x.join() for x in ths]
    print(f"{time.strftime('%H:%M:%S')} cap: ok {count['ok']} before 40 failures (first failure after {first_bad[0]} ok) in {time.perf_counter()-t:.1f}s TW {tw()}", flush=True)
elif MODE == "watch":
    # every 5 s, 20 connections (timeout 0.5 s): how many get through
    for i in range(int(sys.argv[4]) // 5):
        t = time.time()
        with ThreadPoolExecutor(4) as ex:
            res = list(ex.map(lambda _: one(0.5), range(20)))
        print(f"{time.strftime('%H:%M:%S')} +{i*5:3}s ok {sum(1 for k,_ in res if k=='ok')}/20", flush=True)
        time.sleep(max(0, 5 - (time.time() - t)))
