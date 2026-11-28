# S1: what users hit with the products we are replacing

Status: done 2026-11-28. Spike S1 of [SPIKES.md](../SPIKES.md). Three agents read public GitHub issues and classified them; their full
reports are in [`s1/`](s1/) ([Docker Desktop](s1/dd-report.md), [Colima, Lima, OrbStack and Rancher Desktop](s1/vm-report.md),
[Podman, Compose, buildx and BuildKit](s1/pm-report.md)). This page merges them, removes duplicates and says what changes in the plan.

## How far to trust it

- **Sample:** about 2,000 issues from 16 repositories, the head of each distribution (the most-reacted and most-commented), not a random
  sample. Docker Desktop: 832 issues (about 37,000 reactions); VM engines: 500 (6,796 reactions, 9,165 comments); Podman and the Docker
  client tools: 650 (19,916 reactions).
- **Classification** is by title with some bodies read, by the agents. Counts are approximate, roughly plus or minus 10 percent. The text
  of an issue is untrusted data and was only read, not followed.
- **Reactions measure demand, comments measure pain.** OrbStack's tracker is a feature-request board (four requests hold about half its
  reactions); Docker Compose's top reactions are 2015 to 2019 requests the Compose spec later answered; Podman's worst problems have 140
  to 170 comments and 0 to 17 reactions. Much of the Docker Desktop sample is old (HyperKit, qcow2, osxfs) and overstates what a modern
  virtio-fs design would hit.
- **Not covered:** tools' own trackers (Testcontainers, kind, VS Code, JetBrains, LocalStack, Traefik). Docker Desktop's tracker has only 8
  issues on them because they are filed elsewhere. That is not evidence that they work; they need their own slice.
- **GitHub reaction sort is thumbs-up only,** so heart-heavy issues may be missing. No clean data-loss report appears in the Podman sample
  and none is a top issue elsewhere; upgrade-related volume loss shows up with 67 to 104 comments and almost no reactions.

## What the evidence says first

1. **Startup hangs and crashes with no named cause** are the largest pain by comments (1,617 comments over 76 issues in the VM-engine
   sample; the top Docker Desktop category by reactions at 5,076). At least a dozen Lima and Colima issues are the same one: "waiting for
   the essential requirement, ssh".
