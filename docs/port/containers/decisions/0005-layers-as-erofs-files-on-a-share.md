# 0005. Layers: one EROFS image per layer, stacked with overlayfs, files of a read-only virtio-fs share

Status: taken while building (29 Nov 2026), for the owner to confirm (STATUS.md, "Taken here, for the owner to
confirm").

## Context

PLAN 4 says layers are pulled on the host and converted once to read-only images mounted with overlayfs, so there
is no file-by-file unpack. Two questions were left: one image per layer or one flattened image per image, and how
a new image reaches a VM that is already running. Virtualization.framework attaches block devices only when a VM
starts, and images are pulled while it runs.

## Decision

- Each layer is converted at pull to one uncompressed EROFS image, keyed by chain id (the layer and everything
  under it). A container's root is overlayfs with one `lowerdir+` per layer and a writable layer on the data disk.
- On macOS the converted-layers directory is a read-only virtio-fs share (tag `doze-layers`, at `/layers`), and
  the agent mounts each layer file as file-backed EROFS with `directio` (Linux 6.12 and later; no loop device).
- On a Linux host the same files are mounted file-backed where the kernel can, else through a loop device; one
  mount per layer file, shared by every container, kept 10 minutes after its last container.

## Consequences

- A new layer costs the running VM nothing: visible in about a millisecond, no attach, no copy. The VM boots with
  no layer disks.
- Layers are shared between images; garbage collection is `unlink`, disk usage is `stat`.
- With `directio` the guest holds one copy of a layer's pages, as with a block device; without it, two.
- Disk: every pulled layer is stored twice, compressed blob and EROFS image. On Linux 6.8 that was 1,578 MB
  against Kiri's 1,079 MB, which unpacks at first run instead (its first run is then 1.2-1.3 s cold, ours 42-67
  ms). Compressed EROFS (lz4) would shrink it; not built.

## Evidence

- [spikes/e0-containers/engine/LAYERS.md](../../../../spikes/e0-containers/engine/LAYERS.md): virtio-fs with
  `directio` against boot-time disks, NBD over vsock, USB hot-attach, a pool disk and a loop device, on postgres:16's
  largest layer (344 MB).
- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "Linux host, fourth session", "Head-to-head,
  kernel 6.8" and "The first run after a pull".
