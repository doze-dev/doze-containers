# Doze Containers: status

What is built, and how each piece was checked. The design is in [PLAN.md](PLAN.md); the experiments are in the other files of
this folder; the design as it is now is in `crates/doze-containers/ARCHITECTURE.md`, the major choices in
[decisions/](decisions/README.md). Last updated 2026-12-08 (`docker cp`, Compose `watch`, the first container after a wake, and Testcontainers, below).

## Rule for this period

Until doze-kafka, doze-app and doze-aws are wrapped up, containers work is everything that can be built and run **on its
own**: the containers crates may depend on each other, and the engine is a standalone daemon with its own socket and its
own test client. Nothing in the doze CLI, the doze daemon, the app or doze-aws changes, and nothing outside the containers
crates depends on them (owner's direction, 2026-11-29: "do all that we can independently without linking it to the doze
app yet").

## The crates

| Crate | What it is | Checked by | Not checked |
|---|---|---|---|
| `doze-oci` | Digests, references, platforms, manifests, image configs; a content-addressed blob store on the `doze-fs` seam; a layer reader (our own tar reader, gzip, zstd); a layer-to-EROFS converter; a registry pull client over a caller-supplied HTTP transport | 108 tests. Power cut after every operation of a blob write. The 19 layers of `alpine:3.20`, `postgres:16`, `node:22-slim`: every diff id matches. EROFS: `fsck.erofs` clean and the overlay stack identical to Docker's unpacking, path by path and byte by byte, on Linux 6.8 (`spikes/e0-containers/erofs-oracle`). Pulls, live, from Docker Hub, quay.io, gcr.io, ghcr.io, public.ecr.aws, mcr.microsoft.com | zstd layers from a real registry; images with extended attributes or device nodes; `linux/amd64` conversion; resuming a half-fetched layer; parallel fetches; EROFS compression. Logins are the engine's (`remote::Session`, "Private registries" below), not this crate's |
| `doze-oci-registry` | The OCI Distribution API as request handling over the blob store: uploads (chunked, monolithic, mount), manifests, tags, catalog, referrers, deletion, garbage collection; all state crash-safe; an upload's file becomes the blob by rename | 64 tests on the simulated disk, power cuts included. **The OCI conformance suite v1.1.1: 75 run, 0 failed**, all four workflows. skopeo, crane, regctl and `doze-oci`'s own client against a real listener; a 2.5 GiB blob in 640 chunks; about 7,400 chunk requests of `postgres:16` | uploads over 2.5 GiB; see its `NOTES.md`, which moved with the crate to doze's SDK (sdk-v0.12.0). `docker push` itself is checked (over TLS, "Private registries" below) |
| `doze-dockerapi` | The Docker Engine API's wire contract without a server: an answer for every one of the 107 operations of Docker's API 1.54 specification (63 built, 30 answered as Docker answers outside a swarm, 14 refused by name: [COMPATIBILITY.md](COMPATIBILITY.md)), the stream codecs, request and response bodies, Docker's small parsers | 127 tests. **All 423 requests** captured from the docker CLI, Compose, buildx and Testcontainers in S2 route, and all 32 captured bodies parse. `tests/spec.rs` walks the vendored specification: every operation has its own row | responses against a real client; API-version-specific bodies; `stats`, `cp` tar handling |
| `doze-h2` | HTTP/2 by hand and blocking, for the relay of BuildKit's gRPC (`docker build` on a current CLI): frames, a whole HPACK decoder, one connection's state with its flow control and no I/O, and that state over a byte stream with the caller's threads. The engine relays `docker build` through it (below, BuildKit) | 55 tests. RFC 7541's 16 examples; RFC 9113's frame and connection rules; bodies far over the windows through a relay on sockets; three fuzz targets. **Real peers both ways** (`spikes/e0-containers/buildkit/h2-peers.sh`, 16 of 16 on a Linux host): buildctl and buildx's remote driver through the relay example to a buildkitd, 1,500 MB each way with the relay at 5 MB | buildx on macOS as the client; any peer but grpc-go; an x86_64 host. What it leaves out is in its `NOTES.md` |
| `doze-compose` | A reader for Compose files: merge, `include`, `extends`, interpolation, `.env`, every short syntax, a typed model, profiles, start order | 120 tests. **Compared with `docker compose` 5.4 on 1,032 cases and 4,819 fields**, with refusal reasons and warnings; 22 cases run on a real engine for the environment and command a container gets. Left by decision: unknown keys are a warning (owner, 2026-11-28), `ipam.config` merges by subnet | other Compose versions; `select` with targets |
| `doze-runspec` | From an image config and a request to the whole plan the agent executes (`RunPlan`): argv, environment, user and groups, capabilities, device rules, cgroup v2 values, mounts, generated `/etc` files; restart and health state machines | 103 tests. **Compared with a real Docker engine (Moby 29.5.2, runc 1.3.5) on 256 recorded cases: 10,641 of 10,654 fields agree**; the 13 left are deliberate | Moby 27/28, runc 1.2, cgroup v1, the systemd cgroup driver |
| `doze-containers-policy` | When the VM and each service sleep and wake (PLAN 4.2), as state machines fed events and a clock; the learned warm window; the wake budget as code | 28 tests, with property tests that the VM is never stopped while held and that nothing on the wake path retries by itself | the numbers themselves on Linux and Windows (E0 there is not run) |
| `doze-containers-proto` | The control protocol (clients to the engine) and the guest protocol (the engine to the agent), as wire types and a codec, framed as `doze-control` frames its own | 10 tests that hold the wire lines byte for byte | nothing speaks the control protocol yet |
| `doze-guest` | The agent: PID 1 in the VM and the container runtime. Namespaces, cgroup v2, overlay over EROFS layers (disks at boot, or files of a virtio-fs share), `pivot_root`, capabilities, a device filter (eBPF) and Docker's default seccomp profile; exec with and without a terminal; freeze; OOM, memory-pressure and disk-full events; vsock with one connection per stream; a persistent data disk; named and anonymous volumes with Docker's copy-up; networking (bridges and veths by netlink, the embedded DNS server, nftables by hand, published ports, `dial` for TCP and UDP); file copy, `diff`, `export`, `top`, live `update`; x86-64 images through Rosetta. All `unsafe` in `src/sys/` (27 blocks) | Rerun here on our kernel: `all` 117, `net` 74, `volumes` 27, `tty` 5, `engine-ops` 16, `rosetta` 71, `disk-full` 12; macOS 185+. The 102 networking scenarios recorded from Docker replay with real packets on Linux 6.8; `docker cp` matched on 71 of 81 recorded cases; postgres on a volume survives a hard kill of the VM | a full Linux-ring run with every change in; a quiet machine (bind mounts: "Bind mounts from the Mac", below) |
| `doze-ext4` | Our own ext4 formatter: an empty, sparse data disk made on the host | 47 tests. **Byte-identical to `mke2fs` 1.47.0 on 48 option sets**; `e2fsck` clean; mounted under a workload on Linux 6.8 and our 6.18; 24 crash cuts with journal replay; the agent's volume tests on its images | x86-64 kernels; Windows hosts; e2fsprogs other than 1.47.0 |
| `doze-containers` | **The engine**, standalone: a daemon with its own socket, a Swift helper that owns the VM and outlives the daemon, crash-safe state, the control protocol and a test client (`dzc-test`), the container lifecycle with logs on the host, sleep and wake, networking, published ports on the Mac that wake a sleeping container, the data disk from `doze-ext4`, and a Docker API socket | 34 tests. **The real `docker` CLI and the real Compose plugin run against it.** Rerun here: `docker run` from a sleeping VM in 431 ms; a published nginx answering from fully asleep in 695 ms; `compose up --wait`/`down -v`. Agent's runs: battery 18 of 28, side by side with Moby 50 of 54, a soak of 29,384 runs with 30 daemon kills | the registry inside it, `docker build` (UDP and IPv6 published ports: below, 8 Dec); memory returned to macOS; launchd |

Subagents wrote every crate but `doze-oci` and `doze-containers-policy` from written briefs. Their tests and the
checks named above were run again here; their code was not read line by line. Each has a `NOTES.md` with a "Not verified"
list that is the honest edge of what is known (for doze-containers and doze-guest, in `notes/HISTORY.md`).

## The pieces meet

The stock `docker` CLI on the Mac, pointed at `doze-containers`' socket, pulls from public registries, runs containers in
a VM of ours on a kernel of ours with `doze-guest` as PID 1, connects them on networks with names, publishes their ports on
the Mac's `localhost`, and puts them to sleep when idle. No Docker engine, containerd or runc is involved. Build its
assets with `cargo xtask containers-assets`, then run it with `spikes/e0-containers/engine/env.sh` and `dzc-test`; nothing
of it is wired into Doze.

The wake from a fully stopped VM costs what the platform costs (about 0.3 to 0.7 s on an M5 Pro, most of it the kernel's
boot and the Mac's DHCP answer). It is handled in the experience, not chased as a number: decision D20, UX.md section 8.

## Cleanup pass (3 Dec), before wiring into Doze

- **Old roads removed** (nothing has shipped): the helper's copying bridges `agent-control.sock` and
  `agent-streams.sock` and the engine's fallbacks to them; the `stream-sessions` feature and its check (guest protocol
  now **2**: an agent in a VM must serve every stream as a session on its dial port, which is now required, and the
  helper's own `shutdown` and heartbeat hellos say 2); the `DOZE_STREAMS_ROAD`, `DOZE_PORTS_ROAD` and
  `DOZE_VSOCK_BUF` switches (no current script used them). Kept: the agent's stream port 10241 (its VM test harness
  and the helper's heartbeat), the agent's `dial` op (the Linux host and UDP), the NAT fallback when no dial-port
  connection comes in 100 ms. The Linux host keeps its plain Unix sockets, now an explicit `agent::Road`.
- **One asset build**: `cargo xtask containers-assets [--linux]` (kernel from `crates/doze-containers/assets/kernel/`
  checked against `config.lock`, the agent's initramfs, the helper signed, the Linux tarballs) into
  `target/containers-assets/<version>-<commit>[-dirty]/` with a `manifest.json` the daemon checks at start
  (refuses another guest protocol, a part set or a changed file; warns of no manifest or another engine version).
  The kernel's configuration is identical to the one measured since 1 Dec (`Image-storage`). The spike build scripts
  it replaces are removed (`engine/build-kernel.sh`, `build-agent.sh`, `mkassets.sh`, `chosen.config`,
  `linux/build.sh`, `vmm/build.sh`).
- **CI**: the ten crates check for `x86_64-pc-windows-msvc` (Unix-only modules, binaries and the agent's VM harness
  are `cfg(unix)`); cargo-deny passes; `cargo doc -D warnings` passes; `cargo fmt --check` passes except
  `build/classic/{tests,tree}.rs` (formatting them pushes them over the size limit); **`xtask lint-size` fails on 38
  files of these crates** (over 450 lines, older than the pass): to split before the merge. No containers crate is in
  the dependency tree of `doze`, `doze-app`, `doze-aws` or the stack daemon, so the weight lines are untouched.
- **Docs**: `crates/doze-containers/ARCHITECTURE.md`, [decisions/](decisions/README.md) 0001-0014; the dated notes
  moved unchanged to `crates/doze-containers/notes/HISTORY.md` and `crates/doze-guest/notes/HISTORY.md`.
- **Checked on the new assets** (macOS, own instance, daemon at nice 0, a loaded machine, load 3-4): `docker run`
  warm about 10 ms, cold from a stopped VM 210 ms; a published nginx and `docker restart`; classic and buildx builds;
  `exec_stress.py 300 300` 0 wrong, 0 hung (exec median 15.4 ms, run 30.7 ms); `portstress.py 3` 9,758-10,051
  req/s; the VM powers off on the helper's `shutdown` (protocol 2). 1,043 tests pass.

## After the warm-window race (6 Dec)

- **Holds for every request that uses an idle VM's agent**: files of a container that is not running (`docker cp`,
  `export`, `diff`, `commit`), `volume rm`, `rm` of a stopped container on a VM that is awake. One test per path
  with the Mac's memory pressure turning critical in the middle of the agent's request (`tests/holds.rs`); each
  fails with "the guest powered off" without its hold.
- **A `Stop` the policy answered was dropped in three places** (reproduced first, `tests/zero.rs`): with
  `--warm-secs 0` or critical memory pressure, a container's exit, an exec's end and a wake nothing waited on left
  the policy "stopping" with the VM up for good. Two more of the same family: a VM that died while held read
  "waking" until the next request, and an exec lost with its VM kept its hold, so the next VM never slept.

## Found on the way

- **The "start penalty after idle" is mostly the docker CLI paging back in on a memory-starved Mac**, for every engine,
  not a gap to Kiri (equal conditions: Doze 111 ms, Kiri 98 ms after 12 s idle; warm 29 and 44 ms).
  `spikes/e0-containers/idle/README.md`.
- **The owner's Mac lost its Wi-Fi gateway repeatedly on 29 Nov.** It first looked like VMs with a NAT device
  starting and stopping; a freeze with no VM of ours showed the drops continuing with no DHCP lease, pointing at DHCP
  and the router instead. Record and a one-off test worth keeping: [HOST-NETWORK.md](HOST-NETWORK.md).
- Staging a blob in a separate directory and renaming it into place can lose an acknowledged blob to a power cut. Blobs
  are staged in the directory they will live in.
- The `tar` crate splits PAX records on newlines, so a binary extended attribute with a newline byte in it (a file
  capability can have one) is misread. Layers are read by our own reader.
- macOS 27 sometimes does not wake a `read` on a Unix stream socket when the peer shuts down right after writing
  (reproduced in 50 lines of C with none of our code, `guest-boot/eof-wakeup.c`). The engine must never wait unbounded in
  `read` on a Unix or vsock socket. `poll`, `select` and kqueue do not lose it (0 in 3.27 million rounds against 79 in
  696,000 for the read, `spikes/e0-containers/eofwake/`): the engine waits in `poll` before it reads a client.
- overlayfs drops `CAP_SYS_RESOURCE` from the mounter, so a container root cannot use the ext4 reserve; a full disk blocked
  new containers until the agent made their mount points through a remount with the reserve group.
- Docker's embedded DNS server does not hold port 53 inside a container; ours did, and a container could not run its own
  DNS server.
- Under Rosetta, seccomp sees arm64 system calls: the arm64 filter is the right one, and the x86-64 one kills the container.
- A layer may put files in a directory it never mentions. Stacked with overlayfs, an invented directory would replace the
  lower layer's owner and mode, so the converter carries the lower layers' directory metadata forward.

## A container's wake, told (7 Dec)

- **`waking` is reported** for a sleeping container from the start of its wake to its process running, in
  `container.list`, `inspect` and as a `container` event; Docker clients see `running`. A per-container wake is a
  `wake` event with what woke it (`published port N`, `published port N/udp`, `exec`, `exec tty` when the exec has a terminal, `start`,
  `attach`), its time
  and its stages. Checked with the fake agent: the wake held in the middle of the agent's `start`
  (`tests/waking.rs`), and every (phase, trigger) pair through the engine against the table in `engine/rouse.rs`.
- **The last wake is kept** for the VM and per container, across daemons. Sent since the SDK tag
  `sdk-v0.3.0`: `EngineView.last_wake`, `ContainerView.last_wake`, and the container a `wake` event is about.
  Checked through the protocol's own client on a socket, connected after the wake (`tests/late.rs`).
- **The whole wait and its parts.** A container's wake is the wait its caller had, and its stages carry the
  engine's part (`engine`, when the VM slept too) and the container's (`container`), which add up to it; the
  engine's last wake is then the same wait. Checked on an injected clock with the fake agent, to the millisecond:
  702 = 431 + 271 with the VM asleep, 271 and no engine part with it awake (`tests/whole.rs`), and the split's
  three cases as a table (`engine/rouse/parts.rs`). Not built: the same for a first `docker run` into a sleeping
  engine (a `create` then a `start` of a container that never slept is not a wake from sleep; its `last` line is
  still the VM's wake alone).
- **The frozen stretch reads `dozing`** to control clients (`running` to Docker's), with a `container` event on
  entering and leaving; any use thaws it at once and is not a wake; `stop` thaws it first (before, the stop
  signal waited in the frozen process for the whole grace). Checked with the fake agent: the row of the table
  for `dozing` over every trigger through the engine, a real connection to a frozen container's published port
  (thawed, then answered), and the policy's own road on its timers, running to dozing to asleep
  (`tests/dozing.rs`).
- **Four figures a client shows, each measured or absent**: the daemon's own resident memory
  (`daemon_bytes`: `/proc/self/status` on Linux, `ps -o rss=` on macOS, at most once in 10 s and only when
  asked), what a first connection waits with everything asleep (`connect_wakes_in_ms`: the median of real
  ones), a container's memory as last sampled (`memory_bytes`: from the `stats` the engine asks anyway, not
  older than 90 s), and when an unused volume was last used (`last_used_ms`). Checked in `tests/fields.rs` and
  `engine/own.rs` (the real measurement on both systems, and the two parsers on recorded output). Known gaps: on
  a Linux host nothing samples `stats` by itself, so `memory_bytes` is there only while a `stats` stream is
  open or just after one; a container just started has none until the first sample (up to 30 s on macOS).
- Not checked: a real VM (the fake agent stands in).

## BuildKit builds: plain `docker build` on a current CLI (7 Dec)

Built in #33 (the relay, the builder, the import) and #34 (FROM a local image, `--pull`, `df` and `/build/prune`), with
#32 (DNS at a wake). The design is ARCHITECTURE.md, "BuildKit builds"; the choice and its costs are decision 0016.

| Checked | How |
|---|---|
| The stock docker CLI, buildx and Compose against a real engine, re-runnable | `spikes/e0-containers/buildkit/real-check.sh`: **19 of 19 on a Linux host** (Lima, Ubuntu 24.04 arm64, docker 29.1.3 + buildx 0.30.1, the rootless builder) and **21 of 21 on this Mac** (docker 29.7.1 + buildx 0.39.1, the VM sleeping between builds). It covers a multi-stage build with a cache mount, a secret and a heredoc; the cache hit after the VM slept; FROM an image built here; a plain build against `--pull`; Compose `build`; the builder hidden and its removal refused; `df` without waking; `/build/prune` freeing the real figure; and an amd64 build on arm64 (its RUN as x86_64: Rosetta in the VM, BuildKit's QEMU on a Linux host; kept as amd64; run through Rosetta on the Mac) |
| The relay's pieces | Tests of the Solve rewrite and its answer, the progress step and renaming, the builder's config and commands, the pinned digests; `doze-h2`'s tap, slow answers and UNAVAILABLE on real sockets, `fuzz_grpc`; the agent's `engine-ports` rules and the answer to an unknown op |
| A builder that cannot be had | The CLI says why: `Unavailable: Doze Containers could not start its builder for docker build: …`. buildx does not fall back to its own |

Not done, not checked:
- **DNS at a wake:** the first lookup after a wake now answers at once (#39, below).
- **Bridges a wiped engine left on a Linux host:** removed when an agent starts (#38).
- **RUN steps on a Linux host get public DNS servers**, and their network is BuildKit's host network. In the VM they
  get the router since 12 Dec.
- **A `--platform` build FROM an image built here** gets the image built here, whatever its platform (as the
  classic builder). FROM a pulled image it gets the platform asked for.
- **The weight:** see decision 0016. Both lines hold, and 108 KB is left on macOS.

## The VM's names: answered by the Mac (7 Dec)

The first container after a wake waited 2.5 s for its first name. The Mac's DNS proxy behind the VM's NAT answers
nothing for about 2.3 s after each boot (decision 0017 has the measurements). In the VM, names now go over vsock
to the helper, which asks the Mac's resolver.

| Checked | How |
|---|---|
| The first lookups after a wake | `spikes/e0-containers/engine/dns-wake.sh` on this Mac, each lookup timed against the VM's uptime, the first at 0.11 s. **25 of 25 wakes on the default bridge and 25 of 25 on a user network had no lookup slower than 0.5 s or without an answer.** Before: 9 of 9 on the default bridge waited 2.5 s for the first |
| The Mac's resolver configuration | From a container: `postgres.market.doze` (the owner's running stack, through `/etc/resolver/doze`, read-only) resolves; MX records come back whole |
| The helper's parser of guest bytes | `fuzz_host_dns` (Swift, a fuzzer of our own: Xcode's Swift has no libFuzzer): 200,000,000 runs, no failure |

Not matched:
- **No name and no records both come back as no records:** NOERROR, never NXDOMAIN. libresolv and dnssd give one
  reason for both.
- **The Mac's search domains are not applied:** a container's `resolv.conf` decides its search list.
- **The helper's line moved:** 216,200 → 246,200 B (`WEIGHT.md`).

**12 Dec: Go programs could not resolve through it.** `docker build` FROM `public.ecr.aws/...` failed on the owner's
Mac (engine 0.1.4) at `load metadata` with "lookup public.ecr.aws on 127.0.0.11:53: ... i/o timeout"; `docker pull`
of the same image worked. The Mac's `dns_query` gives the header's flags as the question's (`01 00`), so the answer
was not marked as a response; Go's resolver (BuildKit, `crane`) drops such a reply and times out, musl and busybox
read it. The agent now marks it (decision 0017, correction).

| Checked | How |
|---|---|
| Reproduced | A throwaway engine from the 0.1.4 release under a scratch home on this Mac: the build failed as on the owner's; `crane digest` of the same image from a user network failed the same way; `dig` against 127.0.0.11 warned "query response not set", flags `rd` only. A Swift probe of `dns_query` printed flags `01 00` for three names |
| Fixed | The same engine with this agent: the build passes (FROM resolved, a RUN step resolved `registry.npmjs.org`); `crane digest` answers in 1.5 s; `dig` shows `qr rd ra`. `spikes/e0-containers/buildkit/real-check.sh` 22 of 22, with its new check 8b (FROM `public.ecr.aws`, a RUN step's lookup) |
| The agent's half | `the_macs_answer_reaches_the_client_marked_as_a_response_under_its_id` (`hostdns.rs`): fails without the change, passes with it |

## The first container after a wake reaches the internet (8 Dec)

`apk update` in the first container after a VM boot failed for both of Alpine's repositories on 6 of 6 boots
("Permission denied"); the second container worked. The container's process ran 0.10 s after the boot, and the
VM's own interface got its address and route from the Mac's DHCP server only at 0.23 to 0.33 s, so its first
connection out failed at once. The VM also got a new IP address every boot (a new random Ethernet address).
Decision 0018 has the measurements and the choice.

- **Built:** the VM keeps one Ethernet address per data disk (`DATA/vm/mac`), so the Mac gives it the same IP
  address boot after boot; the engine names the last lease to the next boot (`doze-vmm --uplink`, the kernel's
  `doze.uplink=`), and the agent puts it on the interface from its first moment, asking for the router every 20 ms
  until the Mac answers. A packet sent before then waits in the VM's kernel instead of failing.
- **Checked** with `spikes/e0-containers/engine/first-out.sh` (`--warm-secs 5`, the first container of each boot
  runs `apk update`, then a timed cold start after the next sleep): **148 of 154 first containers over five runs**
  (0 of 6 before), and `docker run --rm alpine true` from a VM asleep at a median of 213 to 217 ms (208 before).
  Holding a container's process in the engine until the lease came also worked (25 of 25) but cost 174 ms on every
  cold start (382 ms, behind Kiri's 291): not taken.
- **Left:** 6 of 154 boots had one repository of the two answer "temporary error (try again later)" after 7 to 8 s
  while the other fetched; the cause is not found. The same hour, `apk update` in containers of a VM kept awake: 91 of 100,
  9 stalled until a 60 s bound: the downloads stall now and then whether or not the VM just woke (to chase). When the Mac gives the VM a different address than
  the last (not seen with the kept Ethernet address), connections begun in the first ~0.2 s are cut when the lease
  replaces the hint; a new Ethernet address is never hinted.

## Names for every container (9 Dec)

Every container is named `<name>.containers.doze`, with or without `-p` (decision 0023): the engine listens for its
exposed ports on doze's network, finds its web port by probing on the first browser connection (`webprobe`, fuzzed),
reads `dev.doze.domains`, and holds `containers.doze` exact for the index.

| Checked | How |
|---|---|
| Lookup to first byte after a sleep | `spikes/e0-containers/names/first-byte.sh` on this Mac, a throwaway engine and zone (doze-names' `zone` example), the container asleep and its VM stopped, five rounds each, load 4 to 5: a published port (as before) 215 to 317 ms, median 220; no `-p`, the first connection, which finds the web port, 316 ms; no `-p` afterwards 212 to 235 ms, median 216 |
| Sizes | initramfs.cpio 1,567,744 B (line 1,568,180 B); doze-vmm 234,640 B; doze-containersd 6,018,736 B on this Mac |

## `.doze` names from a container (9 Dec)

A container could look up a `.doze` name but not connect to it: doze's network daemon drops a packet that does not
come from the Mac itself, so the connect timed out (the owner's names end-to-end run, checks 5a to 5c). Now the agent
carries a container's TCP to 198.19.0.0/17 to the helper, which connects from the Mac (decision 0024).

| Checked | How |
|---|---|
| By name, from a container | `spikes/e0-containers/names/names-e2e-darwin.sh` with a set built from this change: `https://<name>.containers.doze` trusted (5a), `<name>.containers.doze:<port>` (5b), `postgres.market.doze:5432`, a stack's (5c). Engine 0.1.0 on the same Mac the same day: all three timed out |
| Time to the first byte, from a container (300 requests, median) | nginx by `host.docker.internal` 0.54 ms, by its name 1.86 ms, `https://` by its name through the front door 48 ms (a new TLS handshake each). Load 3 to 4 |
| The guest's half on a real kernel | `a_connection_to_the_doze_zone_is_moved_with_its_address_and_one_outside_it_is_not`, root, in the Lima VM |
| The helper's parser | `fuzz_host_loopback`: 100,000,000 runs, every 3-byte request, the zone's edges, no failure |

Not matched: UDP to a name: since 13 Dec (decision 0026, above). `--network host` and BuildKit's `RUN` steps: since
12 Dec (below, under the Mac's loopback).

**12 Dec: names on, the Mac not set up (`Shared`).** Every `.doze` name resolves to 127.0.0.1 on the Mac, which in a
container is the container. The agent now answers a `.doze` name the Mac gives as loopback with the router, so the
connection takes 0022's road to the Mac's loopback (decision 0025).

| Checked | How |
|---|---|
| The rewrite | `zonedns.rs` tests: loopback becomes the router, nothing else changes; any case, through a CNAME; public names, other addresses and AAAA left alone; every truncation and a pointer loop change nothing. `fuzz_zonedns`: 2,611,091 runs in 180 s, no failure |
| Through the reader | `a_doze_name_on_the_macs_loopback_reaches_the_container_as_the_router` (`hostdns.rs`), with and without the road |
| `Own` is unchanged | A throwaway engine with this agent on this Mac (names set up): `shop.doze` and `db.shop.doze` resolve to their 198.19 addresses from a user network and the default bridge, and the front door answers by name |
| `Shared` on a real Mac | Not run here: a throwaway home cannot make the Mac's resolver answer a `.doze` name with 127.0.0.1 without writing `/etc/resolver`. The owner's run is R-2.3 of doze's reachability note |

## UDP to the Mac and to `.doze` names from a container, and a container's UDP ports by name (13 Dec)

Reachability step 8 (decision 0026). A container's UDP to `host.docker.internal` reached only the Mac's bridge address,
and its UDP to a `.doze` address was dropped by doze's network daemon. Now the agent catches both in the container's
namespace and the helper sends them from the Mac (request version 3), and an engine socket on the gateway answers a
container's own `/udp` ports by name. The destination of each datagram is kept in its connection's mark: the note's
`IP_RECVORIGDSTADDR` gives the rewritten destination, proven below.

| Checked | How |
|---|---|
| `IP_RECVORIGDSTADDR` after a DNAT | Root test `ip_recvorigdstaddr_gives_the_rewritten_destination_not_the_original`, Linux 6.8 in the Lima VM: a datagram sent to 198.19.83.116:9000 said `127.0.0.11:48791`, the listener. So it is not used |
| The mark, and the answers | Root test `udp_to_the_mac_and_the_zone_keeps_its_destination_in_each_datagrams_mark`: datagrams to the router and to the block arrive with their destinations (a connection's later datagram, which passes no nat rule, too), and connected clients hear the answers from the addresses they sent to |
| A refusal fails the client at once | Root test `a_refusal_reaches_the_containers_client_as_connection_refused`: the ICMP port unreachable from 127.0.0.11 reaches a connected client as "connection refused", in well under a second |
| An older helper | Root test `with_no_helper_to_carry_it_a_session_ends_cleanly_and_is_not_asked_again`: 200 datagrams, one request to the helper, the refusal said once, no session left |
| The pure parts | `udproad_tests.rs` (11, on macOS too): the request, the mark both ways, control messages and arbitrary bytes, the ICMP message's checksums, the table's bound, idle end and refusal; `dns/sockets.rs` (the rules; none in the VM's namespace); `engine/names_tests.rs` (a name's UDP ports, `<port>/udp` registered) |
| The helper's parsers | `fuzz_host_loopback` with the version 3 request and the datagram header: 100,000,000 runs, every UDP protocol byte at the block's edges, every 2-byte header, no failure. The helper builds with `swiftc -O` |
| Sizes | `initramfs.cpio` 1,603,072 B (line moved to 1,608,000 B, WEIGHT.md); `doze-vmm` 258,040 B unsigned (line 292,700 B) |
| On a real Mac | Not run here: names-e2e checks 9a to 9e (`spikes/e0-containers/names/names-e2e-darwin.sh`), the owner's. 9a and 9c to 9e need doze's network daemon to carry UDP (doze#340, #342) |

Not matched: source addresses (a container sees the address it sent to, the Mac's service the helper); multicast;
`--network host` and `RUN` steps (their UDP goes as before); one container socket sending to two destinations by this
road at once (the second is dropped while the first's conntrack entry lives); Linux.

## The Mac's loopback from a container (8 Dec)

Inside a container, `host.docker.internal:<port>` reached only a server on the Mac's bridge address. A server on
the Mac's 127.0.0.1, such as many dev servers and doze's front door with names off, was not reached. Now it is, as
under Docker Desktop and OrbStack (decision 0022). The agent catches TCP to the Mac and connects through the NAT as
before. Only when that is refused does the helper dial the Mac's loopback, so servers on 0.0.0.0 keep the fast road.
`gateway.docker.internal` (Docker Desktop's) and `host.containers.internal` (Podman's) name the Mac too.

**Any container of this engine can reach any port on the Mac's loopback, the doze front door included, as under
Docker Desktop and OrbStack.** Nothing listens on the Mac for this.

| Checked | How |
|---|---|
| Reached | `spikes/e0-containers/engine/host-loopback.sh` on this Mac, from the default bridge and a user network: a server on 127.0.0.1, on every address (0.0.0.0), on the bridge address only, and on `::1`, each by `host.docker.internal`, and the first by the other two names. DNS still answers. A port nothing listens on resets. 100 connections at once, to a loopback-only server and to one on every address: all 200 |
| The first container of a boot | Started at 0.11 s of the VM's uptime, 4 of 4 reached 127.0.0.1. Before `uplink::router` read the last boot's lease, 4 of 4 had no rule |
| A body and a half-close | 64 MiB posted arrive whole. A client that sends 1,000,000 bytes, half-closes and waits gets its answer at once. Before the frames it waited its 10 s and got nothing |
| Requests, median time to the first byte (300 in a row, two runs) | Direct NAT road (`--network host` to the bridge address, as every container went before) 0.25 and 0.21 ms; a server on every address 0.36 and 0.31 ms; bridge-only 0.35 and 0.31 ms; loopback-only (a refused NAT connect, then the helper) 0.69 and 0.60 ms. The refused connect alone: 0.11 and 0.09 ms |
| One large transfer (three each, two runs) | 1 GiB down: direct NAT 5.3 to 11.1 GB/s; every address 3.1 to 8.0 GB/s; bridge only 4.5 to 6.0 GB/s; loopback only 411 to 704 MB/s. 100 MiB up: direct NAT 3.5 to 5.7 GB/s; every address 3.5 to 5.8 GB/s; loopback only 479 to 823 MB/s. Load 5 to 10, other sessions building |
| The first order, loopback first | Measured before the coordinator asked for NAT first: a server on every address took the helper's road, 0.54 and 0.58 ms to the first byte and 0.4 to 0.8 GB/s |
| Nothing new listens on the Mac | `lsof` of the helper and the daemon: no TCP listener, no UDP socket. Only the test's own servers listen |
| Idle cost unchanged | One idle container on a user network, the helper sampled over 180 s, alternating, after the reorder: main's helper 61, 57 and 53 context switches, 0 idle wakeups, CPU time +0.01 s; this helper 80, 54 and 53, 0, 0 and 1 idle wakeups, +0.00 to +0.01 s. The first pair before the reorder: 57 and 53 against 58 and 53. The agent adds no thread at idle |
| The guest's half on a real kernel | `linux::net::hostloop_tests` (root, `guest-boot/test-linux.sh`), run in the Lima VM: the rule, the original destination, the NAT road with its half-close, and port 53 and other addresses left alone |
| The helper's parsers of guest bytes | `fuzz_host_loopback`: 100,000,000 runs, every 3-byte request, every frame length up to 1 MiB, no failure |

Not matched:
- **UDP** goes through the NAT to the bridge address, as before.
- **`--network host` containers and BuildKit's `RUN` steps**: until 12 Dec they reached only the bridge address.

**12 Dec: `RUN` steps and `--network host` reach the Mac too** (decision 0022's addendum). Both had public DNS
servers and no name for the Mac.

| What | How it was checked |
|---|---|
| A `RUN` step and a `--network host` container on a private engine (0.1.4 plus this change, `--no-names`, a `.doze`-zone address from the Mac's resolver) | `getent hosts shop.doze` answered 198.19.81.192, `nc -z shop.doze 80` connected, `wget host.docker.internal:18091` reached a bun server on the Mac's 127.0.0.1, `registry.npmjs.org` resolved. Before: `nameserver 8.8.8.8`, "bad address" for both names |
| The stock CLI against it | `buildkit/real-check.sh` 24 of 24 on this Mac, with the new check 8c (a `RUN` step and a `--network host` container reach a server on the Mac's loopback by `host.docker.internal`) |
| The pieces | the rules (`dns/sockets.rs`: the router's port 53 to the server, the mark rule first in the VM's table), the Mac's names (`dns/vm.rs`), the host-network files (`engine/hostnet.rs`), the builder's `[dns]`; root test `in_the_vms_namespace_the_agents_marked_connection_to_the_mac_is_not_moved` |

Not matched: UDP; a Linux host (unchanged: its `RUN` steps keep public DNS servers, its host network is the host's).
- **Every connection to the Mac now passes through the agent's copy:** about 0.1 ms more to the first byte, bulk 3
  to 8 GB/s where a direct NAT connection measured 5 to 11 GB/s, and at most 1,024 at once.
- **The bridge first:** when one server listens on loopback and another on the bridge address (or every address) at
  the same port, the bridge one answers. Docker Desktop would pick the loopback one.
- **A port nothing answers on either road resets;** it is not refused.
- **A Linux host is unchanged.** As under Docker on Linux, a server on the host's 127.0.0.1 is not reached.

## Decisions taken while building (say if any should change)

Owner's decisions: **never below Kiri** on any measured row, equal is acceptable; a head-to-head against Kiri, Colima and Podman on an idle machine decides it (2026-11-29, harness in `spikes/e0-containers/h2h/`); own ext4 formatter (2026-11-29); unknown Compose keys stay a warning (2026-11-28); the cold wake is
handled in the experience (D20, 2026-11-29); anonymous volumes as Docker has them. **An idle VM that holds much memory sleeps after
60 s** (2026-12-01): more than a fresh VM plus 128 MB (about 230 MB), as Kiri sleeps every idle VM after 60 s;
a lighter VM stays warm. Virtualization.framework gives memory back to macOS only once macOS has compressed it, so
sleep is the only sure return; the next start after it is cold (about 220 ms; Kiri's cold start 291 ms, final-1201).
`--sleep-heavy-secs N|never`.

Taken here, for the owner to confirm:
- **Keep the sleep as a shutdown; do not save the VM to disk** (evaluated 1 Dec: supported by the framework for our
  configuration, but a restored VM holds the guest's whole 2 GiB, 2,116 MB against 88 MB after a cold boot, which the
  balloon cannot return, and wakes slower, ~280 ms against ~200; `crates/doze-containers/notes/HISTORY.md`, "saving the VM to
  disk"). The NAT budget of published ports stays (measured limit 2,000-7,400 states, under it with margin).
- **Our own EROFS writer**, not a carried tool, so nothing extra ships on three platforms.
- **One EROFS image per layer, stacked with overlayfs**, not one flattened image per image: layers stay shared between images.
- **Layers reach a running VM as files of a read-only virtio-fs share**, mounted as file-backed EROFS with `directio`
  (measured against boot-time disks, NBD over vsock, USB hot-attach and a pool disk: `spikes/e0-containers/engine/LAYERS.md`).
- **The HTTP transport is not in `doze-oci`**: the engine supplies it, so the crate has no sockets and no TLS stack.
- **Nothing on a wake path retries by itself**, with one exception: after a wake, the agent connects a published port's
  connection again until the program listens (after 2 ms, doubling to 100 ms between tries, at most 30 s).
- **`host.docker.internal` and `host-gateway`** are the VM's router, which is the Mac.
- **The engine daemon stays while any port is published**, so "no process of ours while idle" holds only with nothing
  published, until launchd holds the listening sockets.
- **The engine names anonymous volumes** (64 hex digits); the agent keeps and removes them as Docker does.
- **Journal size of the data disk: 64 MiB** (mke2fs's table would give 512 MiB at 64 GiB).
- **Large folios in the guest's page cache** (`TRANSPARENT_HUGEPAGE`, madvise by default) and **an early write-out of the data disk's image** while the guest writes (`F_FLUSH_DATA` from the helper; the guest's fsync is still the framework's fsync): 1 GiB with fsync and right-after reads ahead of Kiri again (`crates/doze-containers/notes/HISTORY.md`, "1 Dec: the data disk, large files").

## `needs-you` is emitted (7 Dec)

- Four conditions, each with a stable kind: `container-keeps-exiting` (3 failed exits within 60 s; the rule is a
  policy with a table test), `port-taken` (the port and, where the system says, its holder), `pull-failed` (the
  registry's reason; "the registry wants a login" for 401 and 403), `wake-failed` (the step and the problem). Each
  is taken back when it ends, and none retries anything. Checked with the fake agent and a fake registry
  (`tests/needs.rs`); the holder lookup's parsers against output recorded from macOS 27 and Ubuntu 24.04, and on
  this Mac `lsof` named the test process that held the port.
- On the wire since `sdk-v0.3.0`: the kind, the subject, when it began, the facts, and the taking back
  (`cleared`); `EngineView.needs_you` is what stands, for a client that connects later (`tests/late.rs`).
  Not said by the engine: an image that runs translated (the storyboard's "worth doing" items
  are for the client to derive from `disk.usage` and `image.list`). Not checked: a holder owned by another user.
- **`out-of-memory` (8 Dec)**: every exit the kernel caused for want of memory (the agent's `oom`, from the
  container's `memory.events`) is said with the limit it met and the fix: its own limit ("cache ran out of memory:
  the kernel stopped it at its limit of 256 MiB", hint: a higher `-m` or `mem_limit`) or, with none, the memory all
  containers share (the VM's ceiling; the hint names `--memory`, stopping others, or a limit of its own). Facts:
  `container`, `exit_code`, `limit` (`container`, `vm` or `host`), `limit_bytes`. Taken back when a later run ends
  another way, when somebody starts it again (a restart by its policy does not), or when it is removed
  (`tests/oom.rs`, `engine/needs/oom.rs`). The container's page reads `ContainerView.oom` (sent by track E1c's
  engine change); the notice adds no field to the protocol.

## Bind mounts from the Mac, and on a Linux host (7 Dec)

Folders of the host mounted into a container (`-v ./src:/app`, `--mount type=bind`, Compose). The design, the
rule of what may be bound and the limits are in `crates/doze-containers/ARCHITECTURE.md`, "Bind mounts from the
host". Until this pass they had been checked only against the fake agent and the agent's own VM harness; the
first run against a real engine found a running container losing its folder whenever another folder was shared,
and one file change told to watchers ten times a second for ever. Both fixed, each with a test that failed first.

**Checked on a real engine and VM**, with the docker CLI 29.5.2 and Compose 5.4.0 (Apple M5 Max, macOS 27.0):
`spikes/e0-containers/engine/binds.sh`, **81 of 81**. Read-write and `:ro`; folders under the home, `/tmp` and
`/Volumes`; a relative path; a file; several mounts; the same folder in two containers; over a non-empty image
folder; nested; a missing source (`-v` makes it, `--mount` refuses, Compose's long syntax makes it); links
inside and pointing out, `..`, and a privileged container that mounts the device by hand; owners and modes;
`:cached`, `:delegated`, `:consistent`, `:z`, `:Z`; shares coming and going under a running container; a daemon
that goes and comes back; `docker cp`; inspect; a file event heard once, on a `:ro` bind too; a container's
sleep and wake; the VM's shutdown and boot; a folder deleted while the VM slept (the start fails by name in
about 200 ms); the rule's refusals and `--share-root`; the slow-folder warning; Compose short and long syntax.

**On a Linux host** (Lima, Ubuntu 24.04, kernel 6.8, arm64, the installed engine):
`spikes/e0-containers/linux/binds.sh`, **40 of 40**. There a bind is the host's own path: owners and modes are
the host's with no mapping (uid 1000 in a container is uid 1000 on the host, root is root), every kind of
inotify event arrives (a file made on the host was seen in the container within 24 ms), any path may be bound
but the engine's own.

To run them again (each starts and stops what it needs; the macOS ones use a throwaway home under `/tmp` and
their own socket):

```sh
cargo xtask containers-assets --out "$T/assets" && cargo build --release -p doze-containers
DOZE_CONTAINERS_ASSETS="$T/assets" DOZE_BIN="$T/release" spikes/e0-containers/engine/binds.sh
DOZE_CONTAINERS_ASSETS="$T/assets" DOZE_BIN="$T/release" spikes/e0-containers/engine/binds-bench.sh
sudo spikes/e0-containers/linux/binds.sh        # on the Linux host, the engine installed
```

### Measured on the Mac (`binds-bench.sh`, 7 Dec, load average 3 to 5, guest 4 CPUs and 2 GiB)

Times inside the guest, median of 3. The same folder tree in a bound folder under the home and in a named volume.

| 10,000 small files (0.2 to 4 kB, a `node_modules` shape) | bind, ms | volume, ms | bind / volume |
|---|---|---|---|
| unpack a tarball of them | 4,270 | 80 | 53 |
| stat every file, warm | 99 | 10 | 10 |
| stat every file, guest cache dropped | 199 | 19 | 10 |
| read every file, warm | 1,060 | 9 | about 100 (54 in the run before: the volume's 9 to 19 ms is at the clock's 10 ms step) |
| read every file, guest cache dropped | 1,109 | 290 | 3.8 |
| remove the tree | 910 | 29 | 31 |

| One file of 1 GiB | bind | volume | bind / volume |
|---|---|---|---|
| sequential write, then fsync | 439 ms (2.3 GiB/s) | 230 ms | 1.9 |
| sequential read, guest cache dropped | 280 ms (3.6 GiB/s) | 60 ms | 4.7 |

Plainly: **many small files in a bound folder are about 50 times slower than in a named volume** (10 times to
stat them, 30 to remove them), and one large file 2 to 5 times. It is the framework's device: the guest asks
the Mac at every open and stat, and no guest setting changes that (`crates/doze-guest/notes/HISTORY.md`,
"Measurements": the same ratios, and Colima's bind within 0.7 to 1.2 times ours). What the engine does about
it: at create, a bound folder with more than 10,000 files gets one sentence in the answer's `Warnings` with the
cost and the fix, a named volume over the heavy folder (`-v deps:/app/node_modules`), which has the volume's
speed inside the bound tree (in the mount checks).

**File events** (a change made on the Mac; ms until the watcher's line is back on the Mac; 10 changes of each of
edit in place, save by rename, new file, file removed):

| Tree bound | `inotifywait` | Node 22 `fs.watch` | Missed |
|---|---|---|---|
| 3 entries | median 67 to 74 (7 to 101) | median 71 to 73 (62 to 116) | 0 of 80 |
| 50,504 entries | median 69 to 72 (57 to 78) | median 67 to 71 (62 to 75) | 0 of 80 |

About 70 ms, of which 50 ms is the engine gathering changes into one request. A big tree is watched like a small
one (FSEvents is one stream for a tree); the 1 s poll of trees up to 1,000 entries is only a backstop. On a Linux
host events are the kernel's own.

**File events with the guest kernel's `/dev/doze-fsnotify`** (8 Dec; `spikes/e0-containers/fsevents/fsevents.sh`;
a throwaway engine on this Mac with the kernel of CI's `containers-kernel` job for this change (its `Image` is
9,766,920 B, the same size as main's: the 3.6 KB of code fit in the image's padding); four watchers in containers
on one bound folder at once; ms from the change on the Mac to the watcher's line back on the Mac, median (min to max), 10
of each; a change counts as heard when the watcher printed what it means, a move both of its names):

| Change | `inotifywait -m -r` | chokidar 4 (Node 22) | Rust `notify` 8 | Go fsnotify 1.9 |
|---|---|---|---|---|
| edit in place | 64 (52 to 66) | 64 (52 to 67) | 64 (52 to 66) | 64 (52 to 66) |
| new file | 61 (54 to 103) | 62 (55 to 104) | 61 (54 to 103) | 61 (54 to 103) |
| file removed | 61 (53 to 119) | 164 (154 to 225) | 61 (53 to 119) | 61 (54 to 119) |
| move in a folder | 61 (57 to 67), 10 as moves | 163 (158 to 173) | 61 (57 to 67), 10 as moves | 61 (57 to 67) |
| move across folders | 64 (58 to 67), 10 as moves | 169 (163 to 172) | 64 (58 to 67), 10 as moves | 64 (57 to 67) |
| save by rename | 63 (52 to 95) | 64 (52 to 97) | 63 (52 to 95) | 63 (52 to 95) |
| new folder with a file | 65 (53 to 97) | 65 (53 to 97) | 64 (52 to 96) | 64 (52 to 96) |
| edit in that new folder, 1 s later | 62 (55 to 67) | 63 (55 to 67) | 62 (55 to 67) | 62 (55 to 67) |
| folder removed | 64 (52 to 89) | 64 (53 to 91) | 64 (52 to 89) | 63 (52 to 89) |

None missed (0 of 360 for each watcher). "As moves": `IN_MOVED_FROM` and `IN_MOVED_TO` with one cookie, as a
local `mv` gives; chokidar tells no moves (a removal and an add) and waits 100 ms before it tells a removal (its
`atomic` option), and fsnotify tells a move as a rename and a create, so they have no column for it. Before this,
the edit inside a new folder was missed by every watcher but chokidar, and no watcher heard a create, delete or
move. **The agent no longer writes to the Mac's files to raise an event** (it set each file's time to what it was,
and made and removed `.doze-file-event` at a share's top, under the person's own tools).

A batch of new files written into one folder at once on the Mac, all heard by all four watchers, in one request:
2,000 files (written in 150 ms) last heard 301 to 311 ms after the first write (chokidar 408 ms); 4,000 files
(197 ms; a kernel of the same patch built in the Lima VM) 530 to 540 ms (chokidar 762 ms). So a request may carry
4,096 paths (it was 512, past which the folders that hold them were sent instead, and inotify-based watchers heard
none of 1,000 new files); past 4,096 that fallback stands. The cost in the guest is about 70 µs a name (a lookup at the Mac's file server).

**Wake** (`docker start` from a VM that is shut down, the whole wait as the docker CLI sees it, 5 runs):

| Folders the container binds | min | median | max |
|---|---|---|---|
| 0 | 205 ms | 219 ms | 223 ms |
| 1 | 199 ms | 210 ms | 218 ms |
| 10 | 201 ms | 208 ms | 213 ms |

Bound folders add nothing that can be told from the spread: a container's folders are shown to the device in
one request at its start, and the agent finds each within a millisecond.

### Not done, not checked

- **macOS asks the person** before the VM helper reads Desktop, Documents, Downloads, or the whole home, and
  the container's read waits for the answer (seen: the prompt for the Desktop folder). What follows the answer
  was not checked: it needs a person. The helper is signed ad hoc, so macOS may ask again after an engine
  update; a Developer ID signature would make one answer last.
- **The built-in list of folders that may be bound** (`/Users`, `/Volumes`, `/tmp`, `/var/folders`) is for the
  owner to confirm.
- **Propagation** (`rshared`, `rslave`) is accepted and nothing travels: on a Linux host a mount made on the
  host later does not appear in an `:rslave` bind (it does under Docker), and a container's mount does not reach
  the host.
- **Binds of the VM's own paths** on macOS (`/proc`, `/sys`, `/var/lib/...`: cAdvisor, node-exporter) are
  refused; they work under engines whose bind source is the VM.
- **A `-v` source deleted after create** fails the start by name; Docker makes it again. On purpose.
- **Rootless**: there is no rootless engine on Linux; the daemon is root's, and a member of the socket's group
  can bind any path as root, as with Docker's group. **SELinux**: `:z` and `:Z` relabel nothing; on an enforcing
  host a container is not labelled at all yet. **A real x86-64 host**: not run.
- `npm install` itself was not timed (it needs a registry and measures the network too); the tarball of 10,000
  files stands for it. Locks do not hold between a container and a Mac process. Names that differ only in case
  are one file on a case-insensitive Mac volume.
- The kernel `Image` of these runs was the one built on 1 Dec from the same configuration (the local kernel
  build could not run: the build VM's disk was full); CI builds its own.
## Private registries (7 Dec)

- **`docker login`, private pulls, `docker push`, a build `FROM` a private image, Compose pulls**: built, and
  the engine keeps no credentials (decision 0015; ARCHITECTURE.md, "Registries that ask for a login"). The
  client's login arrives with each request and lives as long as it; `POST /auth` checks it against the registry.
  Basic; Bearer with a token per scope (a password by `GET`, an identity token by the OAuth form, a registry
  token as it is), kept until it expires and renewed once on a 401; anonymous pulls as before.
- **Refusals in words**, to the client and in the `pull-failed` notice (its `refusal` detail): wants a login,
  wrong login, no access, rate-limited with the registry's `Retry-After`. Nothing is tried again.
- **Push**: what the store holds, byte for byte. A pulled layer goes back as its registry's blob, same digest; a
  built or committed layer as the uncompressed tar its manifest names (a larger upload than gzip; nothing is
  compressed again). Mounted from another repository of the same registry where the image is named there;
  otherwise one `PUT` per blob, or parts with `--push-chunk-mb`. One platform's manifest under the tag: never
  an index.
- **Checked** with `doze-oci-registry` behind a test guard (Basic, Bearer with a token endpoint, 429), in
  process: `tests/login.rs`, `tests/pushes.rs`, `tests/build_login.rs`, and `tests/secrets.rs`, which walks
  every kind of login and searches the daemon's log and everything a client can read for the planted password
  and tokens. For real, with the stock docker CLI, a real daemon and TLS under a test CA, 48 of 48 steps on
  macOS and on a Linux host, Docker Hub and ghcr.io among them for public images:
  `spikes/e0-containers/registry-auth/`.
- **Not checked**: a login to a real account at any registry (Docker Hub, ghcr.io, ECR, GCR, ACR, Harbor); a
  real credential helper (the CLI's `credsStore` road is walked with a fake one; no `osxkeychain` helper was
  called); a real 429; a registry that redirects an upload to another host.
- **A network whose IPv6 goes nowhere** (8 Dec): the engine opens each registry connection with the SDK's
  `doze-dial`, which races a host's IPv6 and IPv4 addresses (RFC 8305, 250 ms apart), as doze's own download client
  does. On this project's Mac, whose IPv6 goes nowhere, three cold pulls each through a throwaway engine took
  34-60 s before (busybox:1.37 59.6, 45.6, 34.5 s; alpine:3.20 34.8, 34.8, 52.2 s: each new connection waited about
  10 s on a dead IPv6 address) and 3.4-3.9 s after (busybox 3.9, 3.7, 3.4 s; alpine 3.8, 3.9, 3.9 s). Not covered:
  BuildKit's own fetches from a registry, which its Go code makes inside the VM, not through the daemon.
- **Not built**: a login on the control protocol's `image.pull`; `certs.d` and insecure registries (a private
  CA goes in the system's trust store or `SSL_CERT_FILE`; plain HTTP is for `localhost`, `127.0.0.1` and
  `[::1]` only); client certificates; `docker search` (refused in words: it is Docker Hub's index, not a
  registry's API); BuildKit's own road for logins (its session), which belongs to the BuildKit work.

## `docker cp` and Compose `watch`, with their real clients (8 Dec)

| Checked | How |
|---|---|
| `docker cp` both ways, against Moby | `spikes/e0-containers/parity/cp.sh` prints one line per case; the same script against Moby 29.1.3 on the same Linux host is the reference. **On a Linux host (Lima, Ubuntu 24.04, arm64) all 30 lines are Moby's.** On this Mac (docker 29.7.1) all 30 are Moby's too but for what the Mac itself decides: the group of a file under `/tmp` (wheel, as BSD gives a new file its folder's group) and the umask (022 against Lima's 002). Cases: a file, a folder to a new and an existing path, a folder's contents (`src/.`), a rename, a folder onto a file, a missing parent, `-a` as the container's user (1234:5678) and without it (the client's owner), a tar stream in and out (owners 33/44 kept in the stream), a link and `-L`, a missing path, a file to standard output, `/etc/hostname`, a stopped container both ways, a container never started, a named volume, a bind |
| 100 MiB each way | the same checksum; Mac 174 ms in, 165 ms out; Linux host 58 and 55 ms (Moby on that host: 77 and 99 ms) |
| Compose `watch` | `spikes/e0-containers/parity/watch.sh`, Compose 5.4.0 on this Mac and 2.40.3 on the Linux host: **17 of 17 on both, and on Moby**. Every action: `sync` (an edit, a new file, a new folder, a removal, a move, an `ignore`, 5 MB, 200 files at once, a name with spaces and accents: each seen in the container 0.5-0.7 s after the change, as on Moby), `sync+restart` (the same container, restarted), `sync+exec`, `rebuild` (a new image and container through BuildKit), a sync after the rebuild, and no error in Compose's log |

Fixed by these checks:
- **Compose's `watch` logged "Error handling changed files" for every removal** although the files went. It
  attaches to each exec it makes (which starts it) and then starts it again; Moby answers that second start, when
  it is not detached, with 200 and the refusal as the exec's output, and an error status only when detached. The
  engine answered 409. Now as Moby, in Moby's words (`Error: Exec command <id> is already running`; `tests/execstart.rs`).
- **`docker cp`'s "Could not find the file /x in container ..."** named the container by its full id; Docker names
  it as the client did.

How Compose's `watch` reaches a container, for what it needs of the engine: it watches the project on the host
itself and syncs by `exec` (`tar -x` from the exec's input, `rm -rf` for removals), so it needs exec with input and
the half-close at its end, and nothing of bind mounts or file events.

Not matched, not checked: a `cp` into a container whose root is read-only (`--read-only`) and into a `tmpfs` mount
(Moby's answers differ by path); a `watch` with `initial_sync`; `cp` of more than 100 MiB.

File events in bound folders, measured on a real VM with two watchers in containers and changes made on the Mac:
an edit, a new file, a new folder with a file in it, a later edit inside it, a move and a removal. Node 22's
`fs.watch(…, {recursive: true})` heard every one (it reads a folder again on any event). `inotifywait -m -r`
heard only `MODIFY` (and the agent's `.doze-file-event` made and removed at the top of the bound folder for
each new or removed file), so it set no watch on the new folder and missed the edit inside it. That is how
every watcher behaves that adds watches on `IN_CREATE` of a folder: Rust's `notify` (watchexec, cargo-watch,
Python's watchfiles, so `uvicorn --reload`), Go's fsnotify wrappers, Python's watchdog. The gap stands: the
guest can raise those events only by making, moving or removing the name itself, which would change the Mac's
files under the person's own tools, so it needs the guest's kernel to raise them on the agent's word (to come).
**Closed 8 Dec**: the guest's kernel now raises them on the agent's word (`/dev/doze-fsnotify`; the measurements
are under "Bind mounts from the Mac", "File events with the guest kernel's `/dev/doze-fsnotify`").

## Testcontainers with Ryuk, with a real client (8 Dec)

Testcontainers for Go 0.45.0 (Go is the quickest client toolchain on this Mac, and none was needed on the Linux
host: the test binary is cross-built) against the engine's socket, with Ryuk 0.14.0 on throughout:
`spikes/e0-containers/parity/testcontainers/`. **7 of 7 tests pass on this Mac, on a Linux host and on Moby
29.1.3 on that host; Ryuk reaps what a test leaves in 10.2 s on both** (Moby 10.4 s: its reconnection wait is 10 s).

| Checked | Mac (warm VM) | Linux host | Moby, same host |
|---|---|---|---|
| What the library detects: the host `localhost`, the engine's version and OS; `TESTCONTAINERS_HOST_OVERRIDE` (127.0.0.1) followed for every endpoint; the engine found through `~/.testcontainers.properties`' `tc.host` with no `DOCKER_HOST` (a throwaway `HOME`) | yes | yes | yes |
| A container's life: an HTTP wait, a GET through its port, exec with its exit code, a file put in and read back, logs, stop, start (its port asked again), terminate | nginx up in 1.1 s | 3.6 s with Ryuk's start | 0.4 s |
| The log wait (a line after 2 s; the second of two lines), the port wait (redis, then PING), the health wait (healthy from 3 s) | 2.07 s, 0.06-0.2 s, 3.07 s | 2.02 s, 0.2-3.9 s, 3.16 s | 2.19 s, 6.4 s, 3.27 s |
| The Postgres module, with its snapshot and restore (a template database made and dropped by exec) | 0.7 s | 0.8 s | 1.0 s |
| A network made by the library and a container reached by its alias | yes | yes | yes |
| Ryuk: a test process that exits leaving a container and a network; both gone, and Ryuk itself (`AutoRemove`) | 10.2 s | 10.2 s | 10.4 s |

Fixed by these checks (each held by a test):
- **Ryuk removed every image, stopped container, unused volume and network** the engine held when a session
  ended, not only its own: the image list and the four prunes passed over their filters (`label`, `label!`,
  `until`). Each prune now applies the filters Docker takes for it and refuses the others in Docker's words
  (`invalid filter 'x'`): a filter passed over removes more than was asked (`docker/imagefilter.rs`).
  `spikes/e0-containers/parity/prunes.sh` checks each prune with a label against an unlabelled twin (Moby the same).
  Not taken: `before` and `since` on an image list, `until` on a network prune (no time of making is kept): refused.
- **A port published as `HostPort: "0"`** (Moby 29's Go client writes it for every port published without one,
  Testcontainers' `ExposedPorts` among them) was published on port 0 and inspect said 0: every Testcontainers
  container failed in Ryuk's wait. "0" is any free port, as in Moby.
- **An exec whose program cannot be run** (`/bin/sh` in Ryuk, which has none: the port wait's check inside the
  container) answered the attach 404; Moby answers it on the stream and gives the exit code (126, 127) on the
  exec's inspect, which the library reads to skip that check. Now as Moby.
- **`docker cp` into a container of a gzip archive** (Testcontainers' `CopyToContainer`): refused as a broken tar.
  A put archive is taken plain, gzip or zstd; bzip2 and xz (which Moby also takes) are refused in words.

How the library finds the engine: `DOCKER_HOST`, then `tc.host` in `~/.testcontainers.properties`, then
`/var/run/docker.sock`; it does not read the docker CLI's contexts (checked: a context alone is "rootless Docker
not found"). With Doze the person sets `DOCKER_HOST` or `tc.host`; the engine makes no `/var/run/docker.sock`
(that needs root on macOS). Ryuk binds the engine's own socket (`/var/run/docker.sock` inside), which the engine
serves as any container's socket bind.

Not checked: Testcontainers for Java and Node (each has its own Docker client), Ryuk in privileged mode, a test
killed with `-9` mid-run (to Ryuk the same as an exit: its connection drops).

## UDP and IPv6 published ports, from the host (8 Dec)

`spikes/e0-containers/parity/ports.sh` with the host's own clients (curl, perl sockets, dig), `SLEEP=1` for a
container that sleeps (`dev.doze.sleep`) and `DZC` for the VM asleep too: **25 of 25 on this Mac, 23 of 23 on a
Linux host** (no VM there). Moby 29.1.3 on that host passed the same cases (the sleep ones are Doze's own) but
the 8 KiB datagrams sent at once, which the echo server loses (16 of 20).

| Checked | Mac | Linux host |
|---|---|---|
| TCP on 127.0.0.1 and ::1 for one `-p`; inspect shows `0.0.0.0` and `::`; a binding to 127.0.0.1 only and to [::1] only (and not the other family); `[::]` alone is IPv6 only | yes | yes |
| UDP echo on 127.0.0.1 and ::1; 50 clients at once each answered its own; 8 KiB datagrams; 9,300 bytes and 65,507 bytes (UDP's most) on both families | yes | yes |
| A real DNS server (dnsmasq) behind a published port: A over UDP on 127.0.0.1, AAAA over UDP on ::1, TCP on ::1; 200 questions in a row | 200 in 1.2 s | 200 in 2.9 s |
| A sleeping container woken by its first datagram, the datagram answered (the server binds 1 s after its start) | 1,113 ms, IPv4 and IPv6 alike | 1,125 and 1,118 ms |
| Woken by its first TCP connection over IPv6 | 45 ms | 20 ms |
| The VM asleep too, woken with the container by one datagram | 1,294 ms | (no VM) |

Fixed by these checks:
- **The datagram that woke a sleeping container was lost**: it reached the container before its program had
  bound the port, so the kernel answered "port unreachable"; the client's own retry decided (with the previous
  agent: no answer in 10 s, both families). The agent now holds it until the container's process has a socket
  bound to the port, as a TCP connection waits for its port to listen (decision 0019).
- **An answer over 9,216 bytes from a container never reached a client on the Mac**: macOS sends no datagram
  larger than a socket's send buffer, 9,216 bytes by default (`net.inet.udp.maxdgram`). Each published UDP socket
  now has a send buffer for the largest datagram. (A client on the Mac needs the same for its own large datagrams.)

Not matched or not checked: socat's `fork` echo loses some of many large datagrams that arrive at once, on Moby
too (16 of 20), so that case is sent one after another; a UDP server that binds in a network namespace other than
its container's first process is not waited for; IPv6 between containers (no IPv6 networks are made); a published
port on an IPv6 address of the Mac other than `::1`.
## Resources on demand: memory and CPUs (8 Dec)

Decision 0020. The VM's ceiling is most of the Mac's memory (all but a quarter, at least 4 GiB kept: 27 GiB on this
36 GiB Mac), its kernel starts with 2 GiB of it, and the agent adds 128 MiB blocks while containers need them (the
containers' `memory.high` raises a `high` event; no sampling). It has every core (`NR_CPUS` 8 to 64). `--memory`,
`--boot-memory` and `--cpus` still set them.

Measured on this Mac (M5 Max, 36 GiB, 18 cores, macOS 27). Each run: a fresh engine, one `docker run --rm alpine
true`, 20 s, then 180 s idle; per process the deltas of `proc_pid_rusage` (instructions retired and interrupt
wakeups do not depend on which core type ran the work; CPU time does, by up to 2x, which is why `ps` times of
single runs disagreed). Median of 5 (of 3 for 4 CPUs), range after; load average 1 to 7:

| VM process, 180 s idle | before (main: 2 GiB, 4 CPUs) | after (27 GiB ceiling, 18 CPUs) | after, `--cpus 4` |
|---|---|---|---|
| instructions retired | 74.9 M (66.3-78.2) | 91.4 M (71.3-93.5), +22% | 67.1 M (67.1-75.6) |
| interrupt wakeups | 1,501 (1,300-1,675) | 1,822 (1,407-1,849), +21% | 1,392 (1,360-1,554) |
| CPU time | 88.9 ms (55-99) | 97.3 ms (51-116) | 67.1 ms (48-91) |
| footprint | 92 MiB | 104 MiB | 93 MiB |

The helper and the daemon are the same before and after (helper 4.7 M instructions, 18 wakeups; daemon 35 M
instructions, about 1,700 wakeups in 180 s on main too).

- **Why idle costs more: the vCPUs, nothing else.** With the same build at 4 CPUs the VM is as quiet as main (memory
  on demand adds nothing at idle: the agent's watcher sleeps in `poll`). Each idle vCPU wakes a few times a minute
  for the guest kernel's own per-CPU work: in 120 s idle the guest's RCU softirqs went from 82 (4 CPUs) to 159 (18),
  timer and scheduler softirqs spread over all 18 (`/proc/softirqs`). That is +1.8 wakeups a second and about 92,000
  instructions a second: under 0.01% of one core.
- **Where the 12 MiB more goes: also the vCPUs.** At 4 CPUs the same build is 93 MiB. In the guest, 18 CPUs against 4:
  per-CPU areas 1,512 against 336 KiB, kernel stacks 3,172 against 1,664 KiB, slab 12.0 against 9.9 MiB, 2.1 MiB more
  reserved at boot; the rest (about 5 MiB) is per-vCPU state on the Mac's side and the per-CPU free-page lists.
- Fixed since by vCPUs on demand (next section).

For comparison, a 24 GiB ceiling with no memory on demand: 563 MiB fresh.

- A container that wrote 3 GiB to `/dev/shm` (`--shm-size=4g`) got it in 0.69 s, no restart, no kill: the agent
  added 1,024 then 1,152 MiB (4,173 MiB in the kernel after). After it exited the VM held 3,229 MiB for 60 s, then
  slept as a heavy idle VM (decision 0008): 0 MiB.
- **Limit, plainly**: memory a container freed stays the VM's while anything keeps the VM up, until macOS compresses
  those pages (under its own memory pressure) and the 30 s balloon look returns them, or until the VM sleeps.
  Virtualization.framework frees no page the guest touched that macOS has not compressed (memory/REPORT.md).
- Not checked: the Mac at memory pressure with this kernel; a ceiling past 27 GiB; an Intel Mac.

## Resources on demand: vCPUs (8 Dec)

Decision 0020, "CPUs on demand". The kernel brings up 4 of the VM's vCPUs (`--boot-cpus`, the helper's `maxcpus=`,
`HOTPLUG_CPU`); the agent puts every other one online when the containers' tasks wait for a CPU (a trigger on their
cgroup's `cpu.pressure`, 150 ms in a second) and takes them offline when the containers' cgroup empties
(`cgroup.events`). Both are change notices: nothing samples.

Same method as above (`proc_pid_rusage`, 180 s idle after one container; median of 5, of 3 after a load; range after):

| VM process, 180 s idle | main (2 GiB, 4 CPUs) | on demand (4 of 18 online) | on demand, after a load put 18 online and took 14 off |
|---|---|---|---|
| instructions retired | 80.2 M (66.7-85.6) | 75.8 M (67.5-88.8) | 69.7 M (66.5-70.4) |
| interrupt wakeups | 1,669 (1,382-1,854) | 1,591 (1,352-1,865) | 1,431 (1,379-1,444) |
| footprint | 92-93 MiB | 98-100 MiB | 158-180 MiB (what the load touched; the heavy sleep is at fresh + 128 MiB) |

- **Idle is back at main's level**, and a vCPU taken offline costs nothing afterwards: Virtualization.framework's
  thread for it is parked (the after-load column is the quietest).
- **6 MiB more than main at idle**: the kernel sizes its per-CPU areas by the CPUs that may come (18), online or not,
  and the framework keeps its per-vCPU state.
- **A CPU-heavy container gets every core**: 18 busy shell loops (`while [ $n -lt 1500000 ]`) took 8.2-8.6 s on main
  (4 CPUs), 4.4-5.0 s with 18 always online, and 5.0-5.7 s on demand (the trigger and 14 CPUs coming up cost about half
  a second); all 14 went offline when it ended.
- **The trigger is the containers' cgroup's, not the system's**: with `/proc/pressure/cpu` an idle VM retired 193 M
  instructions in 180 s, because a trigger makes the kernel's `psimon` look ten times a window while its group has
  any stall, and the system always has some.
- **Found on the way**: the kernel puts a NUL over the last byte of a pressure trigger it is written, so the agent's
  memory-pressure trigger (`some 10000 1000000`) had been 10 ms in 100 ms; both triggers are now written with their NUL.
- Not handled: a container pinned (`--cpuset-cpus`) to a CPU that is offline when it starts is refused by the kernel.
## The daemon at idle (8 Dec)

The daemon's main thread looked every 100 ms whether it was asked to stop or could exit idle: about 1,700 wakeups in
three idle minutes on main, the daemon's whole idle cost. It now sleeps on a socket that SIGTERM and SIGINT (through
`signal_hook`'s pipe) and `engine.stop` with `exit` ring, with a timeout only for the idle exit: what is left of
`--idle-exit-secs` when nothing is in use, the whole of it while something is (`Engine::idle_exit_in`); with
`--idle-exit-secs never` no timeout at all (`bin/daemon/unix.rs`, `until_the_end`).

Same method as the VM's (`proc_pid_rusage` of the daemon, 180 s idle after one container, `--idle-exit-secs never`):
Median of 5, range after:

| daemon, 180 s idle | main | this |
|---|---|---|
| interrupt wakeups | 1,698 (1,692-1,701) | 9 (8-15) |
| instructions retired | 34.9 M (33.7-35.9) | 4.6 M (4.0-6.0) |
| CPU time | 21.5 ms (20.4-26.6) | 3.4 ms (1.8-4.3) |

The wakeups left are the engine's 30 s load check and the requests it makes. Checked: an idle exit set to 5 s still
exits after 5 s; SIGTERM exits in 62 ms; `engine.stop` with `exit` rings the main thread (`tests/enginesock.rs`). A
daemon in use exits idle at most one idle time later than before (it looks again once per idle time, not every 100 ms).

## Resources on demand: the data disk (8 Dec)

Decision 0021. Before each boot the daemon makes the disk's sparse file larger (twice what it holds, at least
128 GiB, within the Mac's free space less a twentieth; `--disk-max-gib` caps it); while the VM runs the agent grows
the ext4 inside it, mounted, when under an eighth is free (by half again, at least 8 GiB). Under a thirty-second
free (only reached once it cannot grow) the engine raises `disk-nearly-full`, at the agent's full mark `disk-full`;
room again takes both back. The disk watch was already there and is the only thing that looks (`statvfs`, at the
pace the fastest writer could reach the next mark: once a second at most, every 15 to 30 s with room).

Checked on this Mac (`DOZE_CONTAINERS_NEW_DISK_MB=2048`, the release kernel, this branch's agent):

| Run | What happened |
|---|---|
| a 2 GiB disk, no cap | device made 128 GiB at the boot (`the data disk's device: 128 GiB, was 2 GiB`); a container wrote 1.7 GiB into a volume at 774 MB/s and `df` inside showed 9,855 MiB after: grown 2,048 → 10,240 MiB under it |
| `--disk-max-gib 3` | grown 2,048 → 3,072 MiB; at 182 MiB free `The containers' disk is nearly full: 182 MiB free of 2.8 GiB, and it cannot grow until the engine wakes again` (facts `disk_bytes`, `free_bytes`, `mac_free_bytes`); at 0 free `The containers' disk is full`; the files removed, both taken back |

Not checked: a grow past 16 TiB (needs `meta_bg` the kernel turns on itself, and 64-bit block numbers, which the
disk has); the Mac's own disk filling under a disk that grew into it (the device is set again at each boot from
what is free then); the hint's words in the app (the client shows `fault.hint`).

## Settings a person changes (22 Dec)

`engine.settings` and `engine.configure`: the VM's memory and CPUs, the proxy, mirrors of Docker Hub, insecure
registries and the range networks take their addresses from, kept in `settings.json` beside the warm window. The
design is in `crates/doze-containers/ARCHITECTURE.md` ("Settings a person changes").

- **Checked** by the crate's tests, with no VM and no network beyond this machine's loopback:
  `tests/settings.rs` (kept across a restart, the warm window and the settings do not drop each other, an older
  file loads, each refusal and that it changes nothing, a size waits for the VM's next start and nothing is
  restarted, a Linux host refuses a size, a new network comes from the kept range and an old one keeps its own, the
  overlaps named, a proxy's password in no view, containers given the proxy, both ops over the control socket),
  `tests/mirrors.rs` (the order mirrors are asked in and the fall back to Docker Hub), `tests/routes.rs` (a request
  through a real `CONNECT` proxy on loopback with its login as Basic, a proxy's refusal told without the password,
  an insecure registry that speaks no TLS reached over plain HTTP), and the unit tests of `proxy/`, `settings/` and
  `transport/route.rs` (the `no_proxy` rules, `scutil --proxy`, the routing table, redaction).
- **After a review (22 Dec)**, each with its test: `settings.json` is mode 0600 and a file that does not read is
  kept as `settings.json.unreadable`, each field read on its own (`settings.rs`, on a real disk in a temporary
  directory); changes made at once leave in force what is kept (`tests/settings.rs`); plain HTTP for an insecure
  registry only when TLS was not made, a POST never sent twice on a guess, and "plain" remembered only after a
  registry's answer (`tests/routes.rs`, `transport/route.rs`); `scutil`'s nested dictionaries skipped, a bare
  `no_proxy` name matching its subdomains, a range smaller than /20 refused, no login said back in a refusal, the
  system's proxy asked without a lock and within 2 s (`util::said_within`, `settings/outbound.rs`), a reset of the
  size accepted on a Linux host, no `*_now` without a running VM, and a pull this machine stopped not asked of the
  next mirror (`tests/mirrors.rs`, with a full disk).
- **Not checked:** on a real Mac with a VM (that the helper starts the VM with the kept size, and that a running
  VM's `vm-size.json` is read by the daemon that takes it over); against a real proxy, a real mirror or a real
  registry with a certificate that does not check out (the path without verification is `ureq`'s
  `disable_verification`, which no test here reaches: it needs a TLS server); the BuildKit builder with the proxy's
  variables; `scutil` and `netstat` beyond the outputs recorded in the tests.

## Not built yet

| Piece | State |
|---|---|
| The registry inside the engine, `docker build` (BuildKit), the wake event, the waking page, calibration (UDP and IPv6 ports: checked, above) | in progress in `doze-containers` (pass 3) |
| Returning a warm VM's memory to macOS (balloon, free-page reporting) | in progress; a warm VM grew to 405 MB in the soak and keeps it |
| Hooking into Doze: launchd/systemd socket activation, `.doze` names, the app's pages, the CLI | after doze-kafka, doze-app and doze-aws wrap up; facts for it in `crates/doze-containers/notes/HISTORY.md` |
| Linux host (no VM) | **built and tested in Lima VMs** (section below), head-to-heads on 7.0 and 6.8 done (3 Dec); Fedora 44 (SELinux enforcing) run, an install fix found; not yet: a real x86-64 host |
| Windows (WSL 2) | the Linux engine is its base (section below); WSL itself not run: `spikes/e0-containers/WINDOWS.md` |
| The ECS, ECR, ELBv2 and Lambda container faces in doze-aws | after the engine is hooked in |
| Fuzz targets in CI | CI changes are outside the rule above; property tests cover the parsers for now |

## launchd socket activation: built and run on a Mac (8 Dec)

- The daemon's `--launchd` (the socket launchd holds, by name) here; the job (its names and plist) in doze's SDK
  (`doze_containers_client::launchd`), and installing it, adopting an engine already there, switching when idle and
  one step back in the installer both front doors share (doze-containers-cli; PACKAGING.md sections 4, 10, 11).
- Run on this Mac under a throwaway label with engine/v0.1.0's set (doze's
  `tools/machine-test/containers-activation-e2e.sh`, 11 of 11): install, socket activation, idle exit and restart,
  a newer set switched to, an older kept out, `--previous`, uninstall, nothing left. launchd's own behaviour found
  there is in PACKAGING.md section 4.
- Not run: the helper and a container outliving a killed daemon under launchd (`launchd-machine-test.sh
  --with-vm`), across a logout, and with a notarised helper.

## Against Kiri, by factor (3 Dec)

The owner's bar: no extreme UX degradation and no key metric many times worse; a trade is fine when it is chosen
within Doze's goals and written down. From the final reports (`spikes/e0-containers/h2h/results/final-1201`,
`linux-7.0-final`, `linux-6.8`; n = 10). Factor = Doze / Kiri where lower is better; above 1, Doze is worse.

| Metric | macOS | Linux 7.0 | Linux 6.8 |
|---|---|---|---|
| warm `docker run` | 0.33 (16 vs 48 ms) | ~1.2 (20 vs 17 ms, noise) | engine part 0.39 |
| start after long idle | 0.09 (39 vs 439 ms) | 0.68 | ~1 |
| cold start | 0.75 (218 vs 291 ms) | 0.62 (76 vs 122 ms) | 0.37 (55 vs 149 ms) |
| idle memory, engine up | 0.82 (105 vs 128 MB) | 1.6 (8 vs 5 MB) | 1.6 (8 vs 5 MB) |
| idle CPU | 0.5 | 0.42 | 0.15 |
| memory 2 min after a heavy workload | ~0.004 (6.5 vs 1,609 MB) | ~1 | ~1 |
| disk | 0.08 (2.0 vs 26.2 GB) | 0.88 | 1.46 (1.58 vs 1.08 GB) |
| published ports, req/s (8 client processes on Linux) | 0.93 | 0.27 (54k vs 14.5k) | 0.28 (63k vs 17.7k) |
| soak, battery, differential | equal or better | equal or better | equal or better |

Large factors that are not a UX loss: the Linux "cold start, engine part" (6.2x) is how the time is split (our
daemon starts on the first connection under socket activation; Kiri's is started before the clock), the whole row
is ours; "first run after a pull" (1.8-2.3x, ~25 ms) is against Kiri's warm unpack cache (cold, Kiri takes 1.2-1.3 s).

Trades chosen (each within Doze's goals: light, instant, sleeps when idle):
- **A light idle VM stays warm on macOS** (~100-200 MB) for 39 ms starts after idle (Kiri sleeps it: 11 MB, 439 ms);
  a heavy VM sleeps after 60 s and gives everything back.
- **The VM keeps its page cache** (~190 MB more at the peak of a heavy workload on macOS, 1.12x) for volume and layer
  reads 6-16x faster than Kiri's; it returns when the VM sleeps.
- **Every layer converted to EROFS at pull** (+0.5 GB on Linux 6.8) for fast first runs and layers shared between
  images; after a prune we keep 1 MB, Kiri 1.7 GB. Compressed EROFS could shrink it if disk matters more.
- **One more process on macOS** (the VM helper): open architecture question.
- **A bounded retry when re-binding a port this engine released < 5 s ago** (up to 1 s; macOS releases a closed
  listener's address a moment late under load, no event to wait on; root cause not pinned down): a workaround, kept
  scoped.

Open: pulls ~1.16x slower on both platforms (0.5-2 s on a 15 s pull), in the download itself (likely extra TLS
handshakes to public.ecr.aws). A registry's 429 is told with its `Retry-After` and never waited out ("Private registries").

## Linux host (1 Dec)

The engine runs on Linux with no VM: `doze-containersd` (root) starts the agent (`doze-guest --host`) on the host's
kernel, behind the same `Vmm` trait (`hostagent.rs`). Static builds for aarch64 and x86_64 (musl), a tarball per arch
with install and uninstall scripts and systemd socket activation, `DOCKER_HOST=unix:///run/doze-containers/docker.sock`;
`dzc-test doctor` for any host. How each VM piece maps, the refusals, the doctor, and what was found:
`crates/doze-containers/notes/HISTORY.md` ("Linux host"); the agent's host mode: `crates/doze-guest/notes/HISTORY.md`
("on a real Linux host"); build, install, test and every result: `spikes/e0-containers/linux/README.md`.

| | kernel 7.0 | kernel 6.8 |
|---|---|---|
| layers | file-backed EROFS | EROFS through loop devices |
| battery | 27 pass, 1 n/a | 27 pass, 1 n/a |
| differential against dockerd | 52 of 54 | 52 of 54 |
| exec/attach and ports stress | 0 wrong, 0 hung; 10.7-11.6k req/s flat | 0 wrong, 0 hung; 10.5-11.7k req/s flat |
| the engine's life (binds, sleep, daemon and agent kills, power cut, idle exit) | all pass | all pass (after a takeover race was fixed) |
| agent ring b | 59 of 59 (3 Dec; the disk-full test was the kernel's large folios, test fixed) | 59 of 59 |
| head-to-head (n = 10, 3 Dec) | against Kiri 15 WORSE, 13 better, 40 equal; against dockerd 3 WORSE, 41 better, 18 equal | against Kiri 13 WORSE, 14 better, 38 equal; against dockerd 1 WORSE, 46 better, 15 equal |

Rows behind Kiri (3 Dec; causes in `crates/doze-containers/notes/HISTORY.md`, "Linux host, fourth session"): memory of the
engine's processes (about 3 MB: daemon 6.4 against 3.9 MB PSS, agent 2.0 against 0.7-1.3), ping by name (0.14
against 0.11 ms), postgres's first run after a pull against Kiri's warm unpack cache (46 against 12-26 ms; Kiri
cold 1.2-1.3 s), the engine's part of a cold service start (the whole row ours); on 7.0 the warm start's engine
part (whole row equal), 1 GiB through a port (18.1 against 19.8 GB/s) and container-to-container TCP (6.2 against
6.6 GB/s); on 6.8 requests/s with the harness's 8-thread client (11.2k against 14.8k: the client's interpreter
lock; with 8 processes 63.0k against 17.7k) and disk (1,578 against 1,079 MB: we convert every pulled layer,
Kiri unpacks at first run). Fixed this session: `rm` of a container the agent did not hold left its writable
layer (and anonymous volumes) for good, on macOS too after a VM sleep; on a host the agent flushed the host's whole
file system at each volume copy-up and `sync()`ed at each idle stop.

Decisions taken here, for the owner: networks on 10.208.0.0/12 and 10.224.0.0/12 (`dzc0`, `dz-<id>`), off Docker's
and Podman's ranges; published IPv4 ports by the kernel's translation in a table of our own (`route_localnet` on our
bridges only, loopback to containers dropped), the daemon's relay for IPv6, sleeping containers and kernels without
`nft_fib_ipv4`; three rules in Docker's `DOCKER-USER` (or `FORWARD`) with the host's `iptables` when another program's
forward policy drops; layer mounts kept 10 minutes after their last container; an idle daemon stops the agent with
it; restart policies start with the agent (the first use after a boot), not at boot. Open against Kiri: above.
