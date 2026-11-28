# Doze Containers: status

What is built, stage by stage of [PLAN.md](PLAN.md) section 11. Design and experiments are in the other files of this folder.

## Rule for this period

Until doze-kafka, doze-app and doze-aws are wrapped up, containers work is **platform work only**: new crates that nothing
else in the workspace depends on. `cargo tree -i <crate>` must show the crate alone. Nothing in the CLI, the daemon, the app
or doze-aws changes.

## E1: `doze-oci` (in progress)

| Slice | State | Notes |
|---|---|---|
| Digests (`sha256`, `sha512`), streaming verifier | done 2026-11-28 | parsed strictly, so a digest is always safe as a file name |
| References, Docker CLI normalisation | done 2026-11-28 | `alpine` is `docker.io/library/alpine:latest`; property-tested to print back to themselves |
| Platforms and index selection | done 2026-11-28 | aliases (`aarch64`, `x86_64`, `armhf`); attestation manifests are never selected |
| Manifests, indexes, image configs (OCI and Docker media types) | done 2026-11-28 | size and layer limits; foreign layers and schema 1 refused |
| Blob store on the `doze-fs` seam | done 2026-11-28 | tested with a power cut after every operation of a write, every way the simulated disk loses data |
| Layer reading: tar, gzip, zstd (several frames, skippable frames), whiteouts, path safety, diff ids | done 2026-11-28 | our own tar reader (PAX records are length-prefixed and binary; the `tar` crate splits them on newlines). Checked on the 19 layers of `alpine:3.20`, `postgres:16` and `node:22-slim` from Docker Hub: every diff id matches the image's config |
| Layer conversion to EROFS | done 2026-11-28 | our own writer in Rust, one pass, memory by file count; whiteouts as overlayfs reads them. **Checked against a real kernel:** `fsck.erofs` clean, and the overlay stack of our images is identical, path by path and byte by byte, to Docker's unpacking of `alpine:3.20`, `node:22-slim` and `postgres:16` (`spikes/e0-containers/erofs-oracle`). Decision taken: own writer, so no tool ships on three platforms. Not done: compression, the superblock checksum, compact inodes |
| Registry client: token and basic auth, pull by tag or digest, platform selection, redirects | done 2026-11-28 | the HTTP transport is the caller's (a trait), so the crate has no sockets; the client follows redirects itself so the registry's token never reaches a storage host. Pulled live (with `curl` as the transport, `examples/pull.rs`) from Docker Hub, quay.io, gcr.io, ghcr.io, public.ecr.aws and mcr.microsoft.com. Not done: resuming a half-fetched layer, parallel layer fetches, identity-token (OAuth refresh) logins, credential helpers, mirrors |
| Fuzz targets in CI | not started | the property tests cover the parsers for now |
| The image suite of PLAN section 5 pulled and converted | not started | E1's gate |

Found by the tests: staging a blob in a separate directory and renaming it into place can lose an acknowledged blob to a
power cut, because the staging directory's entry was never flushed. Blobs are staged in the directory they will live in.

The index, manifest and config Docker Hub served for those three images are in `crates/doze-oci/tests/fixtures` and are
read by `tests/real.rs`. Not verified: zstd layers from a real registry (the three images are gzip), images with extended
attributes or device nodes, and registries other than Docker Hub.
