#!/usr/bin/env python3
"""X2: how long does a stopped service take to answer, on a container engine?

For each service: pull once, then (a) start an existing stopped container N times (what a sleeping Doze container pays on
wake) and (b) create+start fresh M times. The clock runs from just before the start call to the first protocol-level
answer on the published host port (Valkey PONG, nginx 200, Postgres auth request, Node 200).

usage: x2_wake.py SOCKET LABEL [N] [M] [only,service,list]
"""
import sys, time
from lib import *

CASES = {
    "valkey": ("valkey/valkey:9-alpine", {6379: 16379}, probe_valkey, [], None),
    "nginx": ("nginx:alpine", {80: 18080}, probe_http, [], None),
    "postgres": ("postgres:17-alpine", {5432: 15432}, probe_pg, ["POSTGRES_HOST_AUTH_METHOD=trust"], None),
    "node": ("node:22-alpine", {3000: 13000}, probe_http, [], ["node", "-e", "require('http').createServer((q,r)=>r.end('ok')).listen(3000)"]),
}


def one_start(sock, cid, probe, port):
    t0 = time.perf_counter()
    start(sock, cid)
    t1 = time.perf_counter()
    wait_ready(probe, port)
    t2 = time.perf_counter()
    return t1 - t0, t2 - t0


def main():
    sock, label = sys.argv[1], sys.argv[2]
    n = int(sys.argv[3]) if len(sys.argv) > 3 else 15
    m = int(sys.argv[4]) if len(sys.argv) > 4 else 6
    only = sys.argv[5].split(",") if len(sys.argv) > 5 else list(CASES)
    out = {"label": label, "n": n, "m": m, "cases": {}}
    cleanup(sock)
    for name in only:
        image, ports, probe, env, cmd = CASES[name]
        cport, hport = list(ports.items())[0]
        pt = pull(sock, image)
        print(f"[{label}] {name}: image {image} pulled in {pt:.1f}s" if pt else f"[{label}] {name}: image already present", flush=True)
        cid = create(sock, f"doze-xp-{name}", image, cmd=cmd, env=env, ports=ports)
        first_api, first_ready = one_start(sock, cid, probe, hport)
        print(f"[{label}] {name}: first start (includes data init) ready in {first_ready * 1000:.0f} ms", flush=True)
        warm_api, warm_ready = [], []
        for _ in range(n):
            stop(sock, cid, t=2)
            time.sleep(0.15)
            a, r = one_start(sock, cid, probe, hport)
            warm_api.append(a)
            warm_ready.append(r)
        rm(sock, cid, vols=True)
        fresh = []
        for i in range(m):
            t0 = time.perf_counter()
            c2 = create(sock, f"doze-xp-{name}-f{i}", image, cmd=cmd, env=env, ports=ports)
            tc = time.perf_counter() - t0
            a, r = one_start(sock, c2, probe, hport)
            fresh.append(tc + r)
            rm(sock, c2, vols=True)
            time.sleep(0.2)
        out["cases"][name] = {"first_ready": first_ready, "restart_api": summarize(warm_api), "restart_ready": summarize(warm_ready), "fresh_ready": summarize(fresh), "pull_s": pt}
        print(line(f"  {name} restart: start call returns", summarize(warm_api)))
        print(line(f"  {name} restart: first answer", summarize(warm_ready)))
        print(line(f"  {name} create+start: first answer", summarize(fresh)), flush=True)
    cleanup(sock)
    save(f"x2_{label}", out)


main()
