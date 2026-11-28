# Golden images from real mke2fs

Made by `spikes/e0-containers/ext4-oracle/fixtures.sh` (which runs `fixtures.py` in a container) with `mke2fs` 1.47.0
from Alpine 3.20's `e2fsprogs`, on Linux 6.8 arm64. Run it again to make them again; the files come out the same.

Every image was made with

```
E2FSPROGS_FAKE_TIME=1700000000 mke2fs -q -F -t ext4 -b 4096 -I 256 -m <reserved %> -i <bytes per inode> \
  -e remount-ro -U 0f1e2d3c-4b5a-4978-8695-a4b3c2d1e0ff -L doze-data \
  -O ^resize_inode,^orphan_file,^metadata_csum_seed [-J size=<MiB>] \
  -E assume_storage_prezeroed=1,nodiscard,root_owner=0:0,hash_seed=64dcbfcc-9fb7-6cd8-8804-e7113b005b93 \
  <file> <size>
```

The hash seed is the one `doze_ext4::Options::hash_seed` derives from that UUID (a test pins it).

| File | Size | `-i` | `-m` | `-J size=` | What is kept |
|---|---|---|---|---|---|
| `mke2fs-64m.blocks` | 64M | 8192 | 0 | default | every non-zero block (11) |
| `mke2fs-1g.blocks` | 1G | 8192 | 0 | default | every non-zero block (21) |
| `mke2fs-100m.crcs` | 100M | 8192 | 0 | default | a checksum of every non-zero block (11) |
| `mke2fs-1g-short-tail.crcs` | 1048976K | 8192 | 0 | default | checksums (21); the ninth group is left out |
| `mke2fs-8g.crcs` | 8G | 8192 | 0 | default | checksums (31) |
| `mke2fs-3g-journal-640m.crcs` | 3000000K | 8192 | 0 | 640 | checksums (30); the journal's five extents need a block |
| `mke2fs-32g-small-files-reserve.crcs` | 34000000K | 4096 | 10 | default | checksums (100) |
| `mke2fs-64g.crcs` | 64G | 8192 | 0 | default | checksums (161) |
| `mke2fs-1t.crcs` | 1T | 8192 | 0 | default | checksums (2980) |

Formats, all little-endian:

- `.blocks`: records of an 8-byte block number and the block's 4096 bytes, in order. Blocks not listed are zeros.
- `.crcs`: records of an 8-byte block number and the 4-byte CRC32C of the block (the usual one, inverted going in and
  coming out), computed by `fixtures.py`'s own implementation. Blocks not listed are zeros.

`tests/golden.rs` formats the same options with this crate and requires the same blocks, byte for byte (or checksum
for checksum), and no others.
