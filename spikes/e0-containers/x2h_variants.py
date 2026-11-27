#!/usr/bin/env python3
"""X2h: which feature of the Valkey container makes its start slow after 25 s idle? Vary one thing at a time (VM kept running).

  valkey            the image as is (declares VOLUME /data, publishes a port)
  valkey+tmpfs      same, /data replaced by a tmpfs (no volume)
  valkey, no port   same image, no published port (probe by exec)
  nginx             publishes a port, no VOLUME
  alpine nc         alpine running nc -l, publishes a port, no VOLUME

usage: x2h_variants.py SOCKET LABEL [REPS] [IDLE_S]
"""
import sys, time
from lib import *

def probe_exec(sock, cid, cmd):
    exec_text(sock, cid, cmd, timeout=30)

def main():
    sock, label = sys.argv[1], sys.argv[2]
    reps = int(sys.argv[3]) if len(sys.argv) > 3 else 3
    idle = float(sys.argv[4]) if len(sys.argv) > 4 else 25
    cleanup(sock)
    for img in ("valkey/valkey:9-alpine", "nginx:alpine", "alpine:latest"):
        pull(sock, img)
    cases = {
        "valkey": dict(image="valkey/valkey:9-alpine", ports={6379: 16379}, probe=("tcp", probe_valkey, 16379)),
        "valkey+tmpfs": dict(image="valkey/valkey:9-alpine", ports={6379: 16379}, probe=("tcp", probe_valkey, 16379), extra={"HostConfig": {"Tmpfs": {"/data": ""}, "PortBindings": {"6379/tcp": [{"HostIp": "127.0.0.1", "HostPort": "16379"}]}}}),
        "valkey, no port": dict(image="valkey/valkey:9-alpine", ports=None, probe=("exec", ["sh", "-c", "until valkey-cli ping 2>/dev/null | grep -q PONG; do :; done"], None)),
        "nginx": dict(image="nginx:alpine", ports={80: 18080}, probe=("tcp", probe_http, 18080)),
        "alpine nc": dict(image="alpine:latest", ports={6000: 16000}, cmd=["nc", "-l", "-p", "6000"], probe=("tcp", probe_tcp, 16000)),
    }
    out = {}
    for name, c in cases.items():
        cid = create(sock, "doze-xp-var", c["image"], cmd=c.get("cmd"), ports=c.get("ports"), extra=c.get("extra"))
        start(sock, cid)
        if c["probe"][0] == "tcp": wait_ready(c["probe"][1], c["probe"][2])
        else: probe_exec(sock, cid, c["probe"][1])
        xs = []
        for _ in range(reps):
            stop(sock, cid, t=1)
            time.sleep(idle)
            t0 = time.perf_counter()
            start(sock, cid)
            if c["probe"][0] == "tcp": wait_ready(c["probe"][1], c["probe"][2])
            else: probe_exec(sock, cid, c["probe"][1])
            xs.append((time.perf_counter() - t0) * 1000)
        out[name] = xs
        print(f"[{label}] {name:16s} after {idle:.0f} s idle: " + ", ".join(f"{x:.0f}" for x in xs) + " ms", flush=True)
        rm(sock, cid, vols=True)
    cleanup(sock)
    save(f"x2h_{label}", out)

main()