2. **Host sleep and wake break engines far more often than the clock does.** Sockets and port forwards die across suspend (Rancher #1274,
   54 reactions and 68 comments; Docker Desktop #85, #6546, for-win #12968), and the VM clock that stops or drifts is a repeat offender
   (Podman #11541, 125 comments).
3. **Networking is second by comments:** published ports, forwarder crashes at scale, the client's source address lost, containers not
   reachable by IP, and address-pool collisions with VPNs.
4. **Builds and Compose dominate reactions** for the client tools: BuildKit's session protocol, `docker cp` tar streams (the single
   most-reacted Compose issue, 742), and detach keys.
5. **The top single issue is not performance.** Docker Desktop for Mac #7520, a "malware blocked" false positive, has 3,066 reactions.
   Signing, notarisation and security-software reputation are a first-order product risk. Apple Silicon support was about 10 percent of
   all reactions.
6. **Idle cost is a recurring theme but a smaller count than expected:** memory never returned, a VM using more than configured, and the
   management app's own CPU (Podman Desktop idles at 20 to 90 percent CPU).
7. **virtio-fs has a long tail of quirks** (about 33 issues): socket mounts fail, uid and gid mapping is wrong, inotify delivers only
   chmod events.

## New requirements, merged

Each is something the three reports found that [UX.md](../UX.md) sections 4 and 5 did not cover or covered too thinly to drive a design.
They continue its numbering (G1 to G26). Evidence links are in the reports.

| # | Requirement | Evidence | Where it lands |
|---|---|---|---|
| G27 | **Host power and network transitions are a test matrix, not a detail.** Suspend, resume, shutdown, lid, network change: freeze or checkpoint the VM, step the guest clock on resume, re-attach network and DNS, rebuild port forwards and the Docker socket forwarding, bounded clean stop on shutdown. Restart policies must be defined across stop, sleep, update and login | Rancher #1274, Docker Desktop for-mac #85, #6546, for-win #12968, Podman #11541 | S16, PLAN 4.2 |
| G28 | **A running VM has an idle budget too, not only a sleeping one:** memory returned to the host, a tickless guest, host helper memory capped, CPU and memory of the management app itself; measured in CI on a fixed workload and shown on the Engine page | for-mac #6120, #3232, #856; Podman Desktop idle CPU | T8, S4 |
| G29 | **API liveness and named startup.** A watchdog outside the daemon probes the API with a timeout; state shown comes from the probe, never "running" when the API is dead; every "starting" state has a named step and a timeout with a cause; readiness is never gated on SSH; `/_ping` answers fast and non-streaming calls answer inside the 60 s clients allow; "restart the engine, keep volumes" is one action | for-mac #4957, #6940, #6956; Lima and Colima "essential requirement"; Compose #3927, #3633 | PLAN 4, S16 |
| G30 | **Container addressing.** Decide and test: reach containers by IP (route container subnets to the host) or refuse; preserve or expose the client's source IP on published ports or say it does not; default address pools that avoid collisions with host routes and VPNs, configurable, with a collision reported in Needs you | for-mac #155, #171; for-win #221; OrbStack #710, #33; for-mac #7104, #2820 | S11 |
| G31 | **The port forwarder at scale.** Rebuild forwarding state from the engine's truth on every start; bind-to-address; load test with many ports, many connections and UDP; no "port already allocated" with nothing running; helpers must never take host ports or hurt the host network (port 53, UDP 68, Wi-Fi) | for-win #573, #2722; for-mac #205, #5668; Lima #2176, #4501; OrbStack #702 | S11, the corpus |
| G32 | **A mount-type matrix, with tests:** directory, single file, nested, overlapping, socket, fifo, read-only parent, propagation; the SSH agent forwarded into containers and builds; an isolated no-host-files mode; and the **client-versus-engine path problem**, where the source of a bind mount resolves on the engine's host and not the client's | for-mac #3479; for-win #9823, #1560; Colima #997; OrbStack #169; Podman #8016 (178 reactions, 256 comments) | S6, S12 |
| G33 | **Guest sysctl and kernel limits are a compatibility surface.** Defaults match a mainstream Linux dev host (`vm.max_map_count`, file descriptors, inotify, keyring quota), are settable per container, are listed on the compatibility page, and a change is a breaking change. Host file-descriptor exhaustion is bounded. Elasticsearch and OpenSearch join the corpus | for-mac #7047, for-win #5202; OrbStack #1253, #2347; Podman Desktop #8452 | compat kernel, corpus |
| G34 | **Emulation reliability, not just availability.** Choose Rosetta or QEMU per container with a documented fallback, state unsupported instruction sets, keep Java, Node, .NET and Chromium workloads in the corpus, re-run it on every macOS beta | for-mac #7006, #6998, #7322 | S13, the corpus |
| G35 | **Install privileges.** Privileged setup once at install, then run as the user; a per-user install; start without a desktop session; unattended install and MSI; no prompt at every login or reboot; never depend on domain membership | for-mac #6634; for-win #13806; Docker roadmap #413, #513, #80 | S10, E11a |
| G36 | **Signing and release safety.** Sign every binary including helpers, notarise, scan each artifact with Defender, XProtect and SmartScreen reputation before release, staged rollout with a pause switch, a status page and a rollback path; test every macOS beta (host crashes and kernel panics have been caused by engines) | for-mac #7520 (3,066), #7046, #7531; for-win #13335; OrbStack #1798, #2562 | release checklist |
| G37 | **Data location is a choice.** The data directory (disk image, store) can be set at install and moved later, including to an external drive, with the missing-drive case handled | Docker roadmap #94 (300), #408, #771; for-win #13269 | S15 |
| G38 | **Terminal correctness.** PTY handling (window size, raw mode, CRLF, signals, resize) tested with shells, vim and less on every OS; "open in my own terminal app" with a choice | for-mac #1672 (139); Docker roadmap #98 (258) | S2, E11 |
| G39 | **Update control beyond "never mid-work":** auto-update is a setting, every release stays available by URL, updates are atomic and resumable, and an update never changes sysctl defaults silently | Docker roadmap #183, #259; for-mac #1120 | E11b |
| G40 | **An OCI-native image store from day one:** indexes, attestations and referrers held and shown, the manifest-list digest, an explicit decision on cosign verification, and the **builder's defaults treated as a compatibility surface** (buildx turning provenance on by default broke deployments to Cloud Run and Lambda) | Docker roadmap #262, #371, #135; buildx #1533, #1513 | S19, S8 |
| G41 | **API exposure options:** an opt-in loopback-only TCP endpoint with the risk stated, ssh and tcp contexts, and a `docker-compose` v1 shim next to `docker compose`; never enable experimental behaviour without asking | for-win #10701; for-mac #7345, #6569 | PLAN 6 |
| G42 | **Log and temp growth is bounded:** container log rotation by default, the engine's own logs bounded, build temp and log usage on the Engine page | Rancher #1942 (a 264 GB log), for-win #13926, for-mac #1922 | S15, E11b |
| G43 | **Scope the comparison page does not list yet:** Swarm, Wasm, Dev Environments, simultaneous Linux and Windows containers, AI agent sandboxes (`docker sandbox`, an MCP gateway), Podman and Apple's `container` framework as alternatives (OrbStack #88 has 667 reactions), and bundled Kubernetes as a cost even when unused (Rancher #985) | Docker roadmap #175, #426, #201, #880, #904; OrbStack #2295, #2056 | Q2, Q3 |
| G44 | **Licence and policy checks never stop a running engine,** offline included | OrbStack #206 | policy |
| G45 | **Do not rewrite what you do not own:** no proxy variables injected into every container, no overwriting of the user's config, tolerate docker CLI and API version skew, handle several engines or profiles | OrbStack #2449; Lima #4496 | PLAN 6 |
| G46 | **Compose semantics that depend on engine behaviour, as a named test list:** volume copy-up on first mount, embedded DNS and aliases, labels, health events (only on change, with `exec_create` and `exec_die` per probe), GPU declarations accepted on engines with no GPU | Compose #3270 (263), Podman #24003, Compose #6691 | S20 |

## Docker API behaviours clients depend on

The Podman and Compose report lists 15; they feed the S2 matrix and are confirmed against real traffic in [S2](S2-api-capture.md):
hijacked streams with 8-byte multiplexing; TTY resize and detach keys; `docker cp` as a tar stream with the stat header; the events stream
with filters and `health_status` semantics; pull progress as JSON lines; the BuildKit session and `/build/cancel`; context and socket
discovery; create and inspect fields (`ExtraHosts` with `host-gateway`, `DeviceRequests`, `Init`, `CgroupParent`); volumes and copy-up;
user-defined networks with embedded DNS; image operations and prune filters; version negotiation and `/info` fields Testcontainers reads;
60-second client timeouts; exit codes and the correct status for an unsupported call.

## What changes in the plan

- **UX.md** gains G27 to G46 above; its parity table gains Swarm, Wasm, Dev Environments, agent sandboxes and the Podman and Apple
  positions as "decide" rows, and the sample says the "AI: refused" row should be revisited (Docker is positioning agent sandboxes).
- **SPIKES.md:** S1 is done. New spikes: a **host power and network transition matrix** (G27, part of S16), **API liveness and named
  startup** (G29), **container addressing and the forwarder** (G30, G31, part of S11), the **mount-type matrix** (G32, part of S6),
  **release safety** (G36), and a **tools slice** reading the trackers of Testcontainers, kind, VS Code Dev Containers, JetBrains,
  LocalStack and Traefik, which this sample did not reach.
- **Priority:** by comments, the order is startup, networking, DNS and VPN, permissions and inotify, bind-mount speed. A primary engine
  has to be boring first: start every time, survive sleep, keep its ports. The speed work (S6, S7) matters, but only after those.
