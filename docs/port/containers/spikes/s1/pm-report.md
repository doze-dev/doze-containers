<!-- Evidence for S1. Written by a subagent from public GitHub issues (untrusted text, summarised), 2026-11-28. Counts are approximate; see section 0 of the report. -->
# S1 issue mining: Podman, Podman Desktop, Compose, Buildx, BuildKit

Spike S1, slice "podman + Docker client tools". Raw data: `pm-*.json` in this folder (search results), `pm-merged.json` (all 1,413 unique issues pulled), `pm-classified.json` (the 650 classified issues with category), `pm-bodies.txt` (first 700 characters of about 55 issue bodies read), scripts `fetch2.sh`, `merge.py`, `classify.py`, `overrides.py`, `stats.py`.

## 0. Method and honesty notes

- Repos searched with `gh api search/issues` (issues only). Note: **the repos have moved**. `containers/podman` is now `podman-container-tools/podman`; `containers/podman-desktop` is now `podman-desktop/podman-desktop`. Searching the old names returns HTTP 422, which cost one retry round.
- Pool per repo: top 200 by reactions (two pages) plus top 100 by comments, plus, for podman only, six keyword queries (`machine`, `rootless`, `docker compatibility`, `macos`, `windows`, `volume`), deduplicated: podman 387, podman-desktop 280, compose 246, buildx 244, buildkit 256 unique issues (1,413 total; the compose, buildx, buildkit pools are smaller than 300 because the reaction and comment top lists overlap).
- **Classified sample: 130 issues per repo (650 total)** = the 100 most-reacted of the pool plus the 30 most-commented of the rest. Podman's 130 therefore exclude most keyword-search hits with few reactions. The target of "about 120 per repo" is met; podman is not covered deeper.
- Classification: titles, with the first part of the body read for about 55 issues (the ones quoted below). I used keyword rules first and then corrected by hand per issue number; compose, buildx, buildkit default to compose-spec / build respectively unless I overrode them from the title. **Treat category counts as approximate (I estimate 80 to 85% of single-label assignments would survive a second reviewer).** Many issues fit two categories; each is counted once.
- "Reactions" = GitHub `reactions.total_count` (all emoji, including negative). Sums are exact for the sample, not for the repo.
- Two new categories were added because real clusters did not fit: `desktop-app-ux-and-extensions` (51 Podman Desktop issues about the GUI, tray, extensions, docs, mockups) and `packaging-and-distribution` (19 issues about RPM/DEB/brew/OBS/flatpak/installer).
- Bias to keep in mind: docker/compose has the highest reaction counts by far (12,751 of the 19,916 summed, about 64%) and its top issues are mostly 2015 to 2019 feature requests against Compose v1 (Python). They are evidence of what users expect from the Compose file and CLI, not of what breaks on an engine. Podman's top issues have far lower reaction counts (the most-reacted is 178; the sample median is 10.5 for podman and 3 for podman-desktop, against compose where most sampled issues have 50 or more), but very high comment counts: users pile in with "me too" and logs without reacting.
- Issue text was read as data only.

## 1. Categories: issue count / summed reactions

Per repo (sample of 130 each) and overall. "podman" = podman-container-tools/podman, "desktop" = podman-desktop/podman-desktop. Sorted by overall summed reactions.

