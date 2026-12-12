# 0016. BuildKit builds are relayed to an upstream buildkitd the engine runs

Status: option A, chosen by the coordinator and confirmed by the owner (7 Dec 2026), with the owner's conditions
below. Built in #33 (the relay) and #34 (FROM a local image, `--pull`, df and prune), with #32 (DNS at a wake).

## Context

The docker CLI uses BuildKit whatever a Linux daemon says. With buildx installed, which is every current CLI, plain
`docker build -t x .` becomes `docker buildx build` on the `docker` driver. That driver speaks BuildKit's gRPC on
`POST /grpc` and `POST /session`. An engine that answers 501 there gets buildx's `docker-container` driver
instead: it pulls `moby/buildkit`, builds, exits 0 and leaves no image. Without buildx, the classic builder runs
behind the CLI's own deprecation notice.

Measured with docker 29.7.1 + buildx 0.39.1 (macOS) and 29.1.3 + 0.30.1 (Linux).

Two things stand in the way of a plain byte relay:
- buildx's docker driver always asks for Moby's own exporter, `moby`, which an upstream buildkitd does not have.
- `/session` is a connection on which the daemon is the gRPC client and the CLI the server.

## Decision

- **The engine relays `/grpc` and `/session` to an upstream `buildkitd` it runs as a container of its own** (the
  builder). Not a builder of our own in Go (the all-Rust rule), not a solver in Rust (60 to 120 days and more),
  not the fallback.
- **The transport is `doze-h2`**: HTTP/2 and HPACK by hand, blocking, with no async runtime (decision 0002). It is
  fuzzed and tested against RFC vectors and real peers both ways.
  - `/session` is bridged into BuildKit's `Control/Session` call, its headers sent as metadata; the bridge never
    reads the session itself.
  - `Solve` is rewritten field by field. Its `moby` exporter becomes BuildKit's `image` exporter, pushing to a
    repository of the engine's own registry that belongs to that one build. The answer is rewritten to Moby's.
- **The import is that push.** The builder reaches the registry on its own `127.0.0.1` through the agent's
  `engine-ports` (`sdk-v0.5.0`): nothing listens on the host or on any network.
  - A layer the engine already has is not sent.
  - When the build ends, the image is recorded under the CLI's names and the build's repository is taken away.
  - The builder may write only to its builds' repositories, and nothing it pushes is recorded by itself.
- **The builder's image** is upstream `moby/buildkit`, pinned by digest in one file
  (`crates/doze-containers/src/build/kit/image.rs`), with a test of its shape.
  - Updating it is a reviewed change of those lines. `--builder-image` points at a company mirror.
  - It is fetched on the first build through the engine's own pull, and the build's progress says so once, with
    its size.
  - In the macOS VM it runs as root, privileged inside the VM.
  - On a Linux host, where a privileged container would be root on the machine, it runs BuildKit's rootless image,
    with no privileges. That needs `--oci-worker-no-process-sandbox`, so the container is the sandbox.
- **It is stopped, not idled,** 60 s after the last build (`--builder-idle-secs`), so that nothing it holds keeps
  the VM up. Its cache lives in a volume kept across stops and sleeps. BuildKit's own collection keeps the cache
  under 10 GB (`--builder-cache-mb`).
- **`FROM` a local image works.** The engine's registry is the builder's mirror for every registry host a local
  image names, and it answers from the engine's images. `--pull` makes the mirror answer nothing while that build
  runs.
- **Credentials.** The CLI serves its logins over the session and `buildkitd` pulls and pushes with them itself.
  The engine's registry session (decision 0015: the engine keeps no credential) is used only to fetch the
  builder's image and for the import, which needs none.
- **amd64 on arm64.** In the VM, a RUN step for another platform runs through the VM's Rosetta, not BuildKit's QEMU.
  BuildKit's own test for x86-64 runs a program in an empty chroot, where Rosetta finds no `/proc/self/exe`, so the
  builder's start removes `buildkit-qemu-x86_64` when Rosetta is registered. BuildKit then runs those programs
  as they are, and the kernel hands them to Rosetta. A Linux host keeps BuildKit's QEMU. An apk install and a
  Python loop took 4-6 s under Rosetta against 12 s under QEMU.
- **The classic `/build` stays** for CLIs without buildx. `Builder-Version` is `2`.

## Consequences

- **Weight** of the relay, against main: `doze-containersd` +181,024 B on macOS arm64 and +196,640 B on Linux arm64
  (#33), then +16,480 B on macOS (#34). That is over the estimate of +100 to 150 KB and under both lines, which
  did not move.
  - Anonymous idle memory of the daemon is unchanged (420 kB on Linux). The larger binary has +128 kB of
    file-backed pages.
  - The builder's image is 247 MB on disk (it is shown in `docker images`, and `docker rmi` of it is allowed while
    the builder is stopped). `buildkitd` holds about 75 MB only while it runs.
- **Bytes are kept twice:** each built layer is in BuildKit's cache and in the engine's store, as a pulled image is
  (compressed and as EROFS). The cache is bounded by BuildKit's collection, counted by `docker system df` as
  measured at the builder's last stop, and returned by `docker buildx prune` or `/build/prune`, which wakes the
  builder only when there is something to prune.
- **gzip** costs about 2.2 s on a 250 MB changed layer (export plus push, against uncompressed). It is kept: an
  image pushed on later goes compressed.
- **RUN steps run on BuildKit's host network**, the builder's own namespace. They can reach the builder's registry
  port, which accepts writes only to builds' repositories and records nothing by itself. On a Linux host they get
  public DNS servers (BuildKit drops the engine's localhost resolver). In the VM, since 12 Dec, they get the router
  (decision 0022's addendum), so the Mac's resolver, its names and `.doze` names reach them; before, they had
  public DNS servers there too.
- **Not matched:**
  - A `--platform` build FROM an image built here gets that image, whatever its platform (as the classic builder).
  - A build without `--pull` running at the same moment as a `--pull` one also resolves at the registry.
  - TCP DNS questions at a wake are still not waited for, unlike UDP ones (#32).

## Evidence

- `spikes/e0-containers/buildkit/real-check.sh`: the stock docker CLI, buildx and Compose against a real engine.
  - On this Mac (the VM sleeping between builds): 21 of 21, amd64 included.
  - On a Linux host (Lima, Ubuntu 24.04, the rootless builder): 19 of 19, amd64 included.
- `spikes/e0-containers/buildkit/h2-peers.sh`: `doze-h2` against grpc-go's client and server, 16 of 16.
- The research (the fallback measured with both CLIs) and the owner's conditions, 7 Dec 2026, in the PRs above.
