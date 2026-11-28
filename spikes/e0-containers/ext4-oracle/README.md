# The ext4 oracle

Checks the images `crates/doze-ext4` formats against real e2fsprogs and two real Linux kernels.

```
./oracle.sh            # everything: about 15 minutes
./oracle.sh inside     # the part in a privileged container on the Docker engine's kernel
./oracle.sh vm         # the part on our own kernel under Virtualization.framework
./oracle.sh agent      # the guest agent's own tests on data disks made by our mkdisk
./fixtures.sh          # makes crates/doze-ext4/tests/fixtures again with real mke2fs
```

Needs a Docker engine that allows `--privileged` (Colima), the Rust target `aarch64-unknown-linux-musl`, and for `vm`
an Apple silicon Mac with `../guest-boot/out/Image` built with `CONFIG_EXT4_FS`. It builds `examples/mkdisk` for Linux
and for the host, a small image with e2fsprogs (`Dockerfile`, from `alpine:3.20`), prints one line a check and a
table, and exits non-zero if any check failed. Results are left in `work/out/`.

What it does (`inside/run.sh`, `vm/init.sh`):

- **(a) `e2fsck -fn`** on our image for each line of `inside/cases.txt` (size, bytes per inode, reserved %, journal
  blocks): exit status 0, which is no complaint of any kind.
- **(b) against `mke2fs`** with the same options: every byte of the two images compared over their data
  (`inside/sparsecmp.py`, which names the structure a differing byte is in), and `dumpe2fs` of both diffed. Then
  against the lazy command, where the one expected difference is each group's `ITABLE_ZEROED` flag.
- **(c) the kernel**: a 64 GiB image mounted and left alone must not grow (no lazy inode-table zeroing); then on an
  8 GiB image 50,000 small files in a deep tree, a 2 GiB file, 1000 hard links, 1000 symlinks, 1001 extended
  attributes (one too big for its inode) and a file with holes are written, read back, half removed, and read back
  again after a remount; the kernel log must hold nothing about the device but its mounts; `e2fsck -fn` after.
- **(d) crashes**: the image is a loop device under a device-mapper `linear` target; while `inside/crash_writer.py`
  writes, the target is swapped for `error`, so not one more write reaches the image: what the file holds then is
  what a host crash at that instant leaves. A copy of it is mounted (the journal is replayed), every file the writer
  had flushed before the cut must be there whole, and `e2fsck -fn` must be clean. 24 cuts, at 0.09 to 3.8 seconds
  into the writing, each going on from the image the one before recovered, a fresh image every sixth.
- **(e) full**: a 256 MiB image filled to `ENOSPC`, counts and `e2fsck`, emptied, counts again; a 64 MiB image with 16
  inodes filled to `ENOSPC` on inodes.
- **(f) our kernel**: an 8 GiB image made by the macOS build of `mkdisk` is attached read-write to a VM running
  `guest-boot/out/Image`; the guest mounts it, writes 3000 files and 64 MiB of random bytes, a hard link, a symlink
  and a file with a hole, remounts, reads everything back, removes half, unmounts; `e2fsck -fn` from the host after.

- **(c, f) as the agent mounts it**: `discard,noinit_itable,resuid=65533,resgid=65533,nosuid,nodev` on both kernels,
  on an image with 1% reserved and a 64 MiB journal; files made and removed; the removed blocks given back to the
  host; `e2fsck -fn`.
- **(g) the guest agent's own tests**: `guest-boot/mkdata.sh --fsck` on our image, then `vmtest clean-stop` and
  `vmtest volumes` (postgres on a volume, copy-up against Docker's, a power cut, discard) with every data disk made
  by our `mkdisk`. `mkdata.sh` has no hook for another formatter, so `agent/docker` stands in for `docker` on `PATH`
  and answers the one `docker run ... mke2fs` call with `mkdisk`; nothing of the agent's is edited.

## Result

2026-11-29, `mke2fs` 1.47.0 (Alpine 3.20), Linux 6.8.0-117-generic aarch64 (Colima) and our Linux 6.18.58 (arm64,
Virtualization.framework, macOS 27):

| Check | Cases | Passed | |
|---|---|---|---|
| (a) `e2fsck -fn` on our image | 50 | all | 64 MiB to 16 TiB less a block; also after a mount, with a creation time in 2049, and the one layout where we differ from `mke2fs` on purpose |
| (b) bytes against `mke2fs -E assume_storage_prezeroed=1` | 48 | all | **identical**, no byte set aside: the 47 lines of `inside/cases.txt` and a root directory owned by 100000:70000 |
| (b) `dumpe2fs` against the same | 43 | all | no field differs (images up to 2 TiB: above that the dump is tens of MB) |
| (b) against `mke2fs -E lazy_itable_init=1,lazy_journal_init=1` | 6 | all | 64 MiB, 1 GiB, 64 GiB: only `ITABLE_ZEROED` and the descriptor checksums differ |
| (c) 64 GiB mounted 20 s on 6.8 | 2 | all | 648 KiB on disk before, 648 KiB after |
| (c) mount, workload, remount, kernel log, journal features, `e2fsck` on 6.8 | 12 | all | 50,000 files verified, 25,000 after the removal and a remount; the kernel set `journal_64bit journal_checksum_v3` |
| (d) the disk cut away mid-write | 24 cuts | all | 24 of 24 needed and got a journal replay; every flushed file intact (up to 4,974 at a cut); `e2fsck -fn` clean after each |
| (e) full of data, full of inodes | 9 | all | `ENOSPC` at 237,846,528 bytes of 256 MiB; the 1,310 blocks left are the kernel's own reserve; all 59,379 free again after removing; exactly 5 files fit 16 inodes |
| (f) our kernel 6.18.58 | 12 | all | no ext4 or jbd2 line in its log but the mounts; `e2fsck -fn` clean from the host |
| (c) the agent's mount options on 6.8 | 6 | all | 1% held back; 300 MiB written and removed comes off the image on the host |
| (g) the guest agent's tests on our images | 3 | all | `mkdata.sh --fsck` clean; `clean-stop`; `volumes`: 21 of 21, `e2fsck -fn` clean after its power cut |

The exact reference command is in `work/out/mke2fs-command.txt` after a run:

```
E2FSPROGS_FAKE_TIME=1700000000 mke2fs -q -F -t ext4 -b 4096 -I 256 -m 0 -i 8192 -e remount-ro \
  -U 0f1e2d3c-4b5a-4978-8695-a4b3c2d1e0ff -L doze-data -O ^resize_inode,^orphan_file,^metadata_csum_seed \
  -E assume_storage_prezeroed=1,nodiscard,root_owner=0:0,hash_seed=64dcbfcc-9fb7-6cd8-8804-e7113b005b93 <file> <size>
```

Not covered: see "Not verified" in `crates/doze-ext4/NOTES.md`.