| category | podman | desktop | compose | buildx | buildkit | ALL |
|---|---|---|---|---|---|---|
| compose-spec-and-behaviour | 4 / 54 | 5 / 13 | 70 / 7674 | 3 / 57 | 1 / 32 | 83 / 7830 |
| build-and-buildkit | 12 / 137 | 0 / 0 | 10 / 879 | 83 / 1200 | 85 / 2307 | 190 / 4523 |
| docker-api-compatibility | 5 / 69 | 1 / 2 | 6 / 1049 | 0 / 0 | 2 / 44 | 14 / 1164 |
| networking-and-published-ports | 13 / 175 | 0 / 0 | 11 / 678 | 1 / 29 | 1 / 62 | 26 / 944 |
| startup-hangs-and-crashes | 16 / 223 | 7 / 13 | 5 / 362 | 7 / 64 | 13 / 134 | 48 / 796 |
| other | 12 / 184 | 4 / 6 | 4 / 229 | 7 / 111 | 2 / 48 | 29 / 578 |
| file-sharing-and-bind-mount-performance | 2 / 190 | 1 / 3 | 6 / 311 | 0 / 0 | 0 / 0 | 9 / 504 |
| x86-emulation-and-multiarch | 2 / 23 | 3 / 10 | 2 / 286 | 9 / 184 | 0 / 0 | 16 / 503 |
| gpu-and-ai | 0 / 0 | 0 / 0 | 1 / 420 | 0 / 0 | 1 / 13 | 2 / 433 |
| docker-socket-and-host-gateway | 6 / 62 | 5 / 15 | 5 / 308 | 3 / 27 | 0 / 0 | 19 / 412 |
| file-permissions-ownership-and-inotify | 4 / 37 | 0 / 0 | 2 / 293 | 0 / 0 | 3 / 75 | 9 / 405 |
| packaging-and-distribution (new) | 9 / 76 | 4 / 22 | 4 / 237 | 2 / 11 | 0 / 0 | 19 / 346 |
| kubernetes | 7 / 74 | 16 / 61 | 0 / 0 | 4 / 31 | 3 / 47 | 30 / 213 |
| windows-wsl-specific | 8 / 91 | 11 / 49 | 1 / 0 | 0 / 0 | 4 / 72 | 24 / 212 |
| desktop-app-ux-and-extensions (new) | 0 / 0 | 51 / 204 | 0 / 0 | 0 / 0 | 0 / 0 | 51 / 204 |
| dns-vpn-proxy-ca-and-mtu | 0 / 0 | 9 / 25 | 2 / 10 | 5 / 68 | 7 / 70 | 23 / 173 |
| rootless-and-user-namespaces | 15 / 125 | 2 / 5 | 0 / 0 | 1 / 12 | 1 / 9 | 19 / 151 |
| upgrade-regressions | 6 / 99 | 3 / 6 | 1 / 15 | 0 / 0 | 1 / 28 | 11 / 148 |
| idle-memory-cpu-and-battery | 1 / 2 | 2 / 3 | 0 / 0 | 1 / 59 | 2 / 70 | 6 / 134 |
| ide-and-tool-compatibility | 5 / 109 | 2 / 7 | 0 / 0 | 0 / 0 | 0 / 0 | 7 / 116 |
| disk-growth-and-space-reclaim | 2 / 21 | 2 / 16 | 0 / 0 | 4 / 31 | 4 / 35 | 12 / 103 |
| security-enterprise-licensing-and-policy | 1 / 21 | 2 / 3 | 0 / 0 | 0 / 0 | 0 / 0 | 3 / 24 |
| data-loss-and-durability | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| **TOTAL** | 130 / 1772 | 130 / 463 | 130 / 12751 | 130 / 1884 | 130 / 3046 | 650 / 19916 |

Reading the table for the Podman family only (podman + desktop, 260 issues): by count the biggest clusters are desktop-app-ux (51), startup-hangs-and-crashes (23), rootless-and-user-namespaces (17), kubernetes (23), networking (13), windows-wsl (19), packaging (13). By reactions in podman proper: file-sharing (190, one issue), startup-hangs (223), networking (175), "other" (184), rootless (125), ide-and-tool (109), upgrade-regressions (99).

Zero issues landed in data-loss-and-durability in this sample. The nearest are podman#27628 (BoltDB to SQLite migration, 53 reactions, filed under upgrade-regressions) and desktop#8452 (cannot create containers; "delete and recreate the machine, losing all volume data" is one of two workarounds).

## 2. Top 8 categories (by summed reactions, excluding "other"): most-reacted issues

For each category the 4 most-reacted overall, plus the most-reacted from the Podman family if it is not already among them. Reactions / comments.

### compose-spec-and-behaviour (83 issues, 7830 reactions)
1. docker/compose#4560, 400 / 98, "key sequence to detach from `docker-compose up`". User started `up` attached and wants to detach (Ctrl-p Ctrl-q style) without stopping everything. https://github.com/docker/compose/issues/4560
2. docker/compose#3729, 390 / 108, "allow removing something in docker-compose.override.yml". Override files can only add or replace, not delete a port or volume from the base file. https://github.com/docker/compose/issues/3729
3. docker/compose#6170, 342 / 43, "--env-file option". Wanted to choose which env file feeds interpolation. https://github.com/docker/compose/issues/6170
4. docker/compose#745, 339 / 317, "Proposal: make project-name persistent". Project name derived from the directory so the same project gets different names; containers, networks and volumes get orphaned. https://github.com/docker/compose/issues/745
5. (podman) podman#11780, 18 / 37, "introduce compose support in podman". Podman users want `docker compose` to work against Podman. https://github.com/podman-container-tools/podman/issues/11780
Also in this class and heavily reacted: compose#1809 "Execute a command after run" (325), #1896 "Define services which are not started by default" (313, became profiles), #184 "Watch code and automatically rebuild" (295, became `develop.watch`), #6736 "Hooks to run scripts on host before starting any containers" (270), #374 "delay container startup to support dependent services" (265, became `depends_on` with health), #3754 "depends_on should obey healthcheck status" (50).

