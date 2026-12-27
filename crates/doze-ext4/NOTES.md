# doze-ext4: notes

A formatter, and only that: `format(image, options)` writes an empty ext4 file system into a sparse image file through
`doze_fs::fs::FsFile`. It never reads, repairs or resizes one. It has no randomness and no clock: the caller gives the
UUID and the creation time, and the same options give the same bytes on every host.

The aim was not "a valid ext4" but **the image `mke2fs` makes**, so that everything known about `mke2fs`'s output
(kernel behaviour, `e2fsck`'s expectations, twenty years of field use) applies to ours. It is: see "Compared with
mke2fs".

## The profile

One profile, not a general `mkfs`. `dumpe2fs -h` says:

```
Filesystem features:  has_journal ext_attr dir_index filetype extent 64bit flex_bg sparse_super large_file
                      huge_file dir_nlink extra_isize metadata_csum
```

| | Value | Why |
|---|---|---|
| Block size | 4096 | The page size of every guest kernel we build; what `mke2fs` picks above 512 MiB. |
| Inode size | 256, `extra_isize` 32 | Nanosecond and post-2038 times, creation time, room for small xattrs in the inode (overlayfs's `trusted.overlay.*`, SELinux labels). |
| `64bit`, 64-byte descriptors | on | Required by `metadata_csum`'s full-width bitmap checksums, and for the 2^32 blocks of a 16 TiB image. |
| `extent` | on | Every file this writes (root, `lost+found`, the journal) is extent-mapped. |
| `flex_bg`, 16 groups | on | Bitmaps and inode tables of 16 groups packed at the start of the first: fewer seeks, and fewer blocks to write in a sparse image. |
| `sparse_super` | on | Copies of the superblock and descriptors in groups 0, 1 and the powers of 3, 5, 7. |
| `filetype`, `dir_index`, `dir_nlink`, `large_file`, `huge_file`, `extra_isize` | on | What every ext4 since 2008 has. |
| `ext_attr` | on | `mke2fs` sets it and the kernel sets it at the first xattr anyway; default mount options are `user_xattr`, `acl`. |
| `has_journal` | inode 8, inside | Size by `mke2fs`'s table (4 MiB under 128 MiB, up to 1 GiB from 128 GiB), or `Options::journal_blocks`. |
| `metadata_csum` | on, crc32c | Superblock, descriptors, bitmaps, inodes, directory blocks, extent blocks. The seed is the checksum of the UUID (no `metadata_csum_seed`: nothing here changes a UUID online). So no `uninit_bg`. |
| `resize_inode` | **off**, 0 reserved descriptor blocks | See "Growing". |
| `orphan_file`, `metadata_csum_seed` | off | New in e2fsprogs 1.47's defaults. Nothing here needs them, and without them the image is one any ext4 kernel of the last decade mounts. |
| `meta_bg`, `bigalloc`, `inline_data`, `encrypt`, `casefold`, `quota`, `project`, `mmp`, `fast_commit` | off | Not needed. |
| Reserved blocks | 1% by default | The guest agent mounts with `resuid=65533,resgid=65533` (an id nobody has), so the reserve is room for the agent alone when a container has filled the disk: without it a full disk stops new containers, since overlayfs cannot use a reserve. `Options::reserved_percent`, 0 to 50. |
| Bytes per inode | 8192 by default | Twice `mke2fs`'s inodes. Container layers and `node_modules` are mostly files of a few KiB; Docker hosts at 16384 run out of inodes with space left. Unused inode tables are holes in the image: the cost is 1/32 of the apparent size, nothing real. 4096 to 4 MiB accepted. |
| Errors | remount read-only | A data disk must not keep writing through corruption (`mke2fs -e remount-ro`; its default is `continue`). |
| Directory hash | half MD4, unsigned, seed derived from the UUID | The seed is four CRC32Cs of the UUID (`Options::hash_seed`): deterministic. `mke2fs` takes a random one. It is not a secret in either. |
| Superblock | revision 1, first inode 11, creator Linux, state clean, mount count 0, no maximum mount count, no check interval, `s_min_extra_isize` = `s_want_extra_isize` = 32, `s_log_groups_per_flex` 4, `s_desc_size` 64, no `s_first_meta_bg`, journal backup in `s_jnl_blocks` | As `mke2fs`. |

Limits, enforced before the file is touched: size 64 MiB to 16 TiB (rounded down to whole blocks); label at most 16
bytes without a zero; creation time up to the year 2446 (the last an inode can hold); journal 1024 to 1,048,576 blocks
and at most a quarter of the file system; root mode at most 07777.

### Lazy initialisation, thought through

`mke2fs -E lazy_itable_init=1` leaves inode tables unwritten and does **not** set `INODE_ZEROED`, so the kernel starts
an `ext4lazyinit` thread at mount that writes zeros over every inode table: for a 64 GiB image that is 2 GiB of real
writes into a file that was 600 KiB. On a block device nobody notices; in a sparse image it destroys the point.

We set `INODE_ZEROED` on every group and write nothing, which is true: the file was truncated to zero and extended, so
every block we did not write reads as zeros. This is exactly what `mke2fs` itself does when it knows the storage reads
as zeros (`-E assume_storage_prezeroed=1`, or a discard that zeroes). The oracle checks the consequence: a 64 GiB image
mounted for 20 seconds and unmounted is the same 648 KiB on disk as before, not gigabytes more.

The other flags are `mke2fs`'s: `INODE_UNINIT` on every group but 0 (no inode in use; the inode bitmap is not written
and its checksum is 0); `BLOCK_UNINIT` on every group that holds nothing but its own superblock copy, except the last
(its bitmap may need padding; an all-zero bitmap is still not written, only its checksum); `bg_itable_unused` is the
whole table, less 11 in group 0. The journal is not zeroed either (`lazy_journal_init`): its superblock says the log is
empty (`s_start` 0), so the kernel reads none of it.

The journal's own feature flags (64-bit block numbers, version-3 checksums) are **not** set by the formatter, as they
are not by `mke2fs`: the kernel turns them on at the first mount of a `64bit`, `metadata_csum` file system and rewrites
the journal's superblock at the first transaction. The oracle checks that both kernels did (`dumpe2fs` then says
`journal_64bit journal_checksum_v3`).

