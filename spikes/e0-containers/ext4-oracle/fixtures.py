#!/usr/bin/env python3
"""Runs mke2fs for each case of the table and writes, per case, either every non-zero block of the image
(NAME.blocks: records of an 8-byte little-endian block number and the 4096 bytes) or a CRC32C of every non-zero block
(NAME.crcs: records of an 8-byte block number and a 4-byte checksum, both little-endian). The CRC32C here is this
script's own, bit by bit."""
import os, struct, subprocess, sys

OUT = sys.argv[1]
UUID = "0f1e2d3c-4b5a-4978-8695-a4b3c2d1e0ff"
SEED = "64dcbfcc-9fb7-6cd8-8804-e7113b005b93"   # doze_ext4::Options::hash_seed for that UUID; a test pins it
TIME = "1700000000"
# name, size, bytes per inode, reserved %, journal blocks (0: default), whole blocks?
CASES = [
    ("64m", "64M", 8192, 0, 0, True),
    ("1g", "1G", 8192, 0, 0, True),
    ("100m", "100M", 8192, 0, 0, False),
    ("1g-short-tail", "1048976K", 8192, 0, 0, False),
    ("8g", "8G", 8192, 0, 0, False),
    ("3g-journal-640m", "3000000K", 8192, 0, 163840, False),
    ("32g-small-files-reserve", "34000000K", 4096, 10, 0, False),
    ("64g", "64G", 8192, 0, 0, False),
    ("1t", "1T", 8192, 0, 0, False),
]

TABLE = []
for i in range(256):
    c = i
    for _ in range(8):
        c = (c >> 1) ^ 0x82F63B78 if c & 1 else c >> 1
    TABLE.append(c)

def crc32c(data):
    c = 0xFFFFFFFF
    for b in data:
        c = (c >> 8) ^ TABLE[(c ^ b) & 0xFF]
    return c ^ 0xFFFFFFFF

def command(path, size, ratio, reserved, journal):
    cmd = ["mke2fs", "-q", "-F", "-t", "ext4", "-b", "4096", "-I", "256", "-m", str(reserved), "-i", str(ratio),
           "-e", "remount-ro", "-U", UUID, "-L", "doze-data",
           "-O", "^resize_inode,^orphan_file,^metadata_csum_seed",
           "-E", "assume_storage_prezeroed=1,nodiscard,root_owner=0:0,hash_seed=" + SEED]
    if journal:
        cmd += ["-J", "size=%d" % (journal // 256)]
    return cmd + [path, size]

def data_blocks(path):
    fd = os.open(path, os.O_RDONLY)
    size = os.fstat(fd).st_size
    pos = 0
    while pos < size:
        try:
            start = os.lseek(fd, pos, os.SEEK_DATA)
        except OSError:
            break
        end = os.lseek(fd, start, os.SEEK_HOLE)
        for at in range(start - start % 4096, end, 4096):
            block = os.pread(fd, 4096, at).ljust(4096, b"\0")
            if block.count(0) != 4096:
                yield at // 4096, block
        pos = end
    os.close(fd)

for name, size, ratio, reserved, journal, whole in CASES:
    path = "/tmp/fixture.img"
    if os.path.exists(path):
        os.remove(path)
    cmd = command(path, size, ratio, reserved, journal)
    subprocess.run(cmd, check=True, env=dict(os.environ, E2FSPROGS_FAKE_TIME=TIME), stdout=subprocess.DEVNULL)
    target = os.path.join(OUT, "mke2fs-%s.%s" % (name, "blocks" if whole else "crcs"))
    count = 0
    with open(target, "wb") as f:
        for number, block in data_blocks(path):
            f.write(struct.pack("<Q", number))
            f.write(block if whole else struct.pack("<I", crc32c(block)))
            count += 1
    print("%-28s %6d blocks  %s" % (os.path.basename(target), count, " ".join(cmd[1:])))
    os.remove(path)
print(subprocess.run(["mke2fs", "-V"], capture_output=True, text=True).stderr.strip())
