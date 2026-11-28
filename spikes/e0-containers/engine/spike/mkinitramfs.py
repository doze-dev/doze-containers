#!/usr/bin/env python3
"""mkinitramfs.py BUSYBOX INIT OUT: the spike's initramfs: a static busybox, INIT as /init, /dev/console."""
import sys

def entry(name, mode, data=b"", rdev=(0, 0), ino=[0]):
    ino[0] += 1
    fields = [ino[0], mode, 0, 0, 1, 0, len(data), 0, 0, rdev[0], rdev[1], len(name) + 1, 0]
    head = b"070701" + b"".join(b"%08X" % f for f in fields) + name.encode() + b"\0"
    head += b"\0" * (-len(head) % 4)
    return head + data + b"\0" * (-len(data) % 4)

busybox, init, out = sys.argv[1:4]
archive = b"".join(entry(d, 0o040755) for d in ["dev", "bin", "proc", "sys", "host", "mnt", "tmp"])
archive += entry("dev/console", 0o020600, rdev=(5, 1))
archive += entry("bin/busybox", 0o100755, open(busybox, "rb").read())
archive += entry("init", 0o100755, open(init, "rb").read())
archive += entry("TRAILER!!!", 0)
archive += b"\0" * (-len(archive) % 512)
open(out, "wb").write(archive)
