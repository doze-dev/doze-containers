#!/usr/bin/env python3
"""X5: what a published port costs. Latency of 1,500 new-connection GETs and of 1,500 keep-alive GETs to nginx, and the
throughput of pulling a 400 MB file through the published port.

usage: x5_ports.py SOCKET LABEL
"""
import http.client, subprocess, sys, time
from lib import *


def get_new(port, n):
    xs = []
    for _ in range(n):
        t = time.perf_counter()
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        c.request("GET", "/")
        c.getresponse().read()
        c.close()
        xs.append(time.perf_counter() - t)
    return xs


def get_keep(port, n):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    xs = []
    for _ in range(n):
        t = time.perf_counter()
        c.request("GET", "/")
        c.getresponse().read()
        xs.append(time.perf_counter() - t)
    c.close()
    return xs


def main():
    sock, label = sys.argv[1], sys.argv[2]
    cleanup(sock)
    pull(sock, "nginx:alpine")
    cid = create(sock, "doze-xp-nginx", "nginx:alpine", ports={80: 18080})
    start(sock, cid)
    wait_ready(probe_http, 18080)
    exec_text(sock, cid, ["sh", "-c", "dd if=/dev/zero of=/usr/share/nginx/html/big bs=1M count=400 2>/dev/null"])
    out = {"label": label}
    get_new(18080, 100)
    out["new_conn"] = summarize(get_new(18080, 1500))
    out["keep_alive"] = summarize(get_keep(18080, 1500))
    print(line(f"[{label}] GET, new connection each", out["new_conn"]))
    print(line(f"[{label}] GET, keep-alive", out["keep_alive"]), flush=True)
    speeds = []
    for _ in range(3):
        r = subprocess.run(["curl", "-s", "-o", "/dev/null", "-w", "%{speed_download}", "http://127.0.0.1:18080/big"], capture_output=True, text=True)
        speeds.append(float(r.stdout) / 1e6)
    out["download_MBps"] = speeds
    print(f"[{label}] 400 MB through the published port: " + ", ".join(f"{s:.0f} MB/s" for s in speeds), flush=True)
    rm(sock, cid)
    save(f"x5_{label}", out)


main()
