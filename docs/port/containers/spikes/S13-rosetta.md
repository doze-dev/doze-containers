# S13: x86 images on Apple silicon through Rosetta

Status: first result 2026-11-28, on the same macOS machine as the rest of E0. Spike S13 of [SPIKES.md](../SPIKES.md).

**Question:** does Rosetta for Linux work inside a Virtualization.framework guest running our kind of kernel, and what does it cost against
running natively?

**Method:** the harness's new `rosetta` scenario (`spikes/e0-containers/vz/vzharness.swift`) adds a `VZLinuxRosettaDirectoryShare` as a virtio-fs
device tagged `rosetta`. The guest (Kiri's kernel, an Alpine initramfs, `vz/init-rosetta.sh`) mounts it, mounts `binfmt_misc` and registers
Rosetta as the interpreter for x86_64 ELF files. It then runs an x86_64 static busybox (Alpine's `busybox-static`, checked with `file` and
by `uname -m` printing `x86_64`) and the native arm64 busybox on the same work: a 200,000-iteration shell loop, four runs each.

**Result:**

| | native arm64 | x86_64 through Rosetta |
|---|---|---|
| Rosetta for Linux on this Mac | installed (`availability` 2) | |
| First x86 command, including loading Rosetta | | 30 to 36 ms |
| Trivial command (`true`) | 22 ms | 29 ms |
| 200,000-iteration shell loop, four runs | 288 to 320 ms | 653 to 671 ms |

- **It works,** with a kernel that has virtio-fs and `binfmt_misc` (Kiri's does). The 6.5 MB experiment kernel does not (`mini.config` has
  neither), so a Doze kernel must add `CONFIG_VIRTIO_FS`, `CONFIG_FUSE_FS` and `CONFIG_BINFMT_MISC` for this.
- **Start-up cost is small:** about 7 ms over native for a trivial command, 30 to 36 ms for the first one that loads Rosetta.
- **CPU-bound cost on this workload is about 2.2 times.** A shell loop is an interpreter-heavy, syscall-light worst case and one binary, so
  treat it as an order of magnitude and not as a number for JVM, Node or .NET.
- **The share is only offered when Rosetta for Linux is installed.** `availability` reports not supported, not installed or installed; installing
  needs a one-time system prompt (`VZLinuxRosettaDirectoryShare.installRosetta`). The first-use prompt in UX J15 is therefore required, not optional.
- **Registration detail that cost time:** the `binfmt_misc` string must reach the kernel as text with `\x` escapes. `busybox printf` converts them
  to raw bytes and the pattern then matches every ELF file, so even native binaries fail with "Exec format error".

**Not covered (G34):** real workloads (a JVM, Node, .NET and Chromium under Rosetta), memory use, the crashes users report after macOS updates,
QEMU as the fallback, multi-platform builds, AVX and other unsupported instruction sets, and Windows on ARM. These need an engine that can
run an x86 image, so they belong with the corpus.