### Growing

No `resize_inode` means no blocks are set aside for the descriptor table to grow into. The file system can still be
grown online while its last descriptor block has free slots (64 groups, 8 GiB, per block), and the kernel's resize
code can take a file system without `resize_inode` past that by converting it to `meta_bg`. Neither was tested. The engine's way is to make data disks large
and sparse from the start, not to grow them.

### What the guest agent needs of it

`crates/doze-guest/src/ext4sb.rs` reads the superblock and refuses what it does not know. This profile is, bit for
bit, the feature set its tests have mounted so far (`guest-boot/mkdata.sh`: has_journal, ext_attr, dir_index, filetype,
extent, 64bit, flex_bg, sparse_super, large_file, huge_file, dir_nlink, extra_isize, metadata_csum), with 4096-byte
blocks and 256-byte inodes; nothing added, nothing dropped. It mounts with
`discard,noinit_itable,resuid=65533,resgid=65533`: `noinit_itable` means nothing ever zeroes an inode table, which
is why `INODE_ZEROED` and the `UNINIT` flags above must be true as written. The superblock's last-write time is
`Options::created` (with its high byte): the agent raises the guest's clock to it before mounting, so the caller must
give the real time, not 0. The agent's tests use a 64 MiB journal (`Options::journal_blocks = Some(16384)`); the
default here is `mke2fs`'s table (512 MiB at 64 GiB), which costs nothing at format but lets the journal grow to that
on the host with use: the engine should pass the size it wants.

## What is written

