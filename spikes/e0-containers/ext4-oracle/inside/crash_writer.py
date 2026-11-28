#!/usr/bin/env python3
"""crash_writer.py DIR LOG ROUND: writes to DIR until the disk goes away.

Most of what it does is churn nobody waits for: files made, appended to, renamed and removed. Now and then it writes
a file under DIR/durable, flushes the file and its directory, and only then adds a line to LOG (which is outside the
file system): those files must be there, whole, after the journal is replayed."""
import hashlib, os, random, sys

root, log, round_no = sys.argv[1], sys.argv[2], int(sys.argv[3])
rnd = random.Random(round_no)
churn = os.path.join(root, "churn-%d" % round_no); durable = os.path.join(root, "durable")
os.makedirs(churn, exist_ok=True); os.makedirs(durable, exist_ok=True)
out = open(log, "a")
names = []
n = 0
try:
    while True:
        n += 1
        op = rnd.random()
        if op < 0.45 or not names:
            sub = os.path.join(churn, "d%d" % rnd.randrange(40)); os.makedirs(sub, exist_ok=True)
            p = os.path.join(sub, "f%d" % n)
            with open(p, "wb") as f: f.write(os.urandom(rnd.randrange(1, 20000)))
            names.append(p)
        elif op < 0.60:
            with open(rnd.choice(names), "ab") as f: f.write(os.urandom(rnd.randrange(1, 50000)))
        elif op < 0.75:
            i = rnd.randrange(len(names)); q = names[i] + "r"
            os.rename(names[i], q); names[i] = q
        elif op < 0.92:
            os.unlink(names.pop(rnd.randrange(len(names))))
        else:
            data = os.urandom(rnd.randrange(1, 100000))
            p = os.path.join(durable, "r%d-%d" % (round_no, n))
            fd = os.open(p, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644)
            os.write(fd, data); os.fsync(fd); os.close(fd)
            d = os.open(durable, os.O_RDONLY); os.fsync(d); os.close(d)
            out.write("%s %s\n" % (os.path.basename(p), hashlib.sha256(data).hexdigest())); out.flush()
except OSError as e:
    print("writer: stopped after %d operations: %s" % (n, e.strerror))
