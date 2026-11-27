#!/usr/bin/env python3
"""X2k: is it cold file data? Time reading valkey's binary and libraries (~ cat to /dev/null) inside a running container:
  hot       straight after reading them once
  dropped   after dropping the guest's page, dentry and inode caches
  idle N s  after N seconds with nothing touching them
The exec round trip (~2 ms) is subtracted.

usage: x2k_fileread.py SOCKET LABEL
"""
import sys, time
from lib import *

IMG = "valkey/valkey:9-alpine"
FILES = "/usr/local/bin/valkey-server /usr/local/bin/valkey-cli /lib/libssl.so.3 /lib/libcrypto.so.3 /lib/ld-musl-aarch64.so.1"


def timed(sock, cid, cmd):
    t = time.perf_counter(); exec_text(sock, cid, cmd, timeout=60); return (time.perf_counter() - t) * 1000


def main():
    sock, label = sys.argv[1], sys.argv[2]
    cleanup(sock); pull(sock, IMG)
    cid = create(sock, "doze-xp-fileread", IMG, extra={"Entrypoint": ["sleep", "3600"]}, privileged=True); start(sock, cid)
    base = min(timed(sock, cid, ["true"]) for _ in range(5))
    size = exec_text(sock, cid, ["sh", "-c", f"cat {FILES} | wc -c"])[0].strip()
    print(f"[{label}] exec round trip {base:.1f} ms; reading {int(size) / 1e6:.1f} MB of files", flush=True)
    rd = ["sh", "-c", f"cat {FILES} > /dev/null"]
    drop = ["sh", "-c", "sync; echo 3 > /proc/sys/vm/drop_caches"]
    for name, pre in (("hot (second read)", None), ("after dropping guest caches", drop), ("after 5 s idle", 5), ("after 15 s idle", 15), ("after 30 s idle", 30), ("after 60 s idle", 60)):
        xs = []
        for _ in range(3):
            timed(sock, cid, rd)  # warm it first, so each case starts hot
            if isinstance(pre, int):
                time.sleep(pre)
            elif pre:
                exec_text(sock, cid, pre, timeout=60)
            xs.append(timed(sock, cid, rd) - base)
        print(f"[{label}] {name:30s}: " + ", ".join(f"{x:6.1f}" for x in xs) + " ms", flush=True)
    rm(sock, cid, vols=True); cleanup(sock)

main()
