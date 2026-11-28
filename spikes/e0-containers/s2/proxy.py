#!/usr/bin/env python3
"""S2: a logging proxy for the Docker Engine API.

Listens on a unix socket, forwards every connection to a real engine socket, and writes one JSON line per HTTP request:
method, path, query, version, request headers of interest, request body framing, whether the connection was hijacked (Upgrade),
the response status and headers, and timing. Bytes are forwarded untouched. Standard library only.

usage: proxy.py LISTEN_SOCK UPSTREAM_SOCK LOG_JSONL [CLIENT_LABEL]
"""
import json, os, re, socket, sys, threading, time

LISTEN, UP, LOG = sys.argv[1], sys.argv[2], sys.argv[3]
LABEL = sys.argv[4] if len(sys.argv) > 4 else ""
lock = threading.Lock()
INTEREST = ("user-agent", "upgrade", "connection", "content-type", "content-length", "transfer-encoding", "x-registry-auth", "x-registry-config",
            "expect", "accept", "x-meta-", "x-docker")


def log(rec):
    rec.pop("_want", None)
    rec["label"] = LABEL
    with lock:
        with open(LOG, "a") as f:
            f.write(json.dumps(rec) + "\n")


def read_headers(buf):
    i = buf.find(b"\r\n\r\n")
    if i < 0:
        return None
    head = buf[:i].decode("latin-1")
    lines = head.split("\r\n")
    hdr = {}
    for l in lines[1:]:
        if ":" in l:
            k, v = l.split(":", 1)
            hdr[k.strip().lower()] = v.strip()
    return lines[0], hdr, buf[i + 4:]


def keep(h):
    return {k: v for k, v in h.items() if any(k.startswith(p) for p in INTEREST)}


class Conn:
    def __init__(self, c, u):
        self.c, self.u = c, u
        self.pending = []          # request records awaiting a response header
        self.raw = False           # hijacked: stop parsing
        self.lock = threading.Lock()

    def client_to_server(self):
        buf = b""
        mode, remaining = "head", 0     # head | len | csize | cdata | ccrlf | ctrail
        cur, body = None, b""
        try:
            while True:
                d = self.c.recv(65536)
                if not d:
                    break
                self.u.sendall(d)
                if self.raw:
                    continue
                buf += d
                while buf:
                    if mode == "len":
                        n = min(remaining, len(buf))
                        if cur is not None and cur.get("_want"):
                            body += buf[:n]
                        buf = buf[n:]; remaining -= n
                        if remaining == 0:
                            mode = "head"
                            if cur is not None and cur.get("_want"):
                                try:
                                    cur["body"] = json.loads(body.decode("utf-8", "replace"))
                                except Exception:
                                    cur["body"] = body[:300].decode("latin-1")
                                cur.pop("_want", None)
                            cur, body = None, b""
                        continue
                    if mode == "csize":
                        j = buf.find(b"\r\n")
                        if j < 0:
                            break
                        size = int(buf[:j].split(b";")[0].strip() or b"0", 16)
                        buf = buf[j + 2:]
                        if size == 0:
                            mode = "ctrail"
                        else:
                            mode, remaining = "cdata", size
                        continue
                    if mode == "cdata":
                        n = min(remaining, len(buf)); buf = buf[n:]; remaining -= n
                        if remaining == 0:
                            mode = "ccrlf"
                        continue
                    if mode == "ccrlf":
                        if len(buf) < 2:
                            break
                        buf = buf[2:]; mode = "csize"
                        continue
                    if mode == "ctrail":
                        j = buf.find(b"\r\n")
                        if j < 0:
                            break
                        line = buf[:j]; buf = buf[j + 2:]
                        if line == b"":
                            mode = "head"
                        continue
                    h = read_headers(buf)
                    if h is None:
                        break
                    reqline, hdr, rest = h
                    m = re.match(r"([A-Z]+) (\S+) HTTP/1\.[01]", reqline)
                    if not m:
                        self.raw = True; break
                    method, target = m.group(1), m.group(2)
                    path, _, query = target.partition("?")
                    rec = {"t": time.time(), "method": method, "path": path, "query": query, "req": keep(hdr)}
                    up = hdr.get("upgrade") or ""
                    te = hdr.get("transfer-encoding", "").lower()
                    cl = int(hdr.get("content-length", "0") or 0)
                    rec["req_body"] = "chunked" if "chunked" in te else (f"{cl}" if cl else "none")
                    rec["hijack"] = bool(up)
                    ctype = hdr.get("content-type", "")
                    if cl and cl <= 65536 and "json" in ctype and method in ("POST", "PUT"):
                        rec["_want"] = True; cur, body = rec, b""
                    self.pending.append(rec)
                    buf = rest
                    if up:
                        self.raw = True; buf = b""
                        break
                    if "chunked" in te:
                        mode = "csize"
                    elif cl:
                        mode, remaining = "len", cl
        except Exception as e:
            log({"error": f"c2s {e!r}"})
        finally:
            try:
                self.u.shutdown(socket.SHUT_WR)
            except OSError:
                pass

    def server_to_client(self):
        buf = b""
        try:
            while True:
                d = self.u.recv(65536)
                if not d:
                    break
                self.c.sendall(d)
                if self.pending and (buf is not None):
                    buf += d
                    h = read_headers(buf)
                    if h is not None:
                        status, hdr, rest = h
                        rec = self.pending.pop(0)
                        rec["status"] = status.split(" ", 1)[1] if " " in status else status
                        rec["resp"] = keep(hdr)
                        rec["resp_stream"] = ("chunked" in hdr.get("transfer-encoding", "").lower()) or ("content-length" not in hdr)
                        rec["ms_to_headers"] = round((time.time() - rec["t"]) * 1000, 1)
                        log(rec)
                        buf = rest if not self.pending else rest
                        if not self.pending:
                            buf = b""
                else:
                    buf = b""
        except Exception as e:
            log({"error": f"s2c {e!r}"})
        finally:
            for rec in self.pending:
                rec["status"] = "no response"; log(rec)
            try:
                self.c.shutdown(socket.SHUT_WR)
            except OSError:
                pass


def handle(c):
    u = socket.socket(socket.AF_UNIX); u.connect(UP)
    k = Conn(c, u)
    t1 = threading.Thread(target=k.client_to_server, daemon=True); t2 = threading.Thread(target=k.server_to_client, daemon=True)
    t1.start(); t2.start(); t1.join(); t2.join()
    c.close(); u.close()


if os.path.exists(LISTEN):
    os.unlink(LISTEN)
s = socket.socket(socket.AF_UNIX); s.bind(LISTEN); s.listen(64)
print("proxy listening", LISTEN, "->", UP, flush=True)
while True:
    c, _ = s.accept()
    threading.Thread(target=handle, args=(c,), daemon=True).start()