### build-and-buildkit (190 issues, 4523 reactions)
1. moby/buildkit#1512, 545 / 63, "Allow controlling cache mounts storage location". `RUN --mount=type=cache` lives on the builder's disk, cannot be exported to CI cache or shared. https://github.com/moby/buildkit/issues/1512
2. docker/compose#1487, 219 / 19, "docker-compose up doesn't rebuild image although Dockerfile has changed". Users expect `up` to notice changed build context. https://github.com/docker/compose/issues/1487
3. docker/compose#7025, 218 / 39, "Enable ssh option as build parameter for buildkit". Wanted `build.ssh` so private repos can be cloned during build with the host's SSH agent. https://github.com/docker/compose/issues/7025
4. moby/buildkit#1472, 207 / 56, "Improved debugging support". With BuildKit, a failing step cannot be inspected like the old builder's intermediate containers. https://github.com/moby/buildkit/issues/1472
5. (podman) podman#15714, 23 / 14, "`podman pull` doesn't show progress bars on MacOS". Pulls via the remote client show nothing for minutes. https://github.com/podman-container-tools/podman/issues/15714
Also: compose#6358 `--secret` for build (161); buildx#1533 "Default image output from buildx v0.10 cannot run on Google Cloud Run or AWS Lambda" (79); buildx#107 "sending tarball takes a long time even when the image already exists" (35 / 18); buildx#59 below.

### docker-api-compatibility (14 issues, 1164 reactions)
1. docker/compose#5523, 742 / 168, "docker-compose copy file or directory to container". Most-reacted issue in the whole sample: users want to copy files into a service container (no way to do it declaratively). It depends on the engine's tar-stream `PUT /containers/{id}/archive`. https://github.com/docker/compose/issues/5523
2. docker/compose#3593, 128 / 33, "Support `cp` sub command". Same need from the CLI side. https://github.com/docker/compose/issues/3593
3. docker/compose#5696, 124 / 32, "The input device is not a TTY". `exec` without `-T` in scripts fails; the client decides TTY from its stdin and the exec create/attach/resize semantics must match. https://github.com/docker/compose/issues/5696
4. moby/buildkit#1186, 41 / 47, "docker build command outputs general information lines to stderr instead of stdout when BuildKit enabled". Tools that parse build output break. https://github.com/moby/buildkit/issues/1186
5. (podman) podman#29805, 17 / 19, "podman 5.8.7: copying an archive into a container fails with 'path escapes from parent'". After a security fix, `cp` of an archive whose entries cross an absolute symlink inside the image (`/var/run -> /run` on Debian/Ubuntu) fails. https://github.com/podman-container-tools/podman/issues/29805
Also: podman#17836 (10) `docker build` with BuildKit fails because `/v1.41/build/cancel` is missing (404); podman#24887 (17) pull API gives only `stream` text, no per-layer progress fields; podman#24003 (14) `health_status` events emitted for every probe where Docker emits `exec_create`/`exec_die` and only changes `health_status`; podman#1925 (11) no `rename`; compose#1510 (31 / 68) events; compose#3685 (21 / 58) "Hijack is incompatible with CloseNotifier" on `run`; desktop#8414 compat API fails to parse `<none>` image name on rename.

### networking-and-published-ports (26 issues, 944 reactions)
1. docker/compose#3277, 125 / 305, "driver failed programming external connectivity on endpoint". Port publish fails at container start (stale iptables/port holder). https://github.com/docker/compose/issues/3277
2. docker/compose#3736, 88 / 26, "Specify network name in docker-compose file". Wanted a fixed network name instead of `<project>_<name>`. https://github.com/docker/compose/issues/3736
3. docker/compose#7493, 88 / 18, "Allow wildcards in network aliases". https://github.com/docker/compose/issues/7493
4. docker/compose#6569, 65 / 36, "Support IPAM gateway". https://github.com/docker/compose/issues/6569
5. (podman) podman#8193, 29 / 59, "Alternate port_handler that keeps the source ip for user-defined rootless networks". Rootless port forwarding rewrites the client's address, so services see the proxy's IP. https://github.com/podman-container-tools/podman/issues/8193
Also: podman#19761 (24) IPv6 off by default; #14768 (13) default network lacks dual stack; #14425 (14) publish on a specific host interface; #19890 (13) reach services from the Windows LAN; #29377 (11 / 44) after 6.0.2 `-p 8080:80` no longer reachable on Windows 127.0.0.1 (still on the VM IP); #15664 (20) `--network host` does not work on macOS; podman#23686 (2 / 145 comments) and #28219 (2 / 60) pasta/rootlessport CPU and throughput; buildkit#978 (62) and buildx#175 (29) custom networks not usable during build.

