# S2: what the real Docker clients send

Status: done 2026-11-28 for the clients listed below. Spike S2 of [SPIKES.md](../SPIKES.md). The full endpoint matrix is
[s2-api-matrix.md](s2-api-matrix.md); the harness is in [`spikes/e0-containers/s2`](../../../../spikes/e0-containers/s2/README.md) and can be
re-run on any engine.

## What was measured

A byte-transparent logging proxy in front of a real Docker engine (Moby 29.5.2, API 1.54, in a Colima VM on macOS). Clients: the Docker CLI 29.7.1,
Docker Compose 5.4.0, buildx 0.39.1 (a signed release, checked against the publisher's checksums) and Testcontainers for Python 4.13. A battery of 27
steps: pull, run in every shape (detached with ports, volumes, health and limits; `-t`; `-i`; a real pty; hardened; privileged), networks, exec
(plain, pty, stdin), logs, `logs -f`, attach, inspect, top, stats, diff, pause, update, rename, restart, kill, `cp` both ways, export, commit,
save, load, tag, volumes, events, the legacy build, a BuildKit build with a cache mount and a secret, `--output` to the host, a build on the
`docker-container` driver with a cache export, a local registry push and pull, a Compose project (healthchecks, `depends_on`, profiles,
build, volumes, networks, configs, secrets, `up --wait`, `run`, `stop`, `start`, `restart`, `down -v`), and Testcontainers with its cleanup helper.

**423 logged requests, 54 distinct endpoints** (16 further log lines are proxy errors from clients that closed a stream). Everything was labelled and cleaned up; the engine's containers, images, volumes and networks were
diffed against a snapshot taken before and match it.

## Results

1. **The Docker API surface these clients need is 54 endpoints.** The matrix lists each with the clients that use it, the query parameters seen,
   the body framing and the status codes. That is the real size of the first version of the shim for these clients, and it is smaller than the
   whole Docker API. It is not the whole story: [S1](S1-issue-mining.md) found 15 behaviours inside those endpoints (copy-up, health
   events, `host-gateway`, `cp` tar semantics) where compatibility bugs live.
2. **A third of all requests are `HEAD /_ping`** (130 of 423). Every CLI command pings first, then negotiates the version. The real daemon
   answers a ping in a median of 2.2 ms. So the engine must answer `/_ping`, `/version`, `/info`, `/containers/json`, `/images/json`,
   `/networks`, `/volumes` and the inspect calls from stored state in milliseconds **without waking anything**, which PLAN 4 already says and now
   has a size: the real daemon's medians are 2 ms, 10 ms, 18 ms, 25 ms, up to 1 s for the image list (it computes sizes), 3 ms and 17 ms.
3. **Two different hijack protocols.** `attach` and `exec start` upgrade with `Upgrade: tcp` and carry either a raw stream (with a tty) or the
   8-byte multiplexed framing (without one). **`/grpc` and `/session` upgrade with `Upgrade: h2c`** and carry BuildKit's HTTP/2: the shim must
   pass an HTTP/2 conversation through byte for byte, in both directions, for the whole of a build.
4. **Builds do not use `/build` at all** unless the legacy builder is forced. `docker buildx build`, and Compose's `up --build`, speak BuildKit over
   `/grpc` and `/session`. The legacy `/build` (one chunked tar upload) was used once, with `DOCKER_BUILDKIT=0`, and **failed on a Dockerfile
   with `RUN --mount`**: the legacy builder cannot do modern Dockerfiles, so the shim cannot offer it as a fallback. A BuildKit instance is
   required (S8). With a real engine, everything worked: a cache mount, a secret, `--output type=local` back to the host (files arrived), a cache
   export, and the `docker-container` driver, which creates a BuildKit container with `Privileged`, `Init`, `DeviceRequests`, a `CgroupParent`
   and a named-volume mount, so the engine must honour all of those on an ordinary create.
5. **What clients put in a create request** (non-empty fields only): Docker CLI sends `LogConfig`, `NetworkMode`, `RestartPolicy`, `ConsoleSize`,
   `MemorySwappiness`, `AutoRemove`, `PortBindings`, `Binds`, `Memory`, `NanoCpus`, `CapDrop`, `ReadonlyRootfs`, `SecurityOpt`, `Tmpfs`, `Init`,
   `Privileged`, `Healthcheck`, `User`, `Tty` and the stdin flags. Compose adds `Labels`, `ExposedPorts` and bind mounts for volumes. buildx and
   Compose's library (`moby-client` 0.6.0) add `Mounts` of type volume, `DeviceRequests` and `CgroupParent`. The table is in the matrix.
6. **Testcontainers breaks on any engine whose socket path is not the one the engine itself can see.** Its cleanup helper (Ryuk) is created with a
   bind mount of the client's own `DOCKER_HOST` socket path. Through the proxy that path (`~/.dz2/p.sock`) does not exist inside the VM, and the
   start fails: `error while creating mount source path '<the socket path>': mkdir <dir>: file exists`. **This is the S12 problem in
   one line.** Whatever socket the user's tools use, the engine must be able to turn "bind this host socket path into a container" into a
   socket inside the guest that reaches the engine's API. The default `/var/run/docker.sock` and any `DOCKER_HOST` path both have to work, or the
   tool must be told to use a path that does (Testcontainers has an override for the in-container path; I did not test it).
7. **A file-sharing boundary shows up as an error clients see.** Compose bind-mounts config and secret files; with the project under a path the
   VM does not share, the engine answered `invalid mount config for type "bind": bind source path does not exist`. Our file-sharing UX has to
   explain this error and not leave it as the engine's text. Inline `configs` and `secrets` avoid it.
8. **Slow calls, on a real engine with 4,210 volumes and 54 images:** `system df` 5.8 s (and over 25 s on an earlier run), `stop` up to
   10.4 s (the default 10 s grace when PID 1 ignores SIGTERM, as `sleep` does), `restart` 5.6 s median, `images/create` 1.7 s median for a pull, `commit` 1.7 s, `images/json` 1.0 s, `stats` 1.0 s. A client times out at 60 s, so a slow `df` is a hazard (S1: G29).
9. **Clients identify themselves,** and a shim can see which one it is serving: `Docker-Client/<ver>`, `compose/<ver>`, `moby-client/v0.6.0`
   (used by Compose's library and by buildx), `docker-sdk-python/<ver>` and `tc-python/<ver>`. The API version used was the engine's current
   (1.54); buildx and `/grpc` calls carry no version prefix.
10. **Colima holds 4,210 volumes** on this machine, almost all anonymous. That is disk growth in the field, from one developer, and the reason G4
    and G42 need a visible breakdown and a safe reclaim.

## What this means for the plan

- **Size of the shim (input to Q1, build or wrap):** 54 endpoints and two hijack protocols for these clients is a bounded job. What decides
  build-or-wrap is the long tail of semantics (S1's 15 behaviours) and BuildKit pass-through, not the endpoint count. S3 should use this
  capture as its test list: replay the same battery against a thin prototype and against real `dockerd` in our VM, and diff the results.
- **Answer-while-asleep set** (no VM needed): `_ping`, `version`, `info`, `containers/json`, `containers/{id}/json`, `images/json`,
  `images/{name}/json`, `images/{name}/history`, `volumes`, `volumes/{name}`, `networks`, `networks/{id}`, `events` (history). The rest
  needs the engine awake: `create`, `start`, `exec`, `logs`, `attach`, `archive`, `export`, `load`, `commit`, `build`, `/grpc` and `/session`.
  A client reading a sleeping engine must never get a stale or invented state (UX D11).
- **S12 is now concrete:** treat any bind-mount source that equals a socket path the engine serves (the default socket and any `DOCKER_HOST`
  path it has been given) as an "engine socket mount", and substitute a guest-side socket that forwards over vsock to the engine's API.
- **S8 is partly answered:** BuildKit's protocol is `/grpc` and `/session` over `h2c` hijack, and the `docker-container` driver needs a privileged
  create with `Init`, a cgroup parent and a volume. Whether our shim can carry it end to end is still open.
- **UX:** the file-sharing error and the "stop takes 10 s" default should be explained in the UI (a container that ignores SIGTERM is a
  common surprise; the engine can say so).

## What this did not cover

- **Not run:** VS Code Dev Containers, JetBrains, `kind`, `act`, LocalStack, Traefik, Portainer, Tilt, Testcontainers for Java and Go (the
  Python library is only one of its clients), `docker context` over ssh, `docker run --gpus`, Swarm, plugins, and the `stats` stream in
  follow mode. These are the tools slice of S1 and a follow-up capture. `kind` in particular exercises privileged containers, devices and
  cgroups and is the test for the compat kernel (G16, G33).
- **One engine:** Moby 29.5.2 behind Colima. A different version or engine (Podman's compatibility API, Docker Desktop) answers some of these
  differently, which is the point of replaying the battery there.
- **The proxy is a logger, not a parser:** some response-header records are mis-parsed when a client pipelines (a handful are marked
  `(misparsed)` and excluded from the status column). The "streams out" column is unreliable, because Moby sends many JSON replies chunked;
  streaming behaviour is described in the text above, from the endpoints that are long-lived.
