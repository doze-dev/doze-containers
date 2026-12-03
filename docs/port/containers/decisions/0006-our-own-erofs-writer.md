# 0006. Our own EROFS writer

Status: taken while building, for the owner to confirm (STATUS.md, "Taken here, for the owner to confirm").

## Context

Converting layers to EROFS on the host (decision 0005) needs an EROFS writer on macOS, Linux and Windows.
`mkfs.erofs` (erofs-utils) is a C tool that would have to be built, signed and shipped for each platform.

## Decision

`doze-oci` writes EROFS images itself, from our own tar reader (gzip, zstd). The converter carries the lower
layers' directory metadata forward, so a directory a layer implies but never names keeps the lower layer's owner
and mode under overlayfs. The largest layer of a pull is read into its image while it downloads.

## Consequences

- Nothing extra ships on three platforms.
- Correctness is ours to prove. Checked by `fsck.erofs` and by stacking the images with overlayfs on Linux 6.8 and
  comparing with Docker's own unpacking, path by path and byte by byte.
- Not done: compression; images with extended attributes or device nodes.

## Evidence

- [spikes/e0-containers/erofs-oracle/README.md](../../../../spikes/e0-containers/erofs-oracle/README.md).
- [STATUS.md](../STATUS.md), `doze-oci` row and "Found on the way" (the implied directories; the `tar` crate
  misreading a binary extended attribute with a newline).
- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "The pull: the largest layer converted
  while it downloads": about 1 s off a postgres:16 pull.