### startup-hangs-and-crashes (48 issues, 796 reactions)
1. docker/compose#3927, 185 / 163, "UnixHTTPConnectionPool: Read timed out (read timeout=60)". The client's HTTP call to the engine socket times out during `up`. https://github.com/docker/compose/issues/3927
2. docker/compose#3633, 134 / 78, "HTTP request took too long to complete". Same family; raising `COMPOSE_HTTP_TIMEOUT` only delays it. https://github.com/docker/compose/issues/3633
3. podman#20776, 50 / 94, "`podman machine start` stuck 'Waiting for VM' ... qemu synchronous exception, macOS M3". Fresh brew install cannot start the VM on M3. https://github.com/podman-container-tools/podman/issues/20776
4. podman#11541, 33 / 125, "OS X, podman machine time stops sometimes". VM clock freezes or drifts (after host sleep), breaking TLS, builds, logs. https://github.com/podman-container-tools/podman/issues/11541
5. podman#17403, 21 / 47, "Podman machine fails to start with exit status 255 on Mac". https://github.com/podman-container-tools/podman/issues/17403
Also: podman#25121 (13 / 107) machine start hangs on x86_64 macOS; #20639 (11 / 71) machine "Currently running" but CLI hangs or refuses after some hours; #14303 (18 / 60) cannot start machine on M1; #21096, #14210; desktop#1633 (9 / 33) hangs at "Initializing Podman" on M1; buildkit#6131 client hangs after successful push; buildkit#4628 / #6008 stuck "preparing build cache for export".

### file-sharing-and-bind-mount-performance (9 issues, 504 reactions)
1. podman#8016, 178 / 256, "Support native source folder for volume mount in remote model". With a remote client the `-v /host/dir:/dir` source is resolved on the server, not on the client's machine. The single most-reacted Podman issue; still the root of "bind mounts on macOS/Windows are second class". https://github.com/podman-container-tools/podman/issues/8016
2. docker/compose#1664, 129 / 149, "Add `copy` to the yaml configuration". Users want files placed into the container instead of bind-mounted. https://github.com/docker/compose/issues/1664
3. docker/compose#3419, 65 / 111, "docker-compose slow on Docker for Mac beta". https://github.com/docker/compose/issues/3419
4. docker/compose#4752, 48 / 14, "docker-compose on a mac became terrifically slow". https://github.com/docker/compose/issues/4752
5. docker/compose#6470, 48 / 12, "bind mount exclusion to prevent overwriting generated files with local files" (the node_modules problem). https://github.com/docker/compose/issues/6470
Also: podman#14074 (12 / 30) ssh-agent mount fails on macOS 12.3; desktop#3311 (3 / 13) limit which directories are exposed to the machine; podman#17986 (19) and #21813 (12) bind from UNC / other WSL distro paths.

### x86-emulation-and-multiarch (16 issues, 503 reactions)
1. docker/compose#6831, 219 / 37, "Release docker/compose image for armv7 / arm64v8". Tooling images only for amd64. https://github.com/docker/compose/issues/6831
2. docker/buildx#59, 84 / 51, "Building images for multi-arch with --load parameter fails". A multi-platform result cannot be loaded into the classic image store (single-platform only). https://github.com/docker/buildx/issues/59
3. docker/compose#7945, 67 / 0, "Apple Silicon builds" (Compose binary). https://github.com/docker/compose/issues/7945
4. docker/buildx#314, 36 / 14, "libc-bin segfaults ... qemu: uncaught target signal". Emulated arm64 on amd64 crashes in RUN steps. https://github.com/docker/buildx/issues/314
5. (podman) podman#24000, 15 / 18, ".buildkit_qemu_emulator: operation not supported". https://github.com/podman-container-tools/podman/issues/24000
Also: buildx#2028 (14) segfault cross-building amd64 on arm64; desktop#16168 (5) enabling Rosetta in the UI does not enable it in the VM; podman#10577 (9) machine on M1 uses qemu with hvf unsupported; podman#25641 (8) set a default architecture without `--platform`; desktop#7004 (2 / 21) cross build to arm64 on amd64 fails on RUN.

### docker-socket-and-host-gateway (19 issues, 412 reactions)
1. docker/compose#4181, 244 / 226, "Couldn't connect to Docker daemon at http+docker://localunixsocket - is it running?". The most common first-run error: client cannot find or reach the socket. https://github.com/docker/compose/issues/4181
2. docker/compose#11867, 45 / 51, "Support remote DOCKER_HOST by copying configs and secrets instead of bind mounting". Configs and secrets are bind mounts, which fail when engine and client are on different filesystems (which is the case for every VM engine). https://github.com/docker/compose/issues/11867
3. docker/buildx#1991, 22 / 8, "allow access to /var/run/docker.sock during build". https://github.com/docker/buildx/issues/1991
4. podman#21681, 21 / 21, "Mac: `--add-host` using `host-gateway` errors with 'host containers internal IP address is empty'". https://github.com/podman-container-tools/podman/issues/21681
5. podman#8323, 10 / 30, "Unable to authenticate with podman-remote over ssh". https://github.com/podman-container-tools/podman/issues/8323
Also: podman#8466 (8) and #14390 (8) `host.docker.internal:host-gateway`; podman#11397 (7 / 95) "How to access docker api on a mac"; podman#11462 (8) simplify exposing the machine socket on macOS; buildx#1832 (6 / 30) and #2201 (0 / 17) `host-gateway` stopped working in `docker build --add-host` after Docker 23/25; desktop#3335 (7 / 27) "Docker socket is not reachable" banner; desktop#9351 (0 / 27) the app does not see all docker contexts; compose#9956 (6 / 74) "docker endpoint for 'default' not found".

