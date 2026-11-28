# Doze Containers: status

What is built, and how each piece was checked. The design is in [PLAN.md](PLAN.md); the experiments are in the other files of
this folder. Last updated 2026-11-28.

## Rule for this period

Until doze-kafka, doze-app and doze-aws are wrapped up, containers work is **platform work only**: new crates that nothing
else in the workspace depends on. `cargo tree -i <crate>` must show the crate alone, or only other containers crates.
Nothing in the CLI, the daemon, the app or doze-aws changes.

## The crates

| Crate | What it is | Checked by | Not checked |
|---|---|---|---|
| `doze-oci` | Digests, references, platforms, manifests, image configs; a content-addressed blob store on the `doze-fs` seam; a layer reader (our own tar reader, gzip, zstd); a layer-to-EROFS converter; a registry pull client over a caller-supplied HTTP transport | 108 tests. Power cut after every operation of a blob write. The 19 layers of `alpine:3.20`, `postgres:16`, `node:22-slim`: every diff id matches. EROFS: `fsck.erofs` clean and the overlay stack identical to Docker's unpacking, path by path and byte by byte, on Linux 6.8 (`spikes/e0-containers/erofs-oracle`). Pulls, live, from Docker Hub, quay.io, gcr.io, ghcr.io, public.ecr.aws, mcr.microsoft.com | zstd layers from a real registry; images with extended attributes or device nodes; `linux/amd64` conversion; resuming a half-fetched layer; parallel fetches; OAuth refresh-token logins; credential helpers; EROFS compression |
| `doze-registry` | The OCI Distribution API as request handling over the blob store: uploads (chunked, monolithic, mount), manifests, tags, catalog, referrers, deletion, garbage collection; all state crash-safe | 58 tests on the simulated disk, power cuts included. Real clients and the OCI conformance suite: **in progress** | see its `NOTES.md` |
| `doze-dockerapi` | The Docker Engine API's wire contract without a server: routing for the 54 endpoints real clients used, the stream codecs (8-byte multiplexing, chunked, JSON lines), request and response bodies, Docker's small parsers | 127 tests. **All 423 requests** captured from the docker CLI, Compose, buildx and Testcontainers in S2 route, and all 32 captured bodies parse (`tests/captured.rs`). Messages checked against moby v28 source where its `NOTES.md` says so | responses against a real client; API-version-specific bodies; `stats`, `cp` tar handling |
| `doze-compose` | A reader for Compose files: merge, `include`, `extends`, interpolation, `.env`, every short syntax, a typed model, profiles, start order | 114 tests, written from the compose-go sources. A differential test against `docker compose config`: **in progress** | see its `NOTES.md` |
| `doze-runspec` | From an image config and a request to exactly what to start: argv, environment, user and groups, capabilities, cgroup v2 values, the mount plan, generated `/etc` files, restart and health state machines | **in progress** | |
| `doze-containers-policy` | When the VM and each service sleep and wake (PLAN 4.2), as state machines fed events and a clock; the learned warm window; the wake budget as code | 28 tests, with property tests that the VM is never stopped while held and that nothing on the wake path retries by itself | the numbers themselves on Linux and Windows (E0 there is not run) |

Subagents wrote `doze-registry`, `doze-dockerapi`, `doze-compose` and `doze-runspec` from written briefs. Their tests and the
checks named above were run again here; their code was not read line by line. Each has a `NOTES.md` with a "Not verified"
list that is the honest edge of what is known.

## The pieces meet

`spikes/e0-containers/erofs-boot`: a 7 MB kernel of ours (Linux 6.18.58, `mini.config` + `run.config`) boots under
Virtualization.framework with `doze-oci`'s EROFS layer images attached as read-only disks, stacks them with overlayfs and
runs the image's program. `alpine:3.20` 171 ms, `node:22-slim` 193 ms, and `postgres:16` (13 layers) through `initdb`,
server start and a query in 670 ms, each measured once from VM start. No Docker, containerd or runc is involved.

## Found on the way

- Staging a blob in a separate directory and renaming it into place can lose an acknowledged blob to a power cut. Blobs
  are staged in the directory they will live in.
- The `tar` crate splits PAX records on newlines, so a binary extended attribute with a newline byte in it (a file
  capability can have one) is misread. Layers are read by our own reader.
- A layer may put files in a directory it never mentions. Stacked with overlayfs, an invented directory would replace the
  lower layer's owner and mode, so the converter carries the lower layers' directory metadata forward.

## Decisions taken while building (say if any should change)

- **Our own EROFS writer**, not a carried tool, so nothing extra ships on three platforms.
- **One EROFS image per layer, stacked with overlayfs**, not one flattened image per image: layers stay shared between images.
- **The HTTP transport is not in `doze-oci`**: the engine supplies it, so the crate has no sockets and no TLS stack.
- **Nothing on a wake path retries by itself**: a failed VM or service start is shown, and the next request tries again.

## Not built yet, and why

| Piece | Why not yet |
|---|---|
| The control protocol (clients to engine) and the guest protocol (engine to agent) | they carry `doze-runspec`'s types; next once that crate lands |
| `doze-guest`, the agent that does the syscalls (namespaces, cgroups, pivot_root) | Linux only and the one crate that needs `unsafe`; its test loop exists now (`erofs-boot`) |
| The engine daemon, the Docker socket, the VM lifecycle in Rust | this is where the pieces hook into each other and into Doze; after the three products wrap up |
| Linux and Windows measurements (E0) | need the machines |
| Fuzz targets in CI | CI changes are outside the rule above; the property tests cover the parsers for now |
