# 0007. Our own ext4 formatter

Status: the owner's decision (29 Nov 2026).

## Context

The VM's data disk (writable layers, volumes) is an ext4 image. At first it was cloned from a template made by
`mke2fs` in a container (`guest-boot/mkdata.sh`), which needs a Linux with e2fsprogs at build time and ships a
template file.

## Decision

`doze-ext4` formats an empty, sparse ext4 image on the host: one profile, the image `mke2fs` 1.47.0 makes for the
same options, written through `doze-fs`. The engine formats the data disk on first use: 64 GiB sparse, a 64 MiB
journal (mke2fs's table would give 512 MiB at 64 GiB), the real time and a random UUID.

## Consequences

- No `mke2fs`, no template asset. A new data disk is about 1.7 MB on the host.
- The formatter only formats; it never reads, repairs or resizes.
- Not covered: x86-64 kernels, Windows hosts, e2fsprogs other than 1.47.0.

## Evidence

- [crates/doze-ext4/NOTES.md](../../../../crates/doze-ext4/NOTES.md), "Compared with mke2fs":
  byte-identical to `mke2fs` 1.47.0 on 48 option sets, `e2fsck` clean, 24 crash cuts with journal replay.
- [spikes/e0-containers/ext4-oracle/README.md](../../../../spikes/e0-containers/ext4-oracle/README.md).
- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "Pass 2", "What was built", step 3.