### Other categories worth a line (counts above)
- gpu-and-ai: compose#6691 "Support for NVIDIA GPUs under Docker Compose" (420 / 196, third most-reacted issue in the sample); buildkit#1436 `RUN --gpus` (13 / 32). No GPU issue appeared in the podman slice.
- file-permissions: compose#3270 "named volumes mounted as root" (263 / 46); compose#9648 secrets ignore `uid`, `gid`, `mode` (30 / 70); buildkit#2087 / #2200 secret mount permission denied with userns-remap; podman#16541 (11 / 170) `--userns=keep-id` chown-by-maps freezes the machine on large images; podman#19652 mount point ownership differs from Docker; podman#10374 idmapped mounts.
- idle cost: desktop#7311 (3 / 20) and #10356 (0 / 37): Podman Desktop itself uses 20 to 90% CPU and up to 4 GB with nothing running; desktop#12168 `powershell.exe` relentlessly invoked for a `whoami` query; desktop#17650 console windows flash.
- disk: desktop#8452 (13 / 9) "Disk quota exceeded: OCI runtime error" (see Surprises); podman#19604 prune does not clean build cache; podman#27209 `unused-for` filter wanted for prune; buildx#2195 `docker system prune` with BuildKit started deleting base images.

## 3. NEW: not covered by UX.md G1 to G26

"Covered" below means I could find the topic in G1 to G26 or in the section 5 parity table. Each NEW item has evidence and the action for an engine built from scratch.

