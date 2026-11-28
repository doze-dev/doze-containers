# Doze Containers: status

What is built, and how each piece was checked. The design is in [PLAN.md](PLAN.md); the experiments are in the other files of
this folder. Last updated 2026-11-28.

## Rule for this period

Until doze-kafka, doze-app and doze-aws are wrapped up, containers work is everything that can be built and run **on its
own**: the containers crates may depend on each other, and the engine is a standalone daemon with its own socket and its
own test client. Nothing in the doze CLI, the doze daemon, the app or doze-aws changes, and nothing outside the containers
crates depends on them (owner's direction, 2026-11-29: "do all that we can independently without linking it to the doze
app yet").

## The crates

| Crate | What it is | Checked by | Not checked |
|---|---|---|---|
| `doze-oci` | Digests, references, platforms, manifests, image configs; a content-addressed blob store on the `doze-fs` seam; a layer reader (our own tar reader, gzip, zstd); a layer-to-EROFS converter; a registry pull client over a caller-supplied HTTP transport | 108 tests. Power cut after every operation of a blob write. The 19 layers of `alpine:3.20`, `postgres:16`, `node:22-slim`: every diff id matches. EROFS: `fsck.erofs` clean and the overlay stack identical to Docker's unpacking, path by path and byte by byte, on Linux 6.8 (`spikes/e0-containers/erofs-oracle`). Pulls, live, from Docker Hub, quay.io, gcr.io, ghcr.io, public.ecr.aws, mcr.microsoft.com | zstd layers from a real registry; images with extended attributes or device nodes; `linux/amd64` conversion; resuming a half-fetched layer; parallel fetches; OAuth refresh-token logins; credential helpers; EROFS compression |
| `doze-registry` | The OCI Distribution API as request handling over the blob store: uploads (chunked, monolithic, mount), manifests, tags, catalog, referrers, deletion, garbage collection; all state crash-safe; an upload's file becomes the blob by rename | 64 tests on the simulated disk, power cuts included. **The OCI conformance suite v1.1.1: 75 run, 0 failed**, all four workflows. skopeo, crane, regctl and `doze-oci`'s own client against a real listener; a 2.5 GiB blob in 640 chunks; about 7,400 chunk requests of `postgres:16` | `docker push` itself (needs TLS); uploads over 2.5 GiB; see `NOTES.md` |
| `doze-dockerapi` | The Docker Engine API's wire contract without a server: routing for the 54 endpoints real clients used, the stream codecs, request and response bodies, Docker's small parsers | 127 tests. **All 423 requests** captured from the docker CLI, Compose, buildx and Testcontainers in S2 route, and all 32 captured bodies parse | responses against a real client; API-version-specific bodies; `stats`, `cp` tar handling |
| `doze-compose` | A reader for Compose files: merge, `include`, `extends`, interpolation, `.env`, every short syntax, a typed model, profiles, start order | 120 tests. **Compared with `docker compose` 5.4 on 1,032 cases and 4,819 fields**, with refusal reasons and warnings; 22 cases run on a real engine for the environment and command a container gets. Left by decision: unknown keys are a warning (owner, 2026-11-28), `ipam.config` merges by subnet | other Compose versions; `select` with targets |
| `doze-runspec` | From an image config and a request to the whole plan the agent executes (`RunPlan`): argv, environment, user and groups, capabilities, device rules, cgroup v2 values, mounts, generated `/etc` files; restart and health state machines | 103 tests. **Compared with a real Docker engine (Moby 29.5.2, runc 1.3.5) on 256 recorded cases: 10,641 of 10,654 fields agree**; the 13 left are deliberate | Moby 27/28, runc 1.2, cgroup v1, the systemd cgroup driver |
| `doze-containers-policy` | When the VM and each service sleep and wake (PLAN 4.2), as state machines fed events and a clock; the learned warm window; the wake budget as code | 28 tests, with property tests that the VM is never stopped while held and that nothing on the wake path retries by itself | the numbers themselves on Linux and Windows (E0 there is not run) |
| `doze-containers-proto` | The control protocol (clients to the engine) and the guest protocol (the engine to the agent), as wire types and a codec, framed as `doze-control` frames its own | 10 tests that hold the wire lines byte for byte | nothing speaks the control protocol yet |
| `doze-guest` | The agent: PID 1 in the VM and the container runtime. Namespaces, cgroup v2, overlay over EROFS layer disks, `pivot_root`, capabilities, a device filter (eBPF) and Docker's default seccomp profile, exec, freeze, OOM and memory-pressure reporting. 901 KB static. All `unsafe` in `src/sys/` (18 blocks) | 69 tests on macOS, 23 more as root on Linux 6.8, **97 checks in a VM on our own 6.18 kernel**, including about 25 escape attempts that fail in a default container and succeed in a privileged one. Runs `alpine`, `node` and `postgres` through their own entrypoints | x86-64; a plain Linux host; rootless; networking beyond loopback; named volumes; vsock (the channel is the virtio console); side by side with Docker |

Subagents wrote `doze-registry`, `doze-dockerapi`, `doze-compose`, `doze-runspec` and `doze-guest` from written briefs. Their tests and the
checks named above were run again here; their code was not read line by line. Each has a `NOTES.md` with a "Not verified"
list that is the honest edge of what is known.

## The pieces meet

`spikes/e0-containers/guest-boot`: a kernel of ours (Linux 6.18.58, 7.9 MB) boots under Virtualization.framework with
`doze-guest` as PID 1 and `doze-oci`'s EROFS layer images as read-only disks. Driven over the guest protocol with plans
from `doze-runspec`, it runs the real images through their own entrypoints. No Docker, containerd or runc is involved.

Measured by the agent's harness on a busy machine, so upper bounds (ten runs, median / worst): VM start to agent ready
149 / 167 ms with one layer disk and 310 / 318 ms with nineteen; container start to first output 3.6 / 4.9 ms for
`alpine` with both filters on; `postgres:16` from start to accepting connections, `initdb` included, 505 to 531 ms.
Not measured: any of it after the VM has sat idle, which is where macOS adds its penalty (EXPERIMENTS.md).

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
| Container networking (a bridge, published ports, DNS between containers), named volumes, virtio-fs binds, vsock | the next standalone pieces of the agent; none needs the rest of Doze |
| The engine daemon, the Docker socket, the VM lifecycle in Rust | this is where the pieces hook into each other and into Doze; after the three products wrap up |
| Linux and Windows measurements (E0) | need the machines |
| Fuzz targets in CI | CI changes are outside the rule above; the property tests cover the parsers for now |