For 64 GiB (no reserve; a reserve changes no count), 619,520 bytes (605 KiB) in 70 writes to 161 blocks: 13 superblocks (13 KiB), 13 copies of the 8
descriptor blocks (416 KiB), 36 block bitmaps (144 KiB: the 32 flex groups' first groups and the 4 groups the journal
fills), and 8 blocks more (group 0's inode bitmap, the first block of its inode table, the root directory,
`lost+found`'s four blocks, the journal's superblock). The file is emptied, set to its length, written, and flushed
once; the superblock at offset 1024 goes last, so an image whose formatting failed has no superblock.

On disk that is 648 KiB on Linux ext4 and 1,312 KiB on macOS APFS (`du -k`: APFS rounds scattered 4 KiB writes up),
and formatting takes about 10 ms on an Apple M-series laptop, flush included. 16 TiB: 232 MiB written (25 copies of
2,048 descriptor blocks), 1.3 s.

## Compared with mke2fs

Reference: `mke2fs` 1.47.0 (Alpine 3.20's e2fsprogs), Linux 6.8.0-117 arm64 (Colima). The equivalent command:

```
E2FSPROGS_FAKE_TIME=<created> mke2fs -q -F -t ext4 -b 4096 -I 256 -m <reserved %> -i <bytes per inode> \
  -e remount-ro -U <uuid> -L <label> -O ^resize_inode,^orphan_file,^metadata_csum_seed [-J size=<MiB>] \
  -E assume_storage_prezeroed=1,nodiscard,root_owner=<uid>:<gid>,hash_seed=<Options::hash_seed> <file> <size>
```

**The images are byte-identical**: every non-zero block of `mke2fs`'s image is ours, and we write no other. Checked by
`spikes/e0-containers/ext4-oracle/oracle.sh` for 48 combinations of size (64 MiB to 16 TiB less a block), bytes per
inode (4096 to 4 MiB), reserve (0 to 50%), journal size and root owner, and in `cargo test` against nine golden images
(`tests/fixtures`). `dumpe2fs` output is therefore identical too, and the oracle diffs it as well.

The placement is `mke2fs`'s, search for search (`src/layout.rs` names the functions it repeats): tables by
`ext2fs_allocate_group_table`/`flexbg_offset`, directories by `ext2fs_new_block2`, the journal by
`get_midpoint_journal_block` and `ext2fs_fallocate`, its extent block where `extent_node_split` puts it.

Against the command with `-E lazy_itable_init=1,lazy_journal_init=1` instead of `assume_storage_prezeroed=1`, the only
difference is the one argued above: `ITABLE_ZEROED` in every group's flags, and so each descriptor's checksum (3 bytes
per descriptor per copy; nothing else).

Where we knowingly differ from what `mke2fs` would write:

| What | Ours | `mke2fs` | Why |
|---|---|---|---|
| Hash seed | derived from the UUID | random (unless `-E hash_seed=`) | No randomness in this crate. |
| Length of the image file when a short last group is left out | the size asked for | the size of the file system | The image is a disk of the size the caller asked for; the file system on it is a few blocks shorter. |
| `s_flags` on x86 | unsigned directory hash | signed (the host's `char`) | One image on every host; the kernel honours the flag either way. On arm64 `mke2fs` writes unsigned too. |
| 4096 bytes per inode **and** a short last group that is left out | 32768 inodes per group, standard 32768-block groups | shrinks its block groups (e.g. to 32560 blocks) until the inodes asked for fit | Non-standard group sizes are legal but nobody tests them. `e2fsck` is clean on ours. Only reachable at ratios within a fraction of a percent of 4096. |
| Creation times from 2038 on | inode times carry the epoch bits; the superblock's times their high bytes | 1.47.0 writes only the low 32 bits (later e2fsprogs fix this) | The kernel's encoding; the oracle reads the time back through a mount. |
| An all-zero block bitmap (a last group with nothing in it) | not written | written as a block of zeros | The same bytes; one block less on disk. |

`s_kbytes_written` ("Lifetime writes") deserves a line: `mke2fs` stores 1 + what its block cache had flushed when it
looked + a quarter of the descriptor blocks, an accident of its 8-block cache. We store the same number (`write.rs`,
`lifetime_kbytes`: every block bitmap, group 0's inode bitmap, the journal's extent block), verified on all 48
combinations, purely so that the images are identical; it is not what this crate writes (`Summary::bytes_written` is
that). The kernel adds real writes to it from the first mount.

## How it is tested

Without Docker (`cargo test -p doze-ext4`, about 20 s, most of it the 16 TiB image):

- Unit tests per structure with bytes and checksums taken from a real `mke2fs` image: group descriptor, bitmap
  checksums, inodes 1, 2, 3, 7, 8, 11, directory blocks, the journal's superblock, an extent block.
- `tests/golden.rs`: nine images against `mke2fs`'s, whole (64 MiB, 1 GiB) or by a checksum of every block.
- `tests/support/{reader,superblock,files}.rs`: a strict reader written from the on-disk format with its own
  arithmetic and its own CRC32C. It checks every checksum; every superblock field; the copies against the original;
  that no block is used twice; each group's free count, flags and bitmap against the blocks really in use; that
  everything written belongs to something and nothing written is zeros; inodes, extents, directory entries, link
  counts; the journal's superblock and that the rest of the journal and every inode table are holes.
- `tests/format.rs`: the reader over 64 MiB to 16 TiB and odd sizes; determinism; formatting over a used image; the
  sparse-write bound; a failure at each of the 14 disk operations (on `doze_fs::sim::SimFs`) is an error and leaves no
  superblock; options out of range touch nothing.
- `tests/props.rs`: random options, valid and not.

The simulated disk keeps a file as one buffer, so images above a few hundred MiB are tested on a sparse test double
of `FsFile` (`tests/support/mod.rs`) that counts writes; 64 MiB runs on `SimFs` itself and gives the same bytes.

With Docker (`spikes/e0-containers/ext4-oracle/oracle.sh`): see its README for the table of results. It also runs the guest
agent's own acceptance tests (`vmtest clean-stop` and `volumes`) on data disks made by `examples/mkdisk`.

## Not verified

- Kernels other than 6.8.0 (Ubuntu's, arm64) and our 6.18.58 (arm64). No x86-64 kernel, no 32-bit kernel.
- e2fsprogs other than 1.47.0. Byte identity is with that version; a later `mke2fs` may lay things out differently.
- Big-endian hosts. Every field is written with `to_le_bytes` (the journal's with `to_be_bytes`), so the bytes should
  not depend on the host, but no big-endian host ran the tests.
- Windows hosts: the tests ran on macOS and (the example binary, in the oracle) on Linux. On NTFS a file extended
  with `set_len` is not sparse unless marked so; that is `doze-fs`'s concern, not checked here.
- Mounting anything above 64 GiB. Sizes up to 16 TiB were checked by `e2fsck` and byte-compared with `mke2fs` (up to
  16 TiB less one block in the oracle, since the engine's own file system cannot hold a larger file; exactly 16 TiB by
  `e2fsck` on an image made on macOS), but the kernel workload, the full-disk test and the crash cuts ran on images
  of 64 MiB to 64 GiB.
- A root directory mode other than 0755, and a label other than `doze-data`: `mke2fs` has no option for the first,
  and neither was put through the oracle; the strict reader checks both.
- Online resize, in either direction, and `resize2fs` offline.
- Journal sizes above 1 GiB under a kernel workload (formatted, byte-compared and fsck'ed up to 4 GiB).
- Creation times after 2038 on our 6.18 kernel (checked on 6.8 only), and after 2106 anywhere but in the reader.
- A crash of the host during `format` itself: the image is then unfinished by contract (no superblock), and the
  caller formats again.