**N1. Bind-mount source semantics when client and engine are on different machines (path resolution, not speed).**
Evidence: podman#8016 (178 reactions, 256 comments, the top Podman issue), compose#11867 (45), compose#1664 (129), podman#17986 and #21813 (UNC / other WSL distro paths), podman#14074. G18 covers speed, ownership and case; G26 mentions path translation for Windows only.
Action: the Docker-API shim must translate every host path in `Binds`, `Mounts`, compose bind volumes and build contexts into the VM path on every platform, and define behaviour for a path outside shared folders (share it on demand with an explicit prompt, or fail with a message that names the path and the fix, never "no such file"). Compose `configs:` and `secrets:` and `docker cp` must not depend on a shared filesystem (send content through the API, as compose#11867 asks).

**N2. Docker client timeouts: the API must answer while the engine is busy.**
Evidence: compose#3927 (185 / 163 comments) and #3633 (134 / 78): "Read timed out (60 s)" and "HTTP request took too long" under load; podman#20639 (machine "running" but unresponsive after hours), #25121 (107 comments).
Action: the API listener must be separate from, and not blocked by, long work (pull, build, start of many containers, image load, a sleeping VM waking). Reply to `/_ping` and `/containers/json` within milliseconds even during a wake or a heavy build; keep-alive and streaming responses send data early. Add a watchdog that detects "VM up, socket dead" and restarts the forwarder (G5 and G11 list start failures, not a hung engine that reports running).

**N3. Published-port source address and forwarding cost.**
Evidence: podman#8193 (29 / 59) rootless port forwarding hides client IP; podman#23686 (145 comments) and #28219 (60 comments) pasta and rootlessport use heavy CPU and give poor throughput; podman#14425 (publish on a chosen host interface), #19890 (reach from LAN on Windows), #29377 (published port reachable on VM IP but not 127.0.0.1 after an update).
Action: G17 and G19 say ports bind to localhost and list IPv6/UDP, but not client source address or throughput. Preserve the client source IP for LAN-bound publishes (do not proxy through a userland process that rewrites it, or at least say so per port), allow `-p 192.168.1.5:80:80` and `-p [::1]:80:80`, and put a published-port throughput and CPU line in the benchmark set (iperf through a `-p` mapping, large file transfer).

**N4. Multi-platform images and the image store contract.**
Evidence: buildx#59 (84 / 51) and #166 (22 / 41 "Where did the built multi-platform image go?") `--load` of multi-arch fails or vanishes; buildx#1533 (79) default provenance attestations make images unrunnable on Cloud Run and Lambda; buildx#1513 same on Yandex registry; buildkit#5154 zstd push warnings; podman#25045 cannot pull nested OCI index; buildx#393 save/reload multi-platform images; desktop#8414 compat API cannot parse `<none>`.
Action: G14 covers running x86 images; it does not cover storing them. The image store must hold OCI indexes and multi-platform manifests (including attestation manifests), `docker load`, `docker save` and `--load` must round-trip them, and `docker images`/`inspect` must show platform. Decide the default for attestations (buildx v0.10 default broke deploy targets: default provenance off for `--load`, on only for `--push`).

**N5. Build-to-store hand-off speed and BuildKit session features.**
Evidence: buildx#107 (35) "sending tarball" 8 s of a 9 s build; buildx#626 (30) make `--load` faster; buildx#456 "no active session for <id>" (41 comments); buildx#1079 gRPC transport closing; buildkit#1472 debugging (207), #1512 cache mount location (545), compose#7025 and #6358 ssh and secret forwarding (218, 161); buildkit#978 and buildx#175 `--network` custom networks at build time; buildx#1832 and #2201 `--add-host=...:host-gateway` at build time; buildx#1991 docker.sock at build time.
Action: the builder should write directly into the engine's image store (no tar round trip) and expose the BuildKit gRPC session (`/session`, `/grpc`) over the Docker socket hijack, with the session services clients rely on: filesync, auth, secrets, ssh agent forwarding, and the docker-container driver reachability. Support named cache mounts that persist and are visible in `docker builder prune`. G4 and PLAN E4a cover cache and prune; this is the missing protocol list.

**N6. SSH agent (and other host sockets) available to containers and builds.**
Evidence: podman#23785 (29 reactions, "Share SSH agent with Podman container on macOS"), podman#14074 (12 / 30), compose#7025 (218), buildkit#914 (12, ssh agent only from keys on Windows).
Action: forward the host `SSH_AUTH_SOCK` (including the macOS launchd socket and Windows OpenSSH agent) into the VM so `-v $SSH_AUTH_SOCK:...` and `RUN --mount=type=ssh` work; none of G1 to G26 mentions it.

**N7. Compose behaviours that depend on engine semantics, as a named test list (extends G10).**
Evidence: named volume owned by root (compose#3270, 263) means the engine must do copy-up of image content and ownership into a new empty volume; secrets `uid`/`gid`/`mode` (compose#9648, 30 / 70); project name persistence and labels (compose#745, 339 / 317: containers found by `com.docker.compose.*` labels); container name and alias resolution (compose#229 hyphen vs underscore, #6316 naming, #7493 wildcard aliases, #3584 hostname); `depends_on` health conditions (#374, #3754); attach and detach keys (#4560, 400); watch (#184, 295); `exec -T` and TTY (#5696); event stream (#1510); port-already-allocated errors (#4950); recreate decisions that read container config (#9600).
Action: write each of these as a conformance test on the engine (volume copy-up with uid, labels filter on list, embedded DNS names and aliases per network, healthcheck state in inspect, detach keys on attach). G10 names the corpus but not the semantics list.

**N8. GPU declaration in Compose files on engines that cannot provide a GPU.**
Evidence: compose#6691 (420 / 196), buildkit#1436 (13 / 32). G17 and section 5 say GPU is refused on macOS and Windows.
Action: accept `deploy.resources.reservations.devices` and `--gpus` at the API level and fail with one clear sentence at create time (or warn and start without it when a documented flag says so), never a parse error or a hang; on Linux hosts pass through.

**N9. The app's own idle cost and helper-process hygiene.**
Evidence: desktop#7311 (60 to 90% CPU with nothing running), desktop#10356 (20 to 30% CPU, up to 4 GB, 37 comments), desktop#12168 (relentless `powershell.exe` for `whoami`), desktop#17650 (console windows flash), desktop#664 (telemetry prompt hidden behind the main window), desktop#700 (an antivirus flagged the app as a trojan).
Action: G3 and G8 deal with the VM sleeping; nothing budgets the GUI and background helpers. Set a measured idle budget for the menu-bar or tray app and the CLI daemon (CPU near zero, bounded memory, no polling subprocesses, no visible console windows), include it in release gates, sign and submit builds to AV vendors (G26 has notarisation only).

**N10. Restart policies across VM stop, sleep, host reboot and login.**
Evidence: podman#20418 (12 / 14) `unless-stopped` containers not restarted; podman#24796 (28 / 65), #12778 (15 / 72), #22197 (60 comments) systemd units and network-online ordering; desktop#10578 (3 / 11) start containers at boot, desktop#225 (5) start machine at login, desktop#12944 stop the engine when the app exits.
Action: parity table lists restart policies but not their semantics across engine sleep (G3), engine update (G12) and login. Define: `always` and `unless-stopped` containers are restored when the engine starts; the engine starts at login by default if any restart-policy container exists; an engine stop records "stopped by user" so `unless-stopped` is honoured.

**N11. VM kernel limits and clock as part of the product.**
Evidence: desktop#8452 (13 / 9) "Disk quota exceeded" is the kernel's per-user keyring quota (`crun: create keyring ...`) hit after many create/destroy cycles, not disk space; podman#11541 (33 / 125) clock stops; podman#6084 (7 / 92) resource limits fail without cgroup v2; desktop#7004 / buildx qemu crashes.
Action: set kernel keyring, pid, file-max, nofile and inotify limits generously in the VM image and cover them in `engine doctor`; resync the guest clock on every wake (G17 lists "time sync" but with no wake trigger); guarantee cgroup v2.

**N12. Registry corner cases beyond G9.**
Evidence: desktop#1653 (37 comments) cannot add an insecure registry; desktop#9985 (34) import a certificate for one registry through the GUI; buildx#1642, #2226, buildkit#606 builder ignores `insecure-registries` and mirrors from daemon config; podman#4123 (13 / 62) and #21672 (11) credential helpers, "all credHelpers run all the time" (slow); buildkit#720 helpers do not stack; buildx#1528 `docker login` not used by buildx; desktop#9296 air-gapped Windows tries to reach quay.io; podman#19554 `docker save` / load on an air-gapped machine.
Action: G9 covers progress, mirrors, keychain and login. Add per-registry settings (HTTP/insecure, per-registry CA), make the builder and the daemon read the same registry configuration and credentials, call credential helpers only for the registry being contacted, and never download anything from a fixed host on first run when offline (fail with the list of what is needed).

**N13. Security fixes change `docker cp` and archive semantics.**
Evidence: podman#29805 (5.8.7): an archive extraction crossing an absolute symlink inside the image (`/var/run -> /run`, present on Debian/Ubuntu images) now fails with "path escapes from parent" after a CVE fix.
Action: a regression test: `docker cp` and `ADD`/`COPY` through absolute symlinks inside the container root, resolved within the container root, not the host or VM. G10 corpus should include it.

Partly covered, listed to avoid duplication: Windows containers (podman#8136, 57 reactions; refused in G22); Kubernetes (30 issues, 213 reactions, mostly Podman Desktop; D10 in UX.md); packaging (G26, G12 one step back); telemetry (G25); Rosetta (G14; desktop#16168 says the UI toggle did not reach the VM, which is a testing note); BoltDB to SQLite migration (podman#27628, 53) is the state-database version of G12's image-store migration, so the state DB needs a format version and tested migration too.

## 4. Docker API behaviours clients depend on

Each item is a behaviour an issue shows a client expecting. Version numbers in endpoint paths come from the issues.

1. **Hijacked / upgraded connections** for `attach`, `exec start`, `run -it`, `logs -f` follow, `events`. compose#3685 ("Hijack is incompatible with use of CloseNotifier", 21 / 58) shows a server that mixes streaming hijack with another HTTP facility and breaks `compose run`. Needs `Upgrade: tcp`, raw stream, multiplexed stdout/stderr framing (8-byte header) when no TTY, raw bytes with a TTY, half-close on stdin EOF.
2. **TTY detection and resize.** compose#5696 (124): `exec` without `-T` in a non-TTY fails with "the input device is not a TTY"; client sets `Tty` on create, calls `POST /exec/{id}/resize` and `/containers/{id}/resize`. compose#4560 (400): `detachKeys` on attach and exec start.
3. **`docker cp` tar streams.** `HEAD` and `GET /containers/{id}/archive?path=` return a tar plus the `X-Docker-Container-Path-Stat` header; `PUT` extracts into a path (with `noOverwriteDirNonDir`, `copyUIDGID`); must follow symlinks inside the container root (podman#29805), preserve owner, mode, mtime. Demand: compose#5523 (742), #3593 (128), #1664 (129).
4. **Events stream.** `GET /events` with filters (`type`, `event`, `container`, `label`), `since` and `until`; semantics of `health_status` (only on change, with `exec_create` / `exec_die` for each probe; podman#24003), `start`, `die` with `exitCode`, `oom`, `kill`, `destroy`. Compose and Testcontainers wait on them (compose#1510).
5. **Health.** `HEALTHCHECK` and `Healthcheck` in create config; `State.Health.Status` in inspect; `depends_on: condition: service_healthy` (compose#374, #3754).
6. **Pull and push progress.** `POST /images/create` streams JSON lines with `id`, `status`, `progressDetail{current,total}`, `progress`; podman#24887 (17) shows clients that read only `stream` are broken; podman#15714 (23), #11554 (8): progress through the remote client is absent. Layer download resumption (G9).
7. **Build endpoint and BuildKit session.** `POST /build` with `version=2` (BuildKit) and `session=<id>`; `POST /session` hijack carrying gRPC (filesync, auth, secrets, ssh); `POST /build/cancel` (podman#17836: a 404 breaks `DOCKER_BUILDKIT=1 docker build`); `/grpc` for buildx remote drivers; build output goes to stderr with progress on a TTY and stdout for `--progress=plain` as Docker does (buildkit#1186); `--iidfile` correct (buildx#420); `--load` into the image store (buildx#59, #107, #626); `network`, `extrahosts` with `host-gateway`, secrets and ssh mounts (compose#7025, #6358, buildx#1832, #2201); `no active session` errors (buildx#456) when the session connection drops.
8. **Docker context and socket discovery.** `docker context` store with `docker` endpoint; `DOCKER_HOST` forms `unix://`, `tcp://`, `ssh://` (podman#8323, compose#88); the default `/var/run/docker.sock` (compose#4181, #1214, desktop#3335); compose#9956 ("docker endpoint for 'default' not found") is a broken context definition.
9. **Container create and inspect fields.** `HostConfig.ExtraHosts` with `host-gateway` (podman#14390, #8466, #21681); `HostConfig.DeviceRequests` for GPUs (compose#6691); `Binds` vs `Mounts` with host-path translation (N1); `Init`, `Runtime`, `CgroupParent`, memory and CPU limits (compose#4513, #6239 `runtime`); `RestartPolicy` (podman#20418); `NetworkingConfig` aliases (compose#7493); labels `com.docker.compose.project`, `.service`, `.config-hash` used by Compose to find and recreate containers (compose#745, #9600).
10. **Volumes.** `POST /volumes/create`, labels, `external` flag; copy-up of image content on first mount, ownership (compose#3270, 263); `volumes/prune` with filters (podman#27209).
11. **Networks.** user-defined bridge with embedded DNS for names and aliases, subnets and IPAM gateway (compose#6569, #4336), `isolate` option (podman#15580: recreate-network error when a client sends an option the engine reports differently), IPv6 (podman#19761, #14768), `internal`, connect and disconnect; names with underscore or hyphen as Compose chooses (compose#229).
12. **Image ops.** `images/{name}/json` with platform, `docker load` / `save` of OCI indexes, `tag`, `rename` of containers (podman#1925), prune filters `until` and `unused-for` (podman#27209, buildx#400), `<none>` handling (desktop#8414).
13. **Info / version / ping.** `/_ping` (and HEAD), `/version` with `ApiVersion`, `MinAPIVersion`, `Os`, `Arch`; clients negotiate the API version, so an old minimum or a lower max breaks them (podman#17836 shows a client using v1.41). `/info` fields read by Testcontainers and IDEs (podman#7927 "Support TestContainers", podman#17306 "docker vscode extension breaks podman compatibility", desktop#13814 devcontainers).
14. **Timeouts.** Clients use a 60 s default (compose#3927, #3633): every non-streaming call must answer quickly (N2).
15. **Exit and error semantics.** exit code 137 / OOM reporting, `docker run` exit status and stderr text clients grep (buildkit#1186), correct HTTP status for unsupported calls (Not Found vs 501 with message).

## 5. Surprises

1. Both Podman repos moved organisations; the old names fail search with a validation error, which tells you tooling and docs that hard-code `containers/podman` are going stale.
2. The highest-reacted Podman issue is not a VM or macOS bug but the remote-client bind-mount semantics (podman#8016, 178 reactions, 256 comments). It is the same root problem a VM-based engine has on every host.
3. In this sample, Compose's top asks are 2015 to 2019 feature requests that the Compose spec later answered (profiles, watch, `depends_on` conditions, `include`, hooks). The remaining unanswered, high-reaction items are cp/copy into containers (742) and detach keys (400), both of which are engine/API semantics rather than YAML.
4. Compose's most common error by volume is the client being unable to find or reach the engine socket (#4181, 244 reactions; #1214; #88), plus 60 s read timeouts (#3927, #3633) which together exceed the top "feature" issues in comment count.
5. "Disk quota exceeded" in Podman Desktop (desktop#8452) turned out to be the kernel keyring quota, not disk; the workaround that worked was recreating the machine and losing volume data. Look for a small set of kernel limits that hit long-lived engines.
6. A VM clock that "stops" (podman#11541; 125 comments, 33 reactions) is among the most-discussed machine bugs, which G17 only mentions in passing.
7. Podman's own security hardening (a CVE fix shipped in 5.8.7) changed `cp` behaviour on ordinary Debian-based images (`/var/run -> /run`), a reminder that an engine's cp and extract paths need regression tests for symlinks.
8. Buildx v0.10 turned on provenance attestations by default and that single default broke deployments to Cloud Run, Lambda and a Yandex registry (buildx#1533 79 reactions, #1513). Defaults of a new builder are a compatibility surface.
9. Podman Desktop's idle CPU and memory (20 to 90% CPU, up to 4 GB, helper processes that spawn `powershell.exe`) is a recurring complaint about the management app rather than the VM.
10. Users hit Podman problems silently: the top issues by comment count (podman#16541 with 170, #23686 with 145, #6734 with 148, #1742 with 142) have 0 to 17 reactions. If our evidence ranking uses reactions only, VM freeze, networking CPU and distro packaging problems are under-weighted.
11. A few high-reaction issues in the sample are not product issues (podman#2226 "rename podman to something less masculine", 38 reactions; LFX mentorship programme post, 39), and they sit in "other".
12. No issue in the sample is a clean data-loss report, so the "data-loss-and-durability" category has zero rows; the nearest, podman#27628 (state DB migration, 53 reactions) and desktop#8452, are about upgrade and recovery.

## 6. Files

- Report: `raw data, not committed: s1/pm-report.md`
- Table (markdown): `.../s1/pm-table.txt`; classified issues: `.../s1/pm-classified.json`; bodies read: `.../s1/pm-bodies.txt`.
