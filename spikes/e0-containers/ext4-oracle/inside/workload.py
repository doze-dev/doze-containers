#!/usr/bin/env python3
"""workload.py make|delete|verify DIR STATE [FILES]: the oracle's workload on a mounted file system.

make:   FILES small files in a deep tree, a 2 GiB file, 1000 hard links, 1000 symlinks, 1000 extended attributes,
        and a file with holes; what was written is remembered in STATE (outside the file system).
delete: removes every second small file and every second link.
verify: reads everything back and compares it with STATE."""
import hashlib, json, os, sys

mode, root, state = sys.argv[1:4]
BIG = 2 << 30

def body(n):
    seed = hashlib.sha1(b"doze-ext4 %d" % n).digest()
    return (seed * 420)[: (n * 2654435761) % 8200]

def path_of(n):
    # eight levels deep, 4 names per level at the top and wider below
    parts = ["d%x" % ((n >> shift) & 3) for shift in (0, 2, 4, 6, 8)] + ["e%02x" % (n >> 10 & 31), "f%d" % (n % 7)]
    return os.path.join(root, "tree", *parts, "file-%d" % n)

def sha_of(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()

if mode == "make":
    files = int(sys.argv[4])
    for n in range(files):
        p = path_of(n)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "wb") as f:
            f.write(body(n))
    os.makedirs(os.path.join(root, "links"))
    for n in range(1000):
        os.link(path_of(n), os.path.join(root, "links", "hard-%d" % n))
        os.symlink("../tree/" + os.path.relpath(path_of(n), os.path.join(root, "tree")), os.path.join(root, "links", "sym-%d" % n))
        os.setxattr(path_of(n), "user.doze.n", b"value-%d" % n)
    os.setxattr(os.path.join(root, "links"), "user.doze.big", b"x" * 3000)   # too big for the inode: an xattr block
    h = hashlib.sha256()
    block = hashlib.sha512(b"big").digest() * 16384          # 1 MiB
    with open(os.path.join(root, "big"), "wb") as f:
        for i in range(BIG >> 20):
            chunk = i.to_bytes(8, "little") + block[8:]
            f.write(chunk); h.update(chunk)
    with open(os.path.join(root, "holes"), "wb") as f:
        for at in (0, 10 << 20, 1 << 30, (5 << 30) + 123):     # 5 GiB apparent, four pieces of data
            f.seek(at); f.write(b"piece at %d" % at)
    json.dump({"files": files, "deleted": False, "big": h.hexdigest(), "holes": sha_of(os.path.join(root, "holes"))}, open(state, "w"))
    print("made %d files, %d bytes in one file, 1000 hard links, 1000 symlinks, 1001 xattrs, a file with holes" % (files, BIG))

elif mode == "delete":
    s = json.load(open(state))
    for n in range(0, s["files"], 2):
        os.unlink(path_of(n))
    for n in range(0, 1000, 2):
        os.unlink(os.path.join(root, "links", "hard-%d" % n))
        os.unlink(os.path.join(root, "links", "sym-%d" % n))
    s["deleted"] = True
    json.dump(s, open(state, "w"))
    print("deleted every second file and link")

else:
    s = json.load(open(state)); bad = []
    for n in range(s["files"]):
        p = path_of(n)
        gone = s["deleted"] and n % 2 == 0
        if gone:
            if os.path.exists(p): bad.append("still there: " + p)
            continue
        with open(p, "rb") as f:
            if f.read() != body(n): bad.append("content: " + p)
    for n in range(1000):
        hard = os.path.join(root, "links", "hard-%d" % n); sym = os.path.join(root, "links", "sym-%d" % n)
        if s["deleted"] and n % 2 == 0:
            if os.path.lexists(hard) or os.path.lexists(sym): bad.append("link still there: %d" % n)
            continue
        if open(hard, "rb").read() != body(n): bad.append("hard link content %d" % n)
        if os.stat(hard).st_nlink != 2: bad.append("link count %d: %d" % (n, os.stat(hard).st_nlink))
        if os.readlink(sym) != "../tree/" + os.path.relpath(path_of(n), os.path.join(root, "tree")): bad.append("symlink %d" % n)
        if os.getxattr(path_of(n), "user.doze.n") != b"value-%d" % n: bad.append("xattr %d" % n)
    if os.getxattr(os.path.join(root, "links"), "user.doze.big") != b"x" * 3000: bad.append("big xattr")
    if sha_of(os.path.join(root, "big")) != s["big"]: bad.append("the 2 GiB file")
    holes = os.path.join(root, "holes")
    if sha_of(holes) != s["holes"]: bad.append("the file with holes")
    st = os.stat(holes)
    if st.st_size != (5 << 30) + 123 + len(b"piece at %d" % ((5 << 30) + 123)) or st.st_blocks * 512 > 1 << 20: bad.append("holes were filled: %d bytes on disk" % (st.st_blocks * 512))
    count = sum(len(f) for _, _, f in os.walk(os.path.join(root, "tree")))
    want = s["files"] // 2 if s["deleted"] else s["files"]
    if count != want: bad.append("%d files in the tree, expected %d" % (count, want))
    for line in bad[:20]: print("WRONG:", line)
    print("verified %d files, the links, the xattrs, the big file and the holes: %d wrong" % (count, len(bad)))
    sys.exit(1 if bad else 0)
