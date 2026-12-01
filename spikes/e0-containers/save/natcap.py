#!/usr/bin/env python3
"""natcap.py HOST PORT REPEATS: the Mac's NAT state limit and hold time, without root.

Each repeat: connections straight to the VM's address (GET / HTTP/1.0, read to the end, the server closes first),
8 at once, until failures are sustained (8 in a row; stop at 40 failures; connect timeout 1 s); that count is the limit as seen now (other flows on
the Mac share the table). Then one connection every 0.5 s until one succeeds: the time from the first connection of
the fill to that success is how long the Mac kept the oldest states. Then 45 s of quiet before the next repeat.
"""
import socket, sys, threading, time

HOST, PORT, REPEATS = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])


import errno
kinds = {}


def one(timeout=1.0):
    try:
        s = socket.create_connection((HOST, PORT), timeout=timeout)
        s.settimeout(5)
        s.sendall(b"GET / HTTP/1.0\r\n\r\n")
        while s.recv(65536):
            pass
        s.close()
        return True
    except OSError as e:
        k = "timeout" if isinstance(e, socket.timeout) else errno.errorcode.get(e.errno, str(e))
        kinds[k] = kinds.get(k, 0) + 1
        return False


for r in range(REPEATS):
    count, failed, lock = [0], threading.Event(), threading.Lock()
    fails, at_streak, streak = [0], [None], [0]
    kinds.clear()
    began = time.monotonic()

    def worker():
        while not failed.is_set() and count[0] < 40000:
            ok = one()
            with lock:
                if ok:
                    count[0] += 1
                    streak[0] = 0
                else:
                    fails[0] += 1
                    streak[0] += 1
                    if streak[0] >= 8 and at_streak[0] is None:
                        at_streak[0] = (count[0], time.monotonic())
                    if fails[0] >= 40:
                        failed.set()

    threads = [threading.Thread(target=worker) for _ in range(8)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    filled = time.monotonic() - began
    if not failed.is_set():
        print(f"repeat {r}: no refusal in {count[0]} connections ({filled:.1f} s)", flush=True)
        continue
    t_fail = at_streak[0][1] if at_streak[0] else time.monotonic()
    while not one(timeout=0.4):
        time.sleep(0.5)
    back = time.monotonic()
    print(f"repeat {r}: sustained refusal (8 in a row) after {at_streak[0][0] if at_streak[0] else '-'} connections; "
          f"40 failures {kinds} after {count[0]} connections in {filled:.2f} s "
          f"({count[0] / filled:.0f}/s); open again {back - t_fail:.1f} s after the refusal, "
          f"{back - began:.1f} s after the fill began", flush=True)
    time.sleep(45)
