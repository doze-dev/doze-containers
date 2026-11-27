#!/usr/bin/env python3
"""X2 baseline: the same services as native processes, the way a Doze module runs them.

Spawn the process, wait for the first protocol-level answer on its port, stop it, repeat. Uses the builds Doze itself downloads
(Postgres 17.11, Valkey 9.1.1). The clock runs from just before Popen to the first answer, the same probes as x2_wake.py.

usage: native_wake.py LABEL [N]
"""
import os, shutil, signal, subprocess, sys, time
from lib import *

PG = os.environ.get("DOZE_XP_PG_BIN", "")  # directory holding postgres, initdb, pg_ctl (a Doze-managed Postgres)
VK = os.environ.get("DOZE_XP_VALKEY", "")  # path to a valkey-server binary
HERE = os.path.dirname(os.path.abspath(__file__))
WORK = os.path.join(HERE, "native-work")


def stop_proc(p, sig=signal.SIGINT):
    p.send_signal(sig)
    try:
        p.wait(10)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait()


def main():
    label = sys.argv[1]
    n = int(sys.argv[2]) if len(sys.argv) > 2 else 15
    os.makedirs(WORK, exist_ok=True)
    out = {"label": label, "cases": {}}
    # valkey
    ready, rss = [], []
    for _ in range(n):
        t0 = time.perf_counter()
        p = subprocess.Popen([VK, "--port", "16380", "--save", "", "--appendonly", "no", "--bind", "127.0.0.1"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        ready.append(wait_ready(probe_valkey, 16380) + (time.perf_counter() - t0 - 0) * 0)
        ready[-1] = time.perf_counter() - t0
        stop_proc(p, signal.SIGTERM)
        time.sleep(0.15)
    out["cases"]["valkey"] = {"ready": summarize(ready)}
    print(line("native valkey 9.1.1: first answer", summarize(ready)), flush=True)
    # postgres
    pgdata = os.path.join(WORK, "pgdata")
    shutil.rmtree(pgdata, ignore_errors=True)
    t0 = time.perf_counter()
    subprocess.run([os.path.join(PG, "initdb"), "-D", pgdata, "-U", "postgres", "--auth=trust", "-E", "UTF8", "--locale=C"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
    init_s = time.perf_counter() - t0
    print(f"native postgres 17.11: initdb {init_s * 1000:.0f} ms", flush=True)
    sockdir = os.path.expanduser("~/.kx")
    cmd = [os.path.join(PG, "postgres"), "-D", pgdata, "-p", "15433", "-c", "listen_addresses=127.0.0.1", "-k", sockdir, "-c", "fsync=on"]
    ready = []
    for i in range(n + 1):
        t0 = time.perf_counter()
        p = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait_ready(probe_pg, 15433)
        dt = time.perf_counter() - t0
        stop_proc(p, signal.SIGINT)
        if i:  # the first start after initdb is reported separately
            ready.append(dt)
        else:
            out["cases"].setdefault("postgres", {})["first_ready"] = dt
            print(f"native postgres: first start after initdb {dt * 1000:.0f} ms", flush=True)
        time.sleep(0.2)
    out["cases"]["postgres"]["ready"] = summarize(ready)
    out["cases"]["postgres"]["initdb_s"] = init_s
    print(line("native postgres 17.11: first answer", summarize(ready)), flush=True)
    shutil.rmtree(pgdata, ignore_errors=True)
    save(f"x2_{label}", out)


main()
