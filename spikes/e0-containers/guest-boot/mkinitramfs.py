#!/usr/bin/env python3
"""mkinitramfs.py AGENT OUT: writes an uncompressed newc cpio with the agent as /init and a /dev/console node.

The kernel opens /dev/console for process 1's standard streams before /init runs, so the node has to be in the
archive. Written by hand (the format is ten lines) so that building it needs neither root nor a container.
"""
import sys

def entry(name, mode, data=b"", rdev=(0, 0), ino=[0]):
    ino[0] += 1
    fields = [ino[0], mode, 0, 0, 1, 0, len(data), 0, 0, rdev[0], rdev[1], len(name) + 1, 0]
    head = b"070701" + b"".join(b"%08X" % f for f in fields) + name.encode() + b"\0"
    head += b"\0" * (-len(head) % 4)
    return head + data + b"\0" * (-len(data) % 4)

agent, out = sys.argv[1], sys.argv[2]
archive = entry("dev", 0o040755)
archive += entry("dev/console", 0o020600, rdev=(5, 1))
archive += entry("init", 0o100755, open(agent, "rb").read())
archive += entry("TRAILER!!!", 0)
archive += b"\0" * (-len(archive) % 512)
open(out, "wb").write(archive)
print(f"{out}: {len(archive)} bytes")
