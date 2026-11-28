#!/usr/bin/env python3
"""sparsecmp.py REF OURS: compares two sparse images over their data regions only and classifies every differing
byte by the structure it is in. Exit 0 if all differences are in the allowed classes given as further arguments."""
import os, sys, struct
ref, ours = sys.argv[1], sys.argv[2]
allowed = set(sys.argv[3:])
B = 4096
def regions(path):
    fd = os.open(path, os.O_RDONLY); size = os.fstat(fd).st_size; out = []; pos = 0
    while pos < size:
        try: d = os.lseek(fd, pos, os.SEEK_DATA)
        except OSError: break
        h = os.lseek(fd, d, os.SEEK_HOLE); out.append((d, h)); pos = h
    os.close(fd); return size, out
sa, ra = regions(ref); sb, rb = regions(ours)
# mke2fs makes a file only as long as the file system; ours is as long as the size asked for. Past the shorter one
# the longer must be zeros, which reading it as zeros below checks.
# union of data regions
ev = sorted(ra + rb); merged = []
for s, e in ev:
    if merged and s <= merged[-1][1]: merged[-1][1] = max(merged[-1][1], e)
    else: merged.append([s, e])
fa = open(ref, 'rb'); fb = open(ours, 'rb')
fa.seek(1024); sbk = fa.read(1024)
blocks = struct.unpack_from('<I', sbk, 4)[0] | struct.unpack_from('<I', sbk, 0x150)[0] << 32
groups = -(-blocks // 32768); desc_blocks = -(-groups // 64)
def has_super(g):
    if g <= 1: return True
    for b in (3, 5, 7):
        n = b
        while n < g: n *= b
        if n == g: return True
    return False
def classify(off):
    blk, o = divmod(off, B); g, r = divmod(blk, 32768)
    if has_super(g):
        if r == 0:
            so = o - (1024 if g == 0 else 0)
            if 0x178 <= so < 0x180: return "sb.kbytes_written"
            if 0x3fc <= so < 0x400: return "sb.checksum"
            if 0 <= so < 1024: return "sb.other@0x%x" % so
        if 1 <= r <= desc_blocks:
            d = ((r - 1) * B + o) % 64
            if d in (0x12, 0x13): return "gd.flags"
            if d in (0x1e, 0x1f): return "gd.checksum"
            return "gd.other@0x%x" % d
    return "other"
counts = {}; first = {}; compared = 0
for s, e in merged:
    pos = s
    while pos < e:
        n = min(1 << 22, e - pos)
        fa.seek(pos); fb.seek(pos); a = fa.read(n).ljust(n, b"\0"); b = fb.read(n).ljust(n, b"\0"); compared += n
        if a != b:
            for i in range(n):
                if a[i] != b[i]:
                    c = classify(pos + i); counts[c] = counts.get(c, 0) + 1
                    first.setdefault(c, (pos + i, a[i], b[i]))
        pos += n
print("compared %d bytes of data in %d regions; file sizes %d %d" % (compared, len(merged), sa, sb))
bad = 0
for c in sorted(counts):
    off, x, y = first[c]
    ok = c in allowed
    bad += 0 if ok else 1
    print("  %-22s %8d bytes differ%s (first at %d = block %d +0x%x: ref %02x ours %02x)" % (c, counts[c], "" if ok else "  <-- NOT ALLOWED", off, off // B, off % B, x, y))
if not counts: print("  identical")
sys.exit(1 if bad else 0)
