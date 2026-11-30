"""tsproxy.py LISTEN TARGET LOG: a Unix-socket proxy that stamps every chunk with the monotonic clock.

Listens on LISTEN, connects each client to TARGET, copies both ways, and appends one line per event to LOG:
    <time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)> <conn> <event> <bytes> <first 160 bytes, repr>
events: open (client accepted), up (target connected), c>s (client to server), s>c, cend / send (that side's
half ended), close. Single thread, selectors: one process, so its own wake-up after idle is part of what it measures
(priced in README.md).
"""
import os, selectors, socket, sys, time

listen, target, logpath = sys.argv[1:4]
log = open(logpath, "a", buffering=1)
sel = selectors.DefaultSelector()
try:
    os.unlink(listen)
except FileNotFoundError:
    pass
ls = socket.socket(socket.AF_UNIX); ls.bind(listen); ls.listen(256)
sel.register(ls, selectors.EVENT_READ)
seq = 0
peer = {}      # sock -> (other sock, conn id, "c>s" | "s>c")
ended = set()  # sockets whose reading half has ended


def stamp(cid, ev, n=0, data=b""):
    log.write(f"{time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)} {cid} {ev} {n} {data[:160]!r}\n")


def close_pair(s):
    o, cid, _ = peer.pop(s)
    peer.pop(o, None)
    for x in (s, o):
        ended.discard(x)
        try:
            sel.unregister(x)
        except (KeyError, ValueError):
            pass
        x.close()
    stamp(cid, "close")


while True:
    for key, _ in sel.select():
        s = key.fileobj
        if s is ls:
            c, _ = ls.accept(); seq += 1; stamp(seq, "open")
            u = socket.socket(socket.AF_UNIX)
            try:
                u.connect(target)
            except OSError as e:
                stamp(seq, "upfail", 0, str(e).encode()); c.close(); continue
            stamp(seq, "up")
            peer[c] = (u, seq, "c>s"); peer[u] = (c, seq, "s>c")
            sel.register(c, selectors.EVENT_READ); sel.register(u, selectors.EVENT_READ)
            continue
        if s not in peer:
            continue
        o, cid, d = peer[s]
        try:
            data = s.recv(262144)
        except OSError:
            data = b""
        if not data:
            stamp(cid, "cend" if d == "c>s" else "send")
            try:
                o.shutdown(socket.SHUT_WR)
            except OSError:
                pass
            ended.add(s)
            sel.unregister(s)
            if o in ended:
                ended.discard(s)
                sel.register(s, selectors.EVENT_READ)  # so close_pair can unregister both uniformly
                close_pair(s)
            continue
        stamp(cid, d, len(data), data)
        try:
            o.sendall(data)
        except OSError:
            close_pair(s)
