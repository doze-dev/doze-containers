# Doze Containers: the architecture

The engine as it is built: what runs, how the parts talk, where data lives, and what was measured. The reasons
for each major choice are in [docs/port/containers/decisions/](../../docs/port/containers/decisions/README.md);
what is built and checked is in [docs/port/containers/STATUS.md](../../docs/port/containers/STATUS.md); the dated
working notes it was built from are in [notes/HISTORY.md](notes/HISTORY.md) and
[../doze-guest/notes/HISTORY.md](../doze-guest/notes/HISTORY.md). `RUN` is the run directory (`--run`), `DATA` the
data directory (`--data`).

The engine is a program of its own. doze (its CLI, its daemon and its app) and doze-cloud reach it over its control
socket through `doze-containers-client`, which is the SDK's; nothing links the engine, and doze bundles a pinned
release of it. On its own it ships as doze-containers, with the command `dzc`. No Docker engine, containerd or runc
is involved.

**Directories.** `--data`, `--run`, `--assets` (or `DOZE_CONTAINERS_*`), else on macOS under Doze's home (`--home`
or `DOZE_HOME`): DATA `<home>/containers/data` (it must be on APFS: the data disk is a sparse file; checked at
start), RUN `<home>/containers/run`, or `$TMPDIR/doze-containers-<hash of home>` when a socket there would pass 103
bytes, the assets beside the daemon, the log `<home>/containers/logs/engine.log`
(`doze_containers_client::dirs`, which the CLI uses too). A Linux engine keeps the system's paths.

## Processes

| Process | What it is | Lives |
|---|---|---|
| `doze-containerd` | The engine. State, blob store, image pulls and conversion, logs, timers, the sleep and wake policy, the control protocol and the Docker Engine API. Threads and blocking I/O, no async runtime | Started by the first client (`dzc-test`) or by socket activation (`--inherit` takes the listening socket on standard input; `--launchd`, macOS, takes the one launchd holds for the job's `Sockets` entry `Listener`; the job and its plist are doze's SDK's, `doze_containers_client::launchd`, installed by `dzc install` or `doze containers install`; PACKAGING.md section 4). Exits after 30 s idle (`--idle-exit-secs`), but stays while any port is published |
| `doze-vmm` (macOS only) | A Swift helper that owns one VM through Virtualization.framework (`vmm/vmm.swift`). Holds `RUN/vmm.lock` while it lives | Outlives the daemon. A daemon that exits hands it the VM's sleep deadline; at the deadline the helper asks the agent to shut down. A daemon that starts finds it by its lock and takes the VM over |
| `doze-guest` | The agent and the container runtime: PID 1 in the VM, or `doze-guest --host` as the daemon's root child on a Linux host. Namespaces, cgroup v2, overlayfs over EROFS, seccomp, the device filter, networking, volumes, exec, file copy. All `unsafe` is in `doze-guest/src/sys/` | As long as the VM, or until the engine stops it on a host |
| `dzc-test` | The test client for the control protocol (`src/bin/dzc-test/`), on the light client crate `doze-containers-client` that Doze links. `dzc-test launch -- docker ...` starts the daemon and sets `DOCKER_HOST`. Not the product's command, which is `dzc` (`crates/dzc`, a main of a few lines over doze's `doze-containers-cli`); on Linux it is installed beside the daemon, off the PATH, because the install's own scripts stop the engine with it | One command |

The daemon's modules:

| Module | What it is |
|---|---|
| `state/` | Everything remembered, through `doze_fs::fs::Fs` (see "Crash safety") |
| `engine/` | The operations: create and start, stop and the rest of a life, exits and restart policies, exec, health, per-container sleep, the VM's wake and sleep, reconcile, pulls (side by side) and conversion, volumes, networks, published ports, binds, reclaim, push, save and load, `rmi` |
| `control/` | The control protocol's server |
| `docker/` | Our HTTP/1.1 server (`http.rs`) and `doze-dockerapi`'s routes mapped onto the engine |
| `streams.rs`, `framed.rs` | Logs, attach and exec as byte streams; a stream session over a handed-over connection |
| `agent.rs`, `vmm.rs` | Clients of the guest protocol (trait `Agent`) and of the helper (trait `Vmm`) |
| `handover.rs` | The pool of vsock connections the helper hands over |
| `hostagent.rs`, `host.rs` | The `Vmm` of a Linux host: the agent as a child process, the host's checks and `dzc-test doctor` |
| `remote/` | A registry that asks who is calling: one `Session` per client request (see "Registries that ask for a login") |
| `transport.rs` | HTTPS to registries (`ureq`, `rustls`), each connection opened by `doze-dial`'s race of a host's IPv6 and IPv4 addresses (RFC 8305). The agent, and its idle connections, live while a registry session does; on macOS the trust store is read by a child of the daemon (`doze-containerd --print-trust-roots`, `transport/roots.rs`), whose Security framework work would otherwise stay in the daemon's footprint |
| `daemonlog.rs` | The daemon's own log (`--log FILE`): its standard error through a pipe, each line stamped, in FILE and FILE.1 |
| `host/doctor.rs` | `--doctor --json`: the host's checks as one document (Linux: the kernel's; macOS: virtualization, DATA on APFS), the asset set, the socket's path |
| `logs.rs`, `logs/` | Containers' output on the host |

## Pulls side by side

Each image is pulled by a thread of its own (`engine/images/pulls.rs`), and whoever asked for it follows. What
pulls share is guarded by what it is, not by one lock:

| Shared | Guard |
|---|---|
| the same image, platform and login asked for twice | one pull: the second asker is told what it has done so far, then each step, and has its outcome |
| how many at once | six images in all, three from one registry, first come, first served (`turns.rs`): a registry that does not answer holds up its own images only |
| a layer two images need | fetched once from one registry: the second pull waits, then reads the store (`shared.rs`). Two registries each send their own: a pull from one that answers does not wait for one that may not |
| a layer's conversion over the same layers | done once (`once.rs`, claimed in `convert.rs`) |
| `diffids.json` | read, added to and written under a small lock |
| blobs and layer files no image names yet | whoever writes some (a pull, a load, a commit, a build step) is counted from before its first blob to its image's record, and the builder's push for each request. An image removed meanwhile leaves at once; its files go when the last writer ends (`writing.rs`). What a pull that did not end or a killed engine left goes with the next removal, or with `disk.reclaim` though no image goes with it |

A client that leaves (Ctrl-C, a closed connection, a cancelled control request) is let go at once, and with the last
one the pull stops. From then on its turn and its claims count no more, though its threads may wait out a silent
registry. What it had fetched whole stays for the next pull. Only silence ends a request, never the time a layer
takes: 20 s for a connection, 60 s for an answer to begin or for its next bytes (`transport.rs`). A request that got no
answer is not sent again by that pull; a layer whose bytes stopped is, twice.

## Registries that ask for a login

The engine stores no credentials, in memory past a request or on disk. A Docker client keeps them itself (its
`config.json`, or a credential helper such as the macOS keychain's) and sends them with each request that may
need them, in `X-Registry-Auth`; `POST /auth` (`docker login`) only checks them, and `docker logout` never
reaches the engine. Nothing in the engine pulls later by itself (not a wake, not a restart policy), so nothing
needs a login kept.

`remote::Session` is made from what one request carried and dies with it. It sits between the engine and the
wire (`remote::Wire`: `ureq` in the daemon): `doze-oci`'s puller sends its `GET`s through it and never sees a 401.

| The registry answers | The session |
|---|---|
| 401, `WWW-Authenticate: Basic` | sends the user name and password, then with every request to that registry |
| 401, `WWW-Authenticate: Bearer realm, service, scope` | gets a token from the realm: a `GET` with the password as Basic credentials (or none, for a public image), each scope as its own `scope` parameter; or, for an identity token, the OAuth form (`grant_type=refresh_token`). A registry token is sent as it is |
| 401 again | a refusal; nothing is sent a third time |
| 403 | a refusal |
| 429 | a refusal that says the registry's `Retry-After` when it is a number of seconds; never waited out |

A token is kept for its realm, service and scope until 10 s before it expires (`expires_in`, 60 s when the
service does not say, and never less), used for every request to that repository meanwhile (one token request
for the four workers of a pull), and renewed once when the registry answers 401 to it. What authorises goes
only to the registry's own origin and, for a login, to a token service reached over HTTPS or on the registry's
own origin: never to where a registry redirects a download. Plain HTTP is spoken to this machine's own names
only (`localhost`, `127.0.0.1`, `[::1]`); every other registry is HTTPS, checked against the system's trust
store (`SSL_CERT_FILE` names another; there is no `certs.d` and no insecure-registries setting).

`POST /auth` is the same session asking `GET /v2/`: 200 with `Login Succeeded` (and the refresh token as
`IdentityToken` when the token service gave one for `offline_token=true`), 401 with the refusal in words. A
registry that asks nothing of `/v2/` has checked nothing, as with Docker.

**A push** (`engine/push.rs`) goes through the same session, with the login its request carried. What is sent is
what the store holds, byte for byte: a pulled layer goes back as the blob its registry served (the store keeps
it beside the EROFS image, so the manifest's digests hold); a layer a build or a commit made goes as the tar it
was made as, uncompressed, as its manifest says. Nothing is compressed again, which would change digests, so
such a layer is a larger upload than Docker's gzip. For each blob: `HEAD`; if it is absent and the image has
another name at the same registry, `POST ?mount=<digest>&from=<that repository>` (201: nothing is sent); else
`POST` and one `PUT` of the whole blob, or, with `--push-chunk-mb N`, `PATCH`es of that size (not less than the
registry's `OCI-Chunk-Min-Length`) and a closing `PUT`. Chunks are off by default: nothing resumes an upload, so
they buy nothing, and some registries take one part only. Then the manifest of this platform under the tag. The
engine holds one platform of an image and never pushes an index that names manifests it lacks. A body is opened
afresh if a 401 answers it (a token ran out), once. A refusal is told to the client that asked; a push leaves no
notice.

Not built: credentials on the control protocol's `image.pull` (a Docker client is the way to pull a private
image); a `Retry-After` given as a date (told as "did not say"); the `account` parameter Docker adds to a
token request; client certificates.

A build's base images (`POST /build`, the legacy builder) are pulled with the login `X-Registry-Config` holds for
each one's registry. `GET /images/search` is refused in words: `docker search` asks Docker Hub's index, which is
no part of a registry.

Held by `tests/login.rs` (each refusal, each kind of login, the token's life, the origin rule), `tests/pushes.rs`
(mount, whole, parts, refusals, a body sent again) and
`tests/secrets.rs`: the test binary is run again for one walk through every kind of login, failures and a 429
included, and its whole standard error (the daemon's log) and every answer, event frame of both protocols,
notice, list and inspect are searched for the planted password, the tokens the registry issued and the headers
that carried them.

## BuildKit builds (`docker build`)

A current docker CLI (with buildx) builds with BuildKit over `POST /grpc` and `POST /session`. The engine relays both
to an upstream `buildkitd` it runs as a container of its own, the builder (`src/build/kit/`; decision 0016). The
classic `POST /build` (`src/build/classic/`) stays for CLIs without buildx.

| Piece | What it does | Where |
|---|---|---|
| The relay | `/grpc` and `/session` are answered `101 h2c` at once and relayed through `doze-h2` while the builder starts (buildx gives a slow `/grpc` up and falls back to running its own BuildKit). `/session` goes into `Control/Session` with its headers as metadata. A builder that cannot be had answers every call UNAVAILABLE with why | `kit/{mod,grpc,session,later}.rs` |
| Solve | Its `moby` exporter becomes BuildKit's `image` exporter, pushing to `127.0.0.1:15000/doze-build/<build>:latest`; its answer becomes Moby's (image id, names). `image-resolve-mode=pull` (`--pull`) is noted | `kit/solve.rs` |
| The import | When Solve ends, the pushed image is adopted (`adopt_image`) under the CLI's names on a thread of the relay's own, and the build's repository is taken away. A layer the engine has is not sent | `kit/import.rs` |
| The builder | `moby/buildkit` pinned by digest (root in the VM, rootless with no privileges on a Linux host), fetched on the first build (said once in the progress), state in the volume `doze-builder-state`, on the network `doze-builder`, stopped 60 s after the last build (`--builder-idle-secs`). A builder an earlier daemon left is stopped the same way. Hidden from Docker's lists and prunes; removals refused | `kit/{builder,image}.rs` |
| The builder's registry | The agent's `engine-ports`: `127.0.0.1:15000` in the builder's namespace, each connection handed to the engine. It writes only to builds' repositories, and nothing is adopted by itself. Nothing of the registry listens on the host: the loopback listener (`--registry-port`) was removed on 2026-12-11 | `kit/registry.rs`, agent `linux/hostports.rs` |
| The mirror | `buildkitd.toml` makes that registry the mirror of docker.io and every host a local image names; it answers from the engine's images (by name what the registry named, a pulled image's index; manifests and blobs from the store), 404 otherwise, and 404 for every manifest while a `--pull` build runs | `kit/mirror.rs` |
| The cache | BuildKit's own collection (10 GB, `--builder-cache-mb`). Its size is asked for (`Control/DiskUsage`) before each stop and kept (`state/builder-cache.json`) for `docker system df`, which wakes nothing. `/build/prune` wakes the builder and prunes only when that figure is above 0 | `kit/usage.rs` |
| Progress | The fetch of the builder is a step of its own at the head of the build's progress; the build's own repository is shown as the image's name | `kit/progress.rs` |

How it reaches the builder: on macOS by the agent's `dial` to its port 1234 on its own network; on a Linux host by a
Unix socket in its volume (the host's own users could reach a port on its bridge). An amd64 build on arm64 runs its
RUN steps through the VM's Rosetta: the builder's start removes BuildKit's QEMU for x86-64 when Rosetta is
registered, because BuildKit's own test runs in an empty chroot where Rosetta cannot work. A Linux host keeps
BuildKit's QEMU. The import keeps an image of another platform, the only image of its index. A `--platform` build
FROM an image built here gets that image, as the classic builder does. Checked by
`spikes/e0-containers/buildkit/real-check.sh`.

## Protocols

### The control protocol and the Docker Engine API, on one socket

The daemon listens on `RUN/engine.sock`; `RUN/docker.sock` is a second name for the same socket. One accept loop
serves both and tells them apart by a connection's first byte: `{` is the control protocol, anything else is HTTP.
One activated socket is then enough for launchd or systemd.

**The control protocol** (`doze-containers-proto`, `control.rs`, `CONTROL_PROTO = 1`) is newline-delimited JSON.
Each side sends `{"hello":{"proto","client","version","stream"}}`, the stack daemon's shape (the two protocols stay
separate); then `Request {id, op}` and `Frame {id, ok|err|event|end}`,
multiplexed by id, with `cancel` to end a stream. A process's bytes (logs, attach, exec) use a second connection
opened with a one-time `StreamTicket`. The ops: `engine.status` (never wakes the VM), `engine.wake`,
`engine.stop {force, exit}` (refused while containers run unless `force`; with `exit` the daemon exits after),
`engine.warm {secs}` (sets the warm window and keeps it in `settings.json`, which wins over `--warm-secs`),
`engine.settings` and `engine.configure` (the settings a person changes, as kept and as in force; neither wakes
or stops anything: "Settings a person changes", below),
`events {since, stock}` (resumable by sequence number, never wakes; `engine.status` answers the `seq` to
resume from, so a client reads its lists and then misses nothing), `stats {interval_ms}` (a sample of every running
container while the VM is awake, nothing while it sleeps; not a use: a connection with one open does not keep the
daemon), `image.pull|list|remove`, `container.create|start|stop|signal|remove|list|inspect|logs|exec|attach`,
`stream.resize`, `volume.create|list|remove`, `disk.usage`, `disk.reclaim {dry_run, volumes}` (every unused image,
and unused volumes when asked; answers exactly what went). With `stock` a client is also sent the stock: `Image` (with `used_by`, the containers that use it), `ImageRemoved`, `Volume`, `VolumeRemoved` and `Disk {disk, reclaimable}`. After any happening that may change it (an image or volume event of Docker's, a container made or removed, volumes measured) the engine compares its stock with what it last told and sends the difference (`engine/stock.rs`), so every writer is told, the Docker API's included, and nothing runs on a timer. The builder (`dev.doze.managed`) is left out of `container.list`, `volume.list`, their events and `disk.reclaim`, and `container.remove` and `volume.remove` refuse it. A doze stack's container (`dev.doze.stack`) is its stack's to stop: `container.stop`, `container.sleep` and a stopping `container.signal`, and Docker's stop, kill, restart and pause, are refused with a conflict naming the doze command (`doze off <block>`, `doze sleep <block>`, `doze restart <block>`), unless the hello says `doze stack`, its daemon (`engine/stacked.rs`). Exec (one asleep is woken, which its stack adopts), start, unpause, a signal that is not a stop, and removal by name are not refused. Every stop records who asked in `stopped_by` (the call's name, else the control client, else `the engine`), forced removal and restart included, so a stack's daemon never reads one as a crash; a stop whose process outlasted the grace and had to be ended with SIGKILL also records that grace in `killed_after_secs` (set before the kill, cleared at the next start), so a client reads it as stopped, not as a kill; and a daemon that has resumed says so with an `Engine` event. A container's view carries `owner` (`doze-stack`, `compose` or none), computed from its labels with the SDK's `Owner::of`. A `stats` sample carries the VM's footprint. Events include `Wake {cause, took_ms, stages, container, client}` (`client`: the hello's name of the control client that asked, set per request on its thread by `asker.rs`), `NeedsYou`, an `Engine` event at each wake step (`boot`, `agent`, `mounts`; a failed wake keeps its step), and every pull's steps from any client, each naming the image as asked (`engine/images/told.rs`). Each control request is logged (`control: top asked engine.wake`). A container's view carries when it went to sleep, its memory just before, its wakes and its last wake
(for `doze top`); the engine's view carries the VM's last wake and the notices that stand.

**Measured, or absent** (none of these is estimated):

| Field | What it is | How it is known |
|---|---|---|
| `EngineView.daemon_bytes` | the daemon's own resident memory | Linux: `VmRSS` of `/proc/self/status`. macOS: `/bin/ps -o rss= -p <own pid>` (about 2 ms; the call that would answer in-process needs `unsafe`). Taken when the engine's state is asked for and the last figure is older than 10 s; a daemon nobody looks at measures nothing (`engine/own.rs`) |
| `EngineView.connect_wakes_in_ms` | what a connection to a sleeping container's published port waits when the VM sleeps too | the median of the last twenty such waits (the VM's wake and the container's start together), kept in `calibration.json`; absent until there has been one |
| `ContainerView.memory_bytes` | a running or dozing container's memory | its figure in the last `stats` the engine asked the agent for anything (a `stats` stream, Docker's `stats`, the load check every 30 s on macOS, the balloon, and one a second after each start or wake), if that was within 90 s and in this run. The list asks the agent nothing. Absent asleep, exited, and until a first sample |
| `ContainerView.listening` | the TCP ports a container listens on (not its loopback alone), ports never exposed or published included | the agent's `listening` (feature of the same name), asked a second, 5 and 15 s after each start or wake and then with each `stats` the engine asks anyway, at most every 10 s per container (`engine/listening.rs`). No timer of its own; a view asks nothing. Kept while it sleeps (its last known list); absent once exited, before the first look and from an agent without the feature |
| `ContainerView.loopback_only` | the TCP ports it listens on its loopback alone (127.0.0.1, `::1`: a dev server on its default address), a port also open elsewhere left out | the agent's `listeners` (feature of the same name), asked in place of `listening` at the same looks, which then answers both lists; kept and dropped as `listening` is, and a change in either list is one event. Absent from an agent with `listening` alone |
| `ContainerStatsView.net_rx_bytes`, `net_tx_bytes` | bytes a container received and sent since it started | the agent reads `/proc/<pid>/net/dev` of its first process and sums every interface but `lo` (`doze-guest/src/netdev.rs`); absent with no network of its own. Docker's `stats` shows them as `eth0` |
| `ContainerView.idle_since_ms`, `connections` | when its sleep rule's clock started; the connections carried to its published ports | the sleep policy's last activity while it is awake with nothing carried and no exec running; the relay's count while it has published ports. A change of use alone is told as a `container` event at most every 5 s (`USE_TOLD`), the last change when that is up |
| `VolumeGone.last_used_ms` (`disk.reclaim`) | when a volume nothing uses was last used | when the last container that mounted it stopped (or fell asleep), noted as that container is removed, in `volumes.run`. Absent for a volume no started container mounted, and for one whose containers an engine before this one removed |
Doze links the light client `doze-containers-client` (the types, a blocking client, `dirs`), never the engine; its
image types come from `doze-oci` without its `store` feature (no hashing, decompression or file seam).

**The Docker Engine API** is served by our own HTTP/1.1 server (`docker/http.rs`) over `doze-dockerapi`'s routes
(API 1.54). A hijacked connection (`attach`, `exec`, `Upgrade: tcp`) is handed over whole. JSON bodies are read
within 16 MiB; archive uploads, image loads and registry uploads are streamed. Lists, inspects and pings answer
from the engine's state and never wake the VM.

### The guest protocol

The engine talks to the agent over three channels:

| Channel | macOS (vsock port) | Linux host | Carries |
|---|---|---|---|
| control | 10240 | `RUN/agent/control.sock` | NDJSON requests and answers (`prepare`, `start`, `exec`, `signal`, `freeze`, `release`, `list`, `set-clock`, `network-create`, `firewall`, `dns-replace`, `dial`, `share-add`, `archive-get`/`-put`, `top`, `update`, `trim`, `shutdown`, ...) and the agent's events (`exited`, `pressure`, `disk`, `socket-connection`, ...). One connection; the agent greets each new one with `ready` and replays what happened while nobody was connected |
| streams | 10241 | `RUN/agent/streams.sock` | One connection per process: a hello line with the ticket, the agent's one-line answer, then the bytes. Non-terminal output uses Docker's 8-byte stdout/stderr framing, so a hijacked Docker connection gets the agent's bytes unchanged |
| dial port | 10242 | (none) | Sessions, one after another on a kept connection: a published-port session (`PortDial` line) or a stream session (a stream hello) |

The guest protocol's version is 2 (`GUEST_PROTO`). An engine and an agent must be built together; the asset
manifest records the version.

### The connections on macOS

The helper exposes two sockets and is on no byte path:

- `RUN/vmm.sock`, admin: `status`, `stop`, `balloon`, `binds`, `heartbeat`, `deadline`.
- `RUN/vsock.sock`, descriptor handover: "PORT COUNT" asks for vsock connections; each comes back as a descriptor
  (SCM_RIGHTS) with a number; "c NUMBER" says one is done with, and the helper closes the framework's object
  100 ms later. The helper keeps that object until then: closing it while the descriptor is in use breaks the
  connection, and a socket that is only in flight can be collected by macOS.

The daemon's control connection (10240) is handed over this way and kept. A pool of connections to the dial
port (10242) is kept made in advance (8 asked for when fewer than 8 are idle, at most 64 idle). Each carries
sessions:

- **A published-port session** opens with a `PortDial {container, port, wait_ms}` line. The agent connects to the
  address the last `firewall` policy publishes for that pair, and only to one it publishes, answers one byte,
  and both directions are frames.
- **A stream session** (logs, attach, exec, archives) opens with the stream connection's hello in place of the
  `PortDial` line; every byte after it, both ways, is frames. Archives are served by the agent straight on the
  frames; process streams go through a socket pair to the usual stream handler.

A frame is a 4-byte big-endian length and that many bytes; each direction ends with an empty frame. The end is a
frame and not a half-close because Virtualization.framework now and then does not pass a half-close across a
vsock connection (1 connection in 2,000 to 4,000; [HISTORY, "1 Dec, 04:05-05:35"](notes/HISTORY.md)). After both
end frames the connection goes back to the pool for the next session; a session cut short closes it.

Each side sends only as much as the other has said it has room for (256 KiB), and the engine reads that much whether or
not its client does. Otherwise one client that does not read stops every connection of the VM: the framework writes to
the host with a blocking call on the one queue of the VM's vsock device. `crates/doze-session/NOTES.md` has the wire, the
measurements and what is not covered.

The agent still listens on 10241 in the VM, for the agent's own VM test harness
(`spikes/e0-containers/guest-boot/boot.swift`) and the helper's optional heartbeat. The helper's old copying
bridges (`agent-control.sock`, `agent-streams.sock`) and the engine's fallbacks to them are removed.

### The connections on a Linux host

The agent listens on `RUN/agent/control.sock` and `RUN/agent/streams.sock`, plain Unix sockets. Linux keeps a
half-close on a Unix socket, so there are no framed sessions and no dial port.

## The VM on macOS

One VM per engine, under Virtualization.framework, started by the helper: our kernel (Linux 6.18.58, arm64, built
from `allnoconfig` and our fragments, with `TRANSPARENT_HUGEPAGE` in madvise mode and the balloon), an initramfs
holding the agent, and these devices:

| Device | What it is |
|---|---|
| data disk | `DATA/vm/data.img`, read-write, serial `doze-data`, `.cached` with `.fsync` (a guest fsync is an fsync of the image). A sparse file made larger before each boot, as far as the Mac's free space allows, and its ext4 grown while mounted when it nears full (decision 0021) |
| `doze-layers` | the converted-layers directory, a read-only virtio-fs share, mounted at `/layers` |
| `doze-binds` | a second virtio-fs share holding the host directories containers bind; starts empty and its set is replaced at run time (`binds` admin op, then `share-add` to the agent). A name in it is for one folder, not for a path (`engine/binds/folder.rs`): it holds the folder's device and inode, since the framework opens a folder once and goes on showing that one when another is made in its place. The helper keeps the framework's object for each directory that stays: a new object for the same path cuts every bind made from it. A daemon that takes a VM over asks the agent for its shares (`share-list`) before it changes the set |
| Rosetta | a share at `/run/rosetta` with its binfmt_misc entry, for `linux/amd64` images |
| network | Virtualization.framework's NAT; the agent runs DHCP. The VM keeps one Ethernet address (`DATA/vm/mac`), so the Mac gives it the same IP address each boot. The last lease is kept (`state/uplink.json`), used by the engine at once on later boots, and put on the VM's interface from its first moment (`doze-vmm --uplink`, the kernel's `doze.uplink=`, the agent's `uplink/hint.rs`): a container started before the Mac's DHCP answer has a way out (decision 0018) |
| vsock, balloon, entropy, console | |

The VM gets four fifths of the Mac's cores unless a count is set (rounded down, at least 1; its kernel brings up 4 and
the agent the rest while containers wait for a CPU) and a memory
ceiling of most of the Mac's; its kernel starts with 2 GiB and the agent adds the
rest in 128 MiB blocks as containers need it (decision 0020; `--memory`, `--boot-memory`, `--cpus`). Measurements
before 8 Dec were made with 2 GiB and 4 CPUs. The helper also starts a write-out of
the data disk's image (`F_FLUSH_DATA`) at most every 20 ms while the guest writes, so the guest's own fsync finds
little left to write. The guest's fsync is still the framework's fsync.

## The Linux host mode

On Linux there is no VM. `doze-containerd` runs as root and starts `doze-guest --host` as a child in its own
process group, behind the same `Vmm` trait (`hostagent.rs`); everything above the trait is the code macOS runs.

| VM piece on macOS | On a Linux host |
|---|---|
| the helper and `vmm.lock` | the agent holds `RUN/agent/agent.lock` itself and is found again by a daemon that comes back |
| VM sleep and wake | "sleep" is the agent shutting down (its containers end, its bridges and tables go); "wake" is a new agent, a few ms |
| the helper keeping the warm deadline | none: a daemon that exits idle with nothing running stops the agent with it |
| the data disk | `DATA/host/containers` and `DATA/host/volumes` on the host's file system; no trim (the host trims its own) |
| the layers share | the layers directory itself; each layer file mounted file-backed where the kernel can, else through a loop device; decided by a probe mount on the data directory's file system at start |
| the bind share | the host's paths, bound directly ("Bind mounts from the host") |
| the agent's mounts | in a mount namespace of its own, receive-only propagation; they never show in the host's table |
| `set-clock`, DHCP | ignored; resolvers from the host |

The daemon refuses to start, naming each missing piece, when it is not root or the kernel lacks cgroup v2 with
memory, pids and the freezer, overlayfs, EROFS, nftables with NAT, veth, bridges, namespaces, seccomp or cgroup BPF.
`dzc-test doctor` prints the same checks without root. Static builds for aarch64 and x86_64 (musl) are installed with
systemd socket activation (`spikes/e0-containers/linux/`).

## Storage

| What | Where and how |
|---|---|
| Blobs | `doze-oci`'s content-addressed store on `doze-fs`. A blob is staged in the directory it will live in and renamed into place. The engine's registry uses the same store: a blob stays while an image of the engine names it or a repository of the registry links it |
| Layers | Converted at pull, by our own EROFS writer in `doze-oci`, one uncompressed EROFS image per layer, keyed by chain id (the layer and everything under it), with the directory index after each chain beside it (`<chain>.dirs`) and a durable map from blob to diff id (`diffids.json`). The converter carries the lower layers' directory metadata forward. The largest layer of a pull (16 MiB or more) is converted while it downloads |
| A container's root | overlayfs with one `lowerdir+` per layer (each layer file mounted read-only as EROFS with `directio` in the VM) and a writable layer `containers/<id>/{upper,work}` on the data disk |
| The data disk | An ext4 image formatted by `doze-ext4` on first use: 64 GiB sparse, 64 MiB journal, about 1.7 MB on the host when new. The agent trims (`syncfs`, then `FITRIM`) 2 s after a container's process ends or a container or volume is removed, when the disk was written since the last trim, and looks every 10 minutes |
| Volumes | Directories on the data disk with Docker's copy-up. Anonymous volumes are named by the engine (64 hex digits). A `--rm` container's anonymous volumes are kept in memory only |
| The data's format | `DATA/FORMAT` holds a number (`dataformat::DATA_FORMAT`, today 1), written at the first start. A daemon refuses, in words and before it opens anything, data whose number is above its own: one step back is kept after an update (`install --previous`), and an older engine must never misread what a newer one wrote. The number moves only when a kept file changes meaning; a new format comes with the move from the old one |
| Logs | On the host, cut into records at line ends (16 KiB at most), two segments, 512 MiB per container by default |
| File events | FSEvents on the bound directories, and small trees also polled; passed to the agent, which has the guest's kernel look each name up again and raise the create, delete, move or modify a change made in the guest would have (`/dev/doze-fsnotify`, "File events on macOS"). Nothing is written to the Mac's files. A path is told only when its time, size or inode differs from what was last told (`engine/watch/echo.rs`) |

## Bind mounts from the host

`docker run -v ./src:/app`, `--mount type=bind`, Compose's short and long volume syntax. Checked against a real
engine and VM by `spikes/e0-containers/engine/binds.sh` (macOS) and on a Linux host by
`spikes/e0-containers/linux/binds.sh`; the measurements are in STATUS.md, "Bind mounts from the Mac".

**The road on macOS is virtio-fs**, the only file-sharing device Virtualization.framework has. One device,
`doze-binds`, shows several directories and starts with none. A directory is shared when a container that binds
it starts and taken away when no container record binds from it; a share is the directory bound, or for a bound
file its directory. The whole home is NOT shared up front, which is what Colima and Docker Desktop do: what a
container can reach of the Mac is what it was given, and what the VM can reach is the union of what its
containers were given. The agent mounts the device at `/run/doze/shares/doze-binds` (`nosuid,nodev`) and makes
each bind from a path beneath a share (`openat2` with `RESOLVE_BENEATH`).

**On a Linux host** there is no share and no watcher: the source is the host's own path, bound directly by the
agent in its own mount namespace (receive-only propagation).

### What may be bound (`engine/binds/rule.rs`: one table)

| Host | May be bound | Never |
|---|---|---|
| macOS | a path that RESOLVES (every link followed) under `/Users`, `/Volumes`, `/tmp` or `/var/folders`, or under a folder the daemon was started with (`--share-root DIR`, any number) | the engine's own folders (data, run, logs) and anything inside them; no flag opens them |
| Linux | any path, as with Docker there (the engine is root's) | the same |

- The rule is applied at create to the resolved path, before a missing source is made, and the refusal names
  the path, what it resolves to, the folders shared and the flag. At every start the source is resolved again:
  one that has become a link to somewhere else is refused, never shared under its old name.
- A folder that HOLDS the engine's folders may be bound (`-v $HOME:/h` works, as elsewhere): the rule keeps a
  container from being pointed at the engine's state by accident, it does not hide it from someone who binds
  their whole home.
- The built-in list is Docker Desktop's defaults without `/private` (which is also `/etc` and `/var`). **For the
  owner to confirm.**
- Docker's socket (`/var/run/docker.sock`) and the engine's own two are not files to share: a container that
  binds one gets a socket of the agent's whose connections come to the engine.

### What a container, and the VM, can reach

- **A default container**: the folders and files bound into it, read-only where the bind says so. A link inside
  a bound folder is resolved in the container's own root: one that points outside the folder (absolute, or
  through `..`) reads the container's files or nothing, never the Mac's.
- **A privileged container, or code that has broken out into the guest**: every folder shared with the VM right
  now by any container, read-write (a `:ro` bind is a read-only mount from a writable share, so that file events
  work; the mount flag is all that protects the Mac's files from such a container), and for a bound file its
  whole directory. Not the rest of the home. The device's own top is as far as `..` goes; the Mac's file server
  does not follow a link out of a share for the guest.
- A source is opened beneath its share by the agent, so an engine that did not resolve, or a link swapped
  after it looked, cannot make the agent bind something of the guest's. In the VM a bind of a guest path
  (`/proc`, `/sys`, `/var/lib`) is refused: there is no host path of that name to share. **Not matched**: tools
  that bind the VM's own `/proc` or `/sys` (cAdvisor, node-exporter), which work under engines whose bind
  source is the VM.

### Owners and modes on macOS

The Mac's file server decides, not the guest. A file shows as owned by whoever looks: root in a container sees
`0:0`, uid 1000 sees `1000:1000`, for the same file (the guest keeps an answer about a second, so a user who
looks within a second of another may be shown the other's). On the Mac everything a container makes belongs to
the user who runs the engine, whoever made it in the container. Permission bits are checked on the Mac against
that user: any user in a container can do what the Mac user can. `chmod` changes the Mac file's bits (setuid is
dropped); `chown` answers success and changes nothing. This is what Colima and Docker Desktop show. `flock` and
`fcntl` locks hold between containers, not between a container and a Mac process.

### macOS asks the person

A program needs the person's leave to read Desktop, Documents, Downloads and removable or network volumes.
When a container binds one of them, or the whole home, macOS shows its prompt for the VM helper (`doze-vmm`)
at the first read, and **that read waits in the container until the prompt is answered**: to the person at the
terminal it looks like a container that hangs. A project elsewhere under the home (`~/Code`, `~/src`) raises
nothing. The helper is signed ad hoc for now, so macOS may ask again after an update of the engine. The engine's
own looks at a bound tree (the count behind the slow-folder warning, the poll) pass over those folders, so the
daemon raises no prompt of its own (`rule::asked_for`). Seen on a real Mac: `-v $HOME:/h` starts, macOS
prompts for the Desktop folder; what follows the answer was not checked (it needs a person).

### Docker's rules, as kept

| | |
|---|---|
| a `-v` source that is missing | made as a directory (and its parents), owned by the Mac user |
| a `--mount` source that is missing | refused: `bind source path does not exist: PATH`; made instead when `BindOptions.CreateMountpoint` is set, which Compose's long syntax sends (`create_host_path`, on by default) |
| a source deleted after create | the start fails by name at once; nothing is made, shared or tried again (Docker makes a `-v` source again at every start: not matched on purpose) |
| a source taken away and made again, or replaced (`git switch`, an editor's save by rename) | the next start, wake or restart has what is there then; the agent asks the Mac again for each name on the way, since the guest remembers names for about a second. A run keeps what it was started with, and reads an empty folder or "No such file or directory": its log says so once for each bind (`engine/binds/replaced.rs`, asked when the watcher reports a change). A container frozen for being idle is put to sleep instead, so that its wake has the new one |
| `:ro`, `readonly` | a read-only mount |
| `:cached`, `:delegated`, `:consistent` | accepted, no meaning (as on Docker Desktop today) |
| `:z`, `:Z` | accepted, no meaning: neither the Mac nor the VM labels files; on a Linux host containers are not SELinux-labelled yet |
| propagation (`rshared`, `rslave`, ...) | accepted, set on the mount and shown by inspect, and **nothing travels in either direction**. On macOS there is no mount of the Mac's to send or receive. On a Linux host, checked: a mount made on the host after the container started does not appear in an `:rslave` bind (it does under Docker), and a mount a container makes under an `:rshared` bind does not reach the host (the agent's mount namespace only receives). Not matched; tools that need it (a CSI or FUSE helper in a container) do not work |

### Sleep and wake

Shares live in the VM, so a new VM starts with none. Nothing is restored at boot: a container's folders are
shown to the device, in one `binds` op, when that container starts (its own wake, a restart policy, a
`docker start`), and the agent is told of each. A daemon that takes over a running VM asks the agent what is
shared (`share-list`) before it changes the device. A source that is gone fails that container's start by name
within the same step; the rest of the wake is not held up and nothing is retried (decision 0014). Measured:
a `docker start` from a stopped VM takes the same with 0, 1 or 10 folders bound, to within its own spread
(STATUS.md).

### File events on macOS

virtio-fs tells the guest nothing when a file changes on the Mac. The engine watches every shared directory
(FSEvents, through `notify`; trees of at most 1,000 entries are also walked every second, a backstop from a day
when FSEvents on the measuring Mac ran seconds late), gathers changed paths for 50 ms and sends them to the
agent (at most 4,096 paths in a request), which writes them to the guest kernel's `/dev/doze-fsnotify`. That
device is a small addition to the kernel (`assets/kernel/doze-fsnotify.patch`, `fs/fuse/doze_notify.c`,
`CONFIG_DOZE_FUSE_NOTIFY`): for each name on a path, from the share's top, it notes what the guest had cached,
looks the name up again (one request to the Mac's file server) and raises what a change made in the guest would
have raised. **Nothing is written to the Mac's files** (until 2026-12-08 the agent set each file's time to what
it was and made and removed a `.doze-file-event` file, which raced the person's own tools).

- What a watcher gets: `IN_CREATE` for a new name (a folder with `IN_ISDIR`, and then each name in it the Mac
  reported), `IN_DELETE` for one gone (a folder also gets `IN_DELETE_SELF`), `IN_MOVED_FROM` and `IN_MOVED_TO`
  with one cookie when both names of a move come in one request (the same inode at the new name; otherwise a
  delete and a create), and `IN_MODIFY` for a file still there. A save by rename is a delete and a create, or a
  move when the temporary name was reported too. So watchers that add a watch on `IN_CREATE` of a new folder
  (`inotifywait -r`, Rust's `notify`, Go's fsnotify, Python's watchdog) hear later edits inside it.
- The kernel raises a create, delete or move only for a name whose state it finds changed, so a caller can make
  it look again but not invent a name; a folder still there gets `IN_MODIFY` only if its time changed. The
  device is mode 0600 and needs `CAP_SYS_ADMIN` to open; containers have their own `/dev` without it. The path
  is walked through the kernel's own entries from a directory on a virtiofs mount, following no link and no
  `..`.
- Past 4,096 paths in one request, the folders that hold them are sent instead and a watcher hears only that the
  folder changed (chokidar and Node's `fs.watch` read it again; inotify-based tools do not). 2,000 new files at
  once were one request and heard by every watcher within about 300 ms (STATUS.md).
- A move whose two names fall into different requests is a delete and a create.
- A large tree (50,000 files) is watched like a small one: FSEvents is one stream for a tree. Its events were
  not late or lost in the measurements; only the backstop poll does not cover it.
- A `:ro` bind has events (its share is writable). A change the container itself makes is told to it once more.

### Speed, said where it is slow

A bound folder is as slow as the framework's device: the guest asks the Mac at every open and stat. Measured,
it is about 50 times slower than a named volume to unpack or read 10,000 small files and 2 to 4 times for one
large file (STATUS.md). The engine does not refuse: at create, a bound folder holding more than 10,000 files
(counted for at most 100 ms) puts one sentence in the answer's `Warnings`, which the docker CLI prints, with the
cost and the volume that avoids it (`-v deps:/app/node_modules`: a named volume mounted over the heavy folder
inside the bound tree). `engine/binds/slow.rs`.

## Networking

The agent makes the networks: bridges and veths by netlink, an embedded DNS server, nftables rules written by
hand. The engine keeps the network state (`doze_runspec::net::NetState`; networks in `net.json`, flushed,
endpoints in `net.run`, not flushed), sends `network-create` when a container first needs a network, `firewall`
only when the policy changed (one send at a time), and `dns-replace` to running containers when names change. The
default bridge, user networks, `host`, `none` and `container:<id>` are built. `host.docker.internal`,
`gateway.docker.internal`, `host.containers.internal` and `host-gateway` are the VM's router (the Mac) on macOS and
the default bridge's gateway on a Linux host. Linux host networks are `dzc0` and `dz-<id>` on 10.208.0.0/12 and
10.224.0.0/12, off Docker's and Podman's ranges.

### Names in the VM: answered by the Mac (decision 0017)

The VM's resolver, the Mac's DNS proxy behind Virtualization.framework's NAT, answers nothing for about 2.3 s after
each boot. So in the VM, a question for the VM's resolvers goes to the helper instead:

- The agent's DNS server (127.0.0.11; on the default bridge too, which catches what the container sends to port 53 of
  the resolvers its `resolv.conf` names) sends it over vsock port 10243.
- The helper asks the Mac's resolver (libresolv's `dns_query`: split DNS, a VPN's domains, `/etc/resolver`) and
  sends back the whole answer. The agent marks it as a response, which `dns_query` does not (Go drops a reply that
  is not marked: decision 0017, correction of 12 Dec).
- The engine leaves a DNS view's `upstream` empty in the VM for "the VM's resolvers"; `--dns` servers are asked
  over the network as named.
- A question the Mac has not answered in 4 s gets SERVFAIL.
- Code: agent `linux/net/hostdns.rs`, helper `vmm/dns.swift` and `vmm/dnsquestion.swift` (its parser, fuzzed by
  `fuzz/fuzz_targets/fuzz_host_dns.swift`).
- Checked by `spikes/e0-containers/engine/dns-wake.sh`.

### The Mac's loopback from a container (decision 0022)

In the VM, a container's TCP connection to the Mac (the router, what `host.docker.internal` names) goes through the
VM's NAT first, as it always did, to a server on the Mac's bridge address or on every address. When that connect is
refused, it reaches a server on the Mac's 127.0.0.1 or `::1` instead, as under Docker Desktop and OrbStack.

- **In the container's namespace:** the container's DNS server has a third socket, a TCP listener on 127.0.0.11, and a
  rule after the DNS rules in the same `dns` chain moves TCP to the router there (the router's port 53, UDP and TCP,
  goes to the DNS server itself, as 127.0.0.11:53 does). The DNS server's TCP thread accepts both, so this adds no thread while nothing comes.
- **In the agent** (`linux/net/hostloop.rs`): each connection gets a thread, at most 1,024 at once. The kernel says
  where it was going (`SO_ORIGINAL_DST`; anything but the router is closed).
  - The agent connects to the router's port through the NAT and copies. This is the fast road: 3 to 8 GB/s for one
    transfer.
  - When that connect is refused, or nothing answers within 500 ms (a firewall that drops), it opens vsock port 10244
    to the helper and sends the port, nothing else.
- **In the helper** (`vmm/hostloop.swift`): it connects to 127.0.0.1 at that port, or to `::1` when that refuses,
  answers one byte, and carries the bytes as the dial port's frames: the framework does not pass a guest's
  half-close on. It dials loopback only. Nothing listens on the Mac for it.
- **Which answers:** a server on the bridge address or on every address answers before one on loopback at the same
  port. A loopback-only server pays one refused connect first (about 0.1 ms).
- **The router at a container's start:** the lease's, else the last boot's from the kernel's command line, else
  the first lease, waited for up to 1 s (`uplink::router`). A container started in a boot's first 100 ms had no
  rule before this was added.
- **Any container can reach any port on the Mac's loopback**, the doze front door and the owner's own servers
  included, as under Docker Desktop and OrbStack. Nothing outside this engine's containers reaches it this way, and
  the LAN reaches nothing new.
- **Not covered:**
  - UDP: decision 0026, below. DNS is decision 0017's.
  - `--network host` containers and BuildKit's `RUN` steps are covered since 12 Dec (below).
  - A Linux host: there `host.docker.internal` is the default bridge's gateway, as under Docker Engine with
    `--add-host host.docker.internal:host-gateway`, and a server on the host's 127.0.0.1 is not reached, as under
    Docker on Linux.
  - A connection nothing answers on either road: it was accepted already, so the container sees it reset, not
    refused.
  - Past 1,024 connections to the Mac at once, a connection is closed at once. Before this, connections to the
    router did not pass through the agent.
- **Code:** agent `linux/net/hostloop.rs`, `dns/sockets.rs`, `dns/tcp.rs`; helper `vmm/hostloop.swift`,
  `vmm/hostlooprequest.swift` (its parsers, fuzzed by `fuzz/fuzz_targets/fuzz_host_loopback.swift`).
- **Checked by:** the root tests `linux::net::hostloop_tests` and `spikes/e0-containers/engine/host-loopback.sh` on a
  Mac.

### `.doze` names from a container (decision 0024)

A `.doze` name's address on a Mac (198.19.0.0/17) is translated by doze's network daemon, which answers only
connections made on the Mac. A container's TCP connection to the block is moved to the same listener as the router's
(a third rule in the `dns` chain), and the agent sends it to the helper at once with its address (request version
2: the address, then the port). The helper connects to it from the Mac, and to nothing outside the block. The block
is `doze_guest::zone` and `hostZoneNet` in the helper, tested equal to doze's (`doze_names::pool::VIRTUAL`). UDP
to the block: decision 0026, below.

With names on but the Mac not set up (`Shared`), a `.doze` name resolves to 127.0.0.1 on the Mac. The agent answers it
with the router instead, so the connection takes the loopback road above (decision 0025;
`doze_guest::zonedns`, applied in `linux/net/hostdns.rs` to each answer from the Mac, only for a container that has
the host listener).

### UDP to the Mac and to `.doze` names, and a container's UDP ports by name (decision 0026)

- **In the container's namespace:** UDP twins of the rules above move UDP to the router (its port 53 stays the DNS
  server's) and to 198.19.0.0/17 to a fourth socket, a UDP socket on 127.0.0.11. The kernel rewrites the destination,
  so the rule keeps it first in the connection's mark (`nft::Action::DnatKeeping`: the port and the address's last two
  octets, by core nf_tables expressions), and a filter chain copies that mark onto each datagram
  (`Action::MarkFromConnection`); the socket reads it with `SO_RCVMARK`. Not in the VM's namespace (`--network host`,
  `RUN` steps): the agent's own UDP to the router (DHCP) must not move.
- **In the agent** (`linux/net/hostloop_udp.rs`, the pure half `udproad.rs`): one thread per container waits on the
  socket; a session per container socket and destination has two threads and a vsock connection to the helper with
  request version 3 (`[3, 17, a, b, c, d, port]`, 0.0.0.0 for the Mac's loopback). Datagrams go with a two-byte length
  both ways. A session ends after 90 s quiet; 1,024 per container (the quietest goes) and 1,024 in the agent. An empty
  datagram from the helper is the Mac's port unreachable, sent on to the container as an ICMP port unreachable from a
  raw socket in its namespace, so its client fails at once. A helper that does not carry version 3 (an older one) has
  its sessions' datagrams dropped, said once.
- **In the helper** (`vmm/hostloopudp.swift`): a UDP socket connected to the zone address or 127.0.0.1 (::1 when that
  refuses), relaying; an `ECONNREFUSED` goes back as the empty datagram.
- **By name, from the Mac** (`engine/names/udp.rs`): each exposed or published `/udp` port is a UDP socket on the doze
  network's gateway, registered as `<port>/udp`, carried as a published UDP port is (`engine/udp.rs`).
- **Not covered:** source addresses (the container sees the address it sent to, the Mac's service the helper);
  multicast; Linux; one container socket sending to two destinations at once (the second waits for the first's
  conntrack entry to go); doze's network daemon must carry UDP (doze#340, #342) for anything in the block.

### `RUN` steps and `--network host` reach the Mac too (12 Dec)

Both had public DNS servers (BuildKit's fallback; the run plan's default), no name for the Mac, and none of the rules
above, so a `.doze` name did not resolve and only the Mac's bridge address answered. In the VM now:

- **The Mac's names are answered by every container's DNS server**: `host.docker.internal`,
  `gateway.docker.internal` and `host.containers.internal` are the router (A; no records for other types), when the
  server has the road to the Mac (`linux/net/dns/vm.rs`). A container's hosts file says the same; a `RUN` step's
  hosts file is BuildKit's, so it asks.
- **`RUN` steps** run in the builder's namespace, which has the host rules already. The builder's `buildkitd.toml`
  names the router as its resolver (`[dns]`, `build/kit/builder.rs`), and the router's port 53 is moved to the
  builder's DNS server like 127.0.0.11's: BuildKit drops a loopback resolver from a step's `resolv.conf`, not this
  one.
- **`--network host` containers** get the router as resolver and the Mac's names in their files
  (`engine/hostnet.rs`; a `--dns` or `--add-host` of their own wins). The first one to start has the agent start a
  DNS server in the VM's own namespace, with the same rules as a container's in a table of its own (`doze-host`):
  127.0.0.11:53 and the router's port 53 to the server, TCP to the router and to the zone to the host listener. The
  agent's own sockets in that namespace (the NAT road's connects, the server's forwards and TCP questions) carry the
  mark `0x646f7a65` (`SO_MARK`, `linux/net/marked.rs`), and the table's first rule lets marked packets pass, so the
  agent does not catch its own. It stays until the agent ends: nothing runs before the first such container.
- **Not covered:** UDP (as above); a Linux host (its host network is the host's, and its `RUN` steps keep public
  DNS, as under Docker Engine).
- **Checked by:** unit tests of the rules, the files and the answers; the root test
  `in_the_vms_namespace_the_agents_marked_connection_to_the_mac_is_not_moved`; `buildkit/real-check.sh` check 8c
  on a Mac.

### Published ports on macOS

The daemon listens on the Mac for each binding. Each connection takes one of two roads (`engine/ports.rs`; the NAT
road's budget in `engine/ports/budget.rs`):

- **NAT**: the daemon connects over TCP to the VM's address, where the agent's DNAT publishes the port, and copies
  with reads up to 4 MiB. It is the fastest for bulk. Each connection is a state in the Mac's packet filter, which
  holds about 10,000 for the whole Mac ([HISTORY, "1 Dec, 04:05-05:35"](notes/HISTORY.md)). So NAT is used only for
  a connection the container has alone, within a token bucket of 512 at once then 32 a second, paused 10 s after
  two NAT connections in a row got no answer.
- **Dial port**: everything else goes as a published-port session on a pooled connection, with the client's bytes
  already there sent in the same write as the `PortDial` line.

A connection to a sleeping container wakes it (and the VM). A
connection to a container on its way to ready is held ("Ready", below); a browser-shaped `GET` that waits more than 1 s gets a 503 page with `Refresh: 1`. UDP bindings use the
agent's `dial` op with `"protocol":"udp"` and length-framed datagrams, one session per client address, ended after
60 s without traffic. A datagram that wakes a sleeping container is held in the agent until the container's process has
a socket bound to the port (its namespace's `/proc/<pid>/net/udp`, for what is left of the container's time to become ready; decision 0019), and each published UDP
socket has a send buffer for the largest datagram (macOS sends nothing over 9,216 bytes by default). Each `::` binding is an IPv6-only socket of its own. Ports under 1024 are bound on the
wildcard address (macOS allows that without root) and other addresses are refused.

### Names for every container (decision 0023)

Where names are on (macOS, a doze home), every container but a doze stack's and one labelled `dev.doze.names=off` is
`<name>.containers.doze` (`engine/names.rs`, its rule in `names/rule.rs`; Compose: `svc.project.containers.doze`),
claimed in doze's registry at each start of its ports (`open_ports`) and given up with them.

| What | How | Where |
|---|---|---|
| Its own ports by name | Each exposed or published TCP port: a listener on the doze network's gateway address, which the network daemon translates `<name>:<port>` to; carried by the dial port (no NAT: nothing is published), waking it as a published port does. The policy's `named` lets the dial port reach the container on any port | `names/web.rs`, `ports.rs`, `net.rs` |
| Ports found listening by name | Each port the agent finds the container listening on (`listening`: a second, 5 and 15 s after a start, then with the `stats` the engine asks anyway, at most every 10 s) that the name does not answer on: one more listener, as an exposed port's, and one more port in `names[].ports`; only where the name is translated; added during a run, closed with the others (0023, amended 12 Dec) | `listening.rs`, `names/learned.rs` |
| Published ports by name | Translated to the engine's listener for them, as before | `names.rs` |
| `http://<name>` | The front door's route: one more listener; its first connection wakes the container and finds the web port (the agent's `listening`, then `doze_guest::webprobe`: a TLS hello, then a `GET`), kept until the container starts again. Only TLS found: the route becomes `https+insecure://…` and that first request is answered with a page that loads again. Nothing found: a 502 that says which ports listen and names the label | `names/web.rs` |
| Label names | `dev.doze.domains` by doze-names' rule (under `containers.doze` or the container's own name), not under another container's; each at the own name's address, routed to the web port or its `@port`. Refusals in the log and in `names[].refused` | `names.rs` |
| The index | `containers.doze`, exact, held while any container is named | `names.rs` |
| Pre-wake | A lookup of the name pokes the engine's socket (`dns` hello) | `names.rs` |

### Published ports on a Linux host

IPv4 ports are translated by the kernel in a table of our own (`ip doze_containers_ports`: DNAT by
`fib daddr type local` or the published address, in prerouting and output; `route_localnet` on our bridges only).
The daemon still listens on every port and carries what the table does not take (IPv6, containers with a sleep
rule, kernels without `nft_fib_ipv4`) by connecting to the container's address; the agent's `dial` op is used for
a container just woken and for UDP. Where another program's `FORWARD` policy drops, three rules go in Docker's
`DOCKER-USER` chain (or `FORWARD`) for our bridges only.

## Sleep, wake and memory

The VM is in one of: asleep, waking, awake, stopping, failed. Containers hold it awake.

**A wake** spawns the helper, starts the VM, waits for the agent's `ready`, sets the clock (only when the Mac's
wall clock moved away from its monotonic clock, or 10 minutes after the last setting), reconciles with the agent's
`list`, uses the kept DHCP lease, makes the bridge and sends the firewall, then prepares and starts the container.
A wake begins early, at `create`, on its own thread. Each wake is an event with its cause and stage times, and the
last twenty wakes calibrate what `engine.status` says (`wakes_in_ms`). Nothing on a wake path retries by itself,
with one exception: a connection to a published port of a container that has just started waits for the program to
listen. The agent tries the connect again after 2 ms, then 4, 8, up to 100 ms between tries, for what is left of the
container's time to become ready (`doze-guest/src/linux/net/dialwait.rs`).

**Ready** (`engine/ready.rs`, decision 0027). A run is `starting` until its probe passes, then `ready`; or
`not-ready` once its bound has gone by, with why. The engine owns that fact: `ContainerView.ready` says it, a
`container` event tells each change, and `container.ready` waits for it. The probe is what the label `dev.doze.ready`
names, else one of its published TCP ports listening inside the container:

| `dev.doze.ready` | Passes when |
|---|---|
| absent | one TCP port it publishes listens, not on its loopback alone (the agent's `listeners`). None published: once it runs |
| `port` | every TCP port it publishes listens |
| `health` | its health check's command exits 0, run at the probe's own pace. Never without being asked for, whoever owns the container |
| `exec:COMMAND` | the command, run in the container, exits 0 (10 s at most for each) |
| `http:[PORT]/PATH` | a `GET` made inside the VM answers 2xx or 3xx |
| `log:TEXT` | a line of this run's output has the text |

A client may say both with `container.ready` as well, over the labels: kept in the container's record, for a container
that never ran, and for a run under way, which is then judged again. doze's stack daemon does, because labels are part of
what a container is made from and a block's `ready` is not: an edit of it must not make the container again.

The bound is `dev.doze.ready-within` (`90s`, or milliseconds), else 120 s. A probe is made at the start, then after a
pause that doubles (10 ms to 250 ms for a look, 100 ms to 1 s for one that runs something) up to the bound; none is
made once the run is ready or over. A late container goes on: nothing stops it for being late. It is looked at again
every 30 s, and when somebody connects (whose connection is tried once), and becomes ready when a look passes.
Past the bound the container's own log has a line saying what was missing.

A connection waits for its own port to listen; of a container that names a probe, for that probe first. It is closed at
the bound with an end, not a reset, and a second after the container's process ends if that is sooner. On a Linux host
the kernel is given each published port once that port is heard to listen (a UDP one, once the container is no longer
starting) and a named probe is no longer waited for; until then the engine's relay holds its connections.
A container that is starting is in use: its sleep rule and its neighbours' wait for it. So is a late one for the first
hour of its run, and after that for as long as it is at work: a first start may be loading a database's data, and
stopped half way it would come up the next time with a part of them. At work is 0.5 % of one CPU or more since the last
look, or 32 KB/s or more written to the disk, by what the agent reads of its cgroup for `stats` (`cpu.stat`, `io.stat`);
the time a probe's or a health check's command runs in it is left out. Writes reach the disk in bursts, so what one look
finds counts for the time after it too, two minutes at most. Where the guest does not count what is written, the CPU
time decides alone. The figures are asked for with the look every 30 s, and once more when the sleep rule is about to have the container. Once a
late container has had its hour and does nothing, its idle time begins, and the looks go on until it sleeps (one that
nothing puts to sleep is looked at no more). The rule is `Readiness::looked` in `doze-containers-policy`, and nowhere
else: `ready.setting_up` in the view says its outcome, which doze's stack daemon follows for the containers it puts to
sleep itself, and `ready.why` says when a container is kept awake for its work. A daemon that takes a running container
over probes it again.

**When the VM sleeps:**

| Rule | Default |
|---|---|
| Warm window: an idle VM stays up this long after its last container | 30 min (`--warm-secs`, until `engine.warm` keeps another) |
| A heavy idle VM sleeps: one that holds more than a fresh VM plus 128 MB | after 60 s (`--sleep-heavy-secs N\|never`) |
| macOS memory pressure | warn shortens the window to a quarter; critical sleeps now |
| `engine.stop` | the VM; refused while containers run unless `force`, which stops every container first, marked stopped by the user; one that is going to sleep is waited for, and stays asleep |

**A start in flight holds the VM.** A start takes its hold before it takes the agent and keeps it until its process
runs (the hold is then the process's) or the start has failed. Every decision to stop the VM (the window's tick,
memory pressure, the heavy sleep, `engine.stop`) is made under the wake's lock and takes the agent from the engine
in the same step (`Engine::settle_vm`, `engine/vm/sleep.rs`): a start that came first keeps the VM up, and one that
comes after waits for the stop and boots another. Neither is a retry.

**So does every other request that uses the agent of a VM nothing else keeps up** (`engine/vm/hold.rs`): the files
of a container that is not running (`docker cp` both ways, `export`, `diff`, `commit`; an archive's stream carries
the hold until it is dropped), `volume rm`, and `rm` of a stopped container, which holds a VM that is awake and
never wakes one. The hold is a value, let go when it is dropped. Uses left without one are those whose loss costs
nothing: reads for a display (`stats`, `df`), the reclaim and the balloon, file events, and the network and
bind-share clean-up after an exit, all of which a stop of the VM resets anyway.

**Only `settle_vm` carries out a stop.** A container's exit, an exec's end and the end of a wake tell the policy
without asking it to decide (`Vm::let_go`, `Vm::came_up`), and the tick set right after decides under the wake's
lock; with no warm window (`--warm-secs 0`, or memory pressure at "critical") that tick is due at once. A VM that
dies is stopped to the policy (`Vm::died`) and the execs that ran in it let go of it. With no warm window
`create` does not start a wake early: nothing would hold the VM it boots.

**Sleep is a shutdown.** The agent ends, the VM stops, and the next start is a cold boot. The VM is not saved to
disk: a restored VM holds the guest's whole memory (see decision 0009).

**Memory back to macOS.** Virtualization.framework frees a ballooned page only once macOS has compressed or swapped
it. The engine inflates the balloon to its floor 10 s after the last container (`--reclaim-idle-secs`), then
looks every 30 s and does it again once macOS has compressed at least 32 MB of the VM. Under load it looks every
30 s and takes the VM down to what the containers use plus 256 MB. Never during a start, never more than once a
minute, and the balloon lets go at once when the guest reports memory pressure (`engine/reclaim.rs`). On a Mac
with free memory nothing is compressed and nothing comes back: sleeping is what returns memory, which is why a
heavy VM sleeps after 60 s ([memory/REPORT.md](../../spikes/e0-containers/engine/memory/REPORT.md), "1 Dec").

**A run that is taken over** (the daemon was killed or replaced while the VM lived) is watched as after a start: its
readiness, health check, sleep rule and samples begin again (`Engine::watch_taken`). They begin once the engine holds its
agent, at the end of the take-over: the first probe is due at once, and one made before that sets no other.

**The end of a run never touches the next one** (`engine/exits.rs`). An exit is taken in two holds of the engine's lock,
with a wait for the last output between them: in the second its ticket is compared with the record's again, for the VM may
have gone and the container been started since. Its addresses and ports are let go after the record is written, by the
container's id, so a start waits for that before it joins the network (`has_left`). The agent takes the interfaces of an ended
container off their bridges itself (`Net::ended`): left to go with the network namespace, they stayed for as long as a
socket in it did, and answered for an address the next container had by then.

**A container is ended in one way**, whoever asks: a stop, a restart, the engine's stop, a sleep by its rule or by a
client (`engine/ending.rs`). It is thawed if it is frozen, gets its own stop signal (`StopSignal` of the request, else of
the image, else SIGTERM), and is killed after its own time (`StopTimeout`, else 10 s; a stop may name another). A signal that finds its process gone
is no failure: its end is waited for as if it had been asked. A signal that surely will not be heard is not waited for by a sleep: the
kernel throws away one sent to the first process of a container that has no handler for it (`bun server.ts`, `node`,
`python`, `sh -c`), and the sleep then kills it there and then. It would have been killed ten seconds
later having heard nothing, and whoever used it meanwhile waited those seconds out, for the wake waits for the end. A stop,
a restart and the engine's stop give the whole time, as Docker does, and so does a sleep with any doubt:

- before the signal is sent the engine asks the agent, up to 150 ms long, with `signal` below zero (`-15`: would SIGTERM reach
  it? nothing is sent). Each is a request of its own that reads a few files, so nobody waits for the agent. Three looks in a
  row must be sure. An agent that does not know the question refuses it, and that is a doubt;
- a handler may be installed between the last look and the signal, so it is asked the same way again once it is sent;
- a look (`doze-guest`, `procinfo::reach`) is sure if the first thread neither handles nor blocks the signal, every thread
  waits in a system call that is not `sigwait` (`/proc/PID/task/*/syscall`), and the first thread did not run meanwhile. The
  status alone is not enough: a thread in `sigwait` reads as if it did not block what it waits for. That is how the init of
  `docker run --init` and `tini` (the valkey image's) wait, with a database behind them perhaps;
- a program that is always running is never sure to be deaf, and is given its time.

With `docker run --init` (Compose: `init: true`) a program without a handler does get the signal, and ends by it at once. Postgres
is why it matters: its image asks for SIGINT, and at SIGTERM it waits for its clients until it is killed, and recovers from
the crash at its next start. The agent is told the rule with each `start`, for the end that is its own to make: a VM that
is shut down with containers running, because the Mac shuts down and ends the helper (SIGTERM), or because this daemon
cannot reach the agent of a VM it is to stop. The helper then gives the guest 10 s: 8 for the containers to end as asked,
2 to kill the rest, unmount and power off. It ends the daemon's control connection first, if there is one: the agent
serves one at a time, and the daemon may end after it. (24 Dec 2026, each with a client connected: Postgres 16 and 18
slept in 0.02 s where SIGTERM took 10 s, a kill and a recovery; MariaDB 0.06 s, MongoDB 0.03 s; the VM with Postgres in
it ended in 0.2 s, whichever of the daemon and the helper ended first, and nothing recovered.) Killed at once, on purpose: a running container that is removed by force, a
build step that is cancelled, and a container the agent holds and the engine has no record of.

**Per-container sleep** is asked for with the label `dev.doze.sleep=<seconds>` (`Sleep::After` on the control
protocol); the default never sleeps. A sleeping container is frozen, then stopped; Docker clients see it `running`
with `dev.doze.state=sleeping`. **The frozen stretch** lasts the idle time again, 30 s at most: its processes are
stopped in place and it still holds its memory. Control clients read it as `dozing` (`container.list`,
`inspect`, and a `container` event on entering and on leaving); Docker clients see `running`, with no label for
it. Any use thaws it at once, before the use is served, and that is not a wake: nothing is counted and no `wake`
is said. A use that comes while the agent is freezing it takes the freeze back: a connection is counted, and any other use
(a neighbour's, an exec) has told the policy, which then no longer reads frozen (`freeze_idle`). `stop` thaws it before the stop signal. A container the user paused reads `running`, as before. `exec`, `start`, `attach` or a connection to its published port wakes it. It does
not sleep under a carried connection, a running exec or an attached client that can type into it (one that only watches
its output, as `docker compose up` does, is no use), nor before it is ready or late (`in_use`, the one rule). Restart policy `always` starts with the VM, not with the
daemon.

**Containers that share a network of their own sleep and wake together** (`engine/peers.rs`). A sleeper's process
has ended, so it is on no network: no neighbour can resolve its name, and nothing a neighbour does can wake it. So
for the running containers joined by user-defined networks (`docker network create`, a Compose project's), directly
or through others: none is put to sleep while another is in use, is still within its own idle time or never sleeps;
and a use of one (any wake trigger, a start, a restart, a `network connect`) wakes the sleepers among the others, thaws
the frozen and starts every idle clock again.

- **The order** (`peers/order.rs`): the sleepers are woken first, each waited for until it is back, and then the used
  container. Among them what a container depends on by Compose's label comes before it, else the older first. Only those
  whose labels say that they depend on the used one, directly or through others, come after it, on a thread of their own, for
  the use does not need them. An API that asks its database once as it starts ended with 1 whenever the use was of the
  database, for the API was woken before it. Without labels it still is: age is a guess, and a neighbour that is not up
  when the use is served is worse. That thread wakes nothing more once the used container has stopped or started again.
- **The engine's stop** (`rouse::Came`, `Inner::stops`): a use that came before it wakes nothing after it, neither a
  neighbour nor its own container, and is refused ("the engine was asked to stop meanwhile"); a connection that asks twice
  is one use. The VM would boot again a moment after it was stopped. The stop waits for the wakes and starts
  under way (starts for 20 s at most) and stops what they brought up. A container whose process is still ending for its
  sleep it leaves to the end, so that its time and that of the others run beside each other.
- **Back** (`peers/back.rs`), for at most 10 s in all, the log naming what was missing then: it listens where it did before
  its sleep, the readiness probe it names has passed, and its health check passes if it was passing before. The check is
  run at once and again every 20 ms, not at its own interval. It is what knows that Postgres listens before it answers
  ("the database system is starting up"); a database without a check is taken at its port's word. A check not made yet
  before the sleep gets 1 s, and one that was failing is not asked. 1 s is also all for the check of a
  neighbour that nobody is known to need: neither the used container nor another that is woken before it does so by its
  labels, directly or through others. An API's check may ask the very database that is being used, and cannot pass before
  the use is served. Where only some containers have labels, a use may so wait 10 s for a neighbour that another one
  needs: that other one is then there when the use is served. A port in Linux's range for "any port" that the
  container neither exposes nor publishes may be another number in each run (a worker's, a debugger's), so it gets 1 s
  after the others. What a container was is noted as it is put to sleep (`Runtime::returning`) and kept until somebody has
  waited for that run, so a second use does not run ahead of the first; the used container is seen back too, once its use is
  served. A daemon that starts while it sleeps does not know it: the ports it declares (one of them) and its health check
  stand in, for 1 s each. The container's own health check, due while the same command runs for a wake, is put off by 1 s.
- **Until all that is done none of the group freezes or sleeps** (`peers::Kept`, counted in `Runtime::wanted`), however
  short its idle time: what was woken first is up when what needs it runs.
- A program that hears its stop signal and takes long over it is waited for by a use that comes meanwhile, up to its stop
  time.

The default bridge (no names), a stack's containers and the builder are left out, and the
engine's own commands (a health probe, `docker top`) keep and wake no one. The cost: one neighbour with no rule, or
whose health check never lets it rest, keeps the rest of its network up.

**Sleep when a client says** (`container.sleep`, `Engine::sleep_now`): a running container is put to sleep at once,
whatever its rule, exactly as the rule would put it (no frozen stretch first). doze's stack daemon makes its
containers with `never` and sleeps them this way when its own sleep chain decides, so a stack's container reads
`asleep`, not `exited`, and its next `start` wakes it. `unchanged` if it is asleep already, `conflict` if it does
not run. A client that asks because the container has been idle says `if_unused`: it is then refused with `in-use`,
and what uses it, by the same rule the engine's own sleep goes by. The end of a command run in a container says which
container it was a use of (`exec-exited`), so that such a client knows when to count its idle time again.

**A sleeper is not removed unasked** (`engine/remove.rs`). `rm` without force refuses it with a conflict, as it does a
running container: it reads `running` to Docker's clients, and its next connection would wake it.

**A sleeper's wake, as clients are told it** (`engine/rouse.rs`). What a use does depends on the phase alone:
asleep, it is woken; waking, the use waits for the wake under way (one wake, counted once); dozing, it is thawed
at once; running, its idle clock starts again; never started or exited, nothing is woken and the caller's own rule applies. From the moment
the wake begins until its process runs the container reads `waking` in `container.list`, `container.inspect` and
a `container` event (Docker clients see `running` throughout); if the wake fails it reads `asleep` again, with
another event, and nothing tries again. A wake that works is a `wake` event of its own, after the VM's if the VM
slept too: its cause is one of `published port 5432`, `published port 5353/udp` (the port on this machine),
`exec` (a command run inside it, with no terminal: a script, a health check), `exec tty` (an exec with a terminal
attached: a shell a person opened), `start`, `attach`. The VM's `wake` then has the same cause with
` of <id, 12 digits>` after it.

**The whole wait, then its parts** (`engine/rouse/parts.rs`). A container's wake takes `took_ms` from the use
arriving (before its neighbours are woken and its lock is waited for) to its process running: the wait the caller had. Its stages say where
that went: `engine`, the VM's wake, only when the VM slept too, followed by the VM's own stages; then
`container`, the rest, followed by the start's own stages. The two parts always add up to `took_ms`. When the VM
was woken for this use the engine's part is the figure of the VM's own `wake` event, to the millisecond; when the
VM was already waking it is what this caller waited for it (the VM's own stages, which began earlier, are left
out); when the VM was awake there is no `engine` stage. After such a wake the engine's last wake is this same
wait (the container's cause with ` of <id>`, the same time and stages), so `engine.status` and the container say
one figure for one event; `wakes_in_ms` stays the VM's alone. A wake's timing reads the engine's clock
(`engine/clock.rs`), which a test replaces.

**The last wake is kept**, one for the VM (`calibration.json`) and one per container (its record), with the
cause, the time, the stages and when: across daemons, for a client that connects after the event. They are
sent as `EngineView.last_wake` and `ContainerView.last_wake` (`engine.status`, `container.list`, `inspect`), and a
`wake` event names the container it is the wake of (none for the VM's).

## Settings a person changes

One file, `DATA/state/settings.json`, and one struct (`settings.rs`): the warm window (`engine.warm`) and everything
`engine.configure` takes. The engine reads it once when it opens and writes it whole, durably, at each change; a
change touches its own fields and keeps the others (one change at a time, under one lock, which is held until the
helper's next size and the way out to registries have been told it: what is in force is what was kept last). A
file with the warm window alone (an older engine's) reads as it is, and fields this engine does not know are
written back. The file is its owner's alone (mode 0600: it is staged in a file made so and renamed, and one an
earlier engine left open is closed when it is read), for the proxy's password. A file that does not read is not
just written over: each field is read on its own, one that is not what it should be (a wrong type, a proxy mode
this engine does not know) is left unset and the rest stand, and whenever anything was passed over the file as it
was is kept beside it as `settings.json.unreadable` and the log names the fields (never a value). A setting
that is absent means the daemon's flag, or the engine's own choice, is in force: a kept setting wins over
`--memory`, `--cpus` and `--warm-secs`, which are the defaults until one is set.

`engine.settings` answers every setting as kept and as in force (`SettingsView`); `engine.configure` changes the
fields that are there and answers the same. Both are answered from stored state: neither wakes the VM, and
`engine.configure` stops nothing. A change is checked whole first and refused whole (`invalid`, one sentence saying
which setting and the range it may have). No event follows a change: no view a client is sent shows one.

| Setting | Checked | In force |
|---|---|---|
| `memory_mb`, `cpus` (macOS) | memory from 2048 MiB (what the VM's kernel starts with) to the Mac's memory, in whole 128 MiB blocks; CPUs from 1 to the Mac's cores; 0 takes the setting back | at the VM's next start. The helper is told the size to start with (`Vmm::set_size`) and notes what each VM got in `RUN/vm-size.json`, so a daemon that takes a VM over knows it. A VM that is up keeps its size: the view says `restart`, and `memory_now_mb`/`cpus_now` say what it has (absent when no VM is up: the last one's size is not said). What reads "the containers' memory" (the out-of-memory notice, the balloon, Docker's `info` and `stats`) reads the running VM's size |
| the same on a Linux host | refused: there is no VM (`sized` is false). 0 (taking a setting back) is accepted and keeps nothing | never |
| `proxy` | each address is `http://[user[:password]@]host[:port]` (or `https://`); `manual` needs one; at most 256 `no_proxy` entries | for the next request to a registry (below) |
| `mirrors` | `http(s)://host[:port]` and nothing after it; at most 16 | for the next pull of an image of Docker Hub |
| `insecure` | `host[:port]`; at most 256 | for the next request to that registry |
| `address_pool` | an IPv4 range from /8 to /20 (at least sixteen networks of /24) inside 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10 or 198.18.0.0/15, and not in 198.19.0.0/16 (doze's names); empty takes it back | for the next `docker network create` without a subnet of its own. Networks that exist keep theirs |

**The proxy** (`proxy.rs`). `system` (the default) is the daemon's own `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`
(either case) when they name a proxy, else on macOS the web and secure web proxies of System Settings as
`scutil --proxy` prints them (the outer dictionary's own keys: the per-interface ones under `__SCOPED__` are not
read), with its bypass list and "exclude simple hostnames"; asked again for each download and kept for 5 s.
`scutil` is given 2 s and is run with no lock held: while one request asks, the others use what it said last, and
when it does not answer, what it said last stands. `manual` is the setting's addresses (https goes through http's when it has none of its own); `off` is
none, whatever the environment says. The setting's `no_proxy` is added in every mode: a name (itself and every
host under it, with or without a leading dot, as Go and curl read it; a trailing dot says nothing), `*`, an
address (itself alone), or a range (`10.0.0.0/8`); this machine's own names are always direct. The wire (`transport.rs`, `transport/route.rs`) asks the settings before each request
(`proxy::Outward`) and keeps one `ureq` agent per route while a session is open. Requests go through the proxy by
`CONNECT`, HTTPS and plain HTTP alike, with a login in the address sent as Basic `Proxy-Authorization`.

- A password is kept in `settings.json` as given (mode 0600) and sent to the proxy. A refusal never says back an
  address with a login in it (a proxy's, a mirror's or a registry's), and an error of the HTTP client's is cleared
  of the password as written and as sent (percent-decoded). It is in no view, log line, error or event: everything that shows an address shows
  `http://user:***@host:port` (`proxy::Address::shown`), `SettingsView::proxy` included. A view given back to
  `engine.configure` with `***` keeps the kept password when the proxy and the user are the same, and is refused
  otherwise.
- `containers: true` gives each **new** container `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY` and the lower-case three,
  each unless the request or its image sets it. They hold the password (the container's programs must log in too),
  so `docker inspect` of such a container shows it, as with Docker's own `proxies` setting. A proxy on the Mac's
  loopback is written as `host.docker.internal` (decision 0022 carries it there); on a Linux host it is left as it
  is, and a container does not reach it.
- The BuildKit builder is given the same variables whenever a proxy is in force, at each start of it, whether or not
  containers are.
- **Not done:** a proxy auto-configuration file (PAC) is not read; SOCKS proxies are refused; a port on a
  `no_proxy` entry is not compared; a proxy that only takes `CONNECT` to port 443 refuses a plain-HTTP registry or
  mirror behind it.

**Mirrors** (`engine/images/mirrors.rs`), as Docker's `registry-mirrors`: a pull of an image of Docker Hub asks
each mirror in order for the manifest, pulls from the first that has it, and passes over one that is down, answers
an error, or fails part-way (what it gave whole stays in the store). Docker Hub is last, and its error is the
pull's. A pull this machine stopped (the disk, a layer's conversion) is not asked of the next mirror or of Docker
Hub: it fails there. A mirror is asked without the login the client sent for Docker Hub. Pushes, logins and
`docker manifest inspect` never ask a mirror.

**Insecure registries**, as Docker's `insecure-registries`: a registry listed (`host:port`, or `host` for every
port) is asked over HTTPS without checking its certificate, and when it does not speak TLS, over plain HTTP at the
same place. Plain HTTP is tried only when the TLS connection was not made (refused, or the hello was answered with
what is no TLS: the request never left), or, for a `GET` or `HEAD` alone, when the connection was closed before
any answer; never after a timeout or once an answer began, and a request with a body is never sent twice on a
guess. A registry is remembered as plain (while the daemon runs) once it has answered over plain HTTP as a registry
does: a success, or the 401 that asks for a login. This machine's own names (`localhost`, `127.0.0.1`, `::1`)
are plain HTTP as before, listed or not. Docker's `info` says both lists (`RegistryConfig`) and the proxy without
its password.

**The address range** (`settings/pool.rs`). The engine's own: Docker's pools in the VM (172.17.0.0/16 to
172.31.0.0/16, then 192.168.0.0/16 in /20s; `address_pool_default` says 172.16.0.0/12), and 10.208.0.0/12 then
10.224.0.0/12 on a Linux host. A kept range is cut into /16 networks when it is a /8, /20 from a /12, and /24 from
a /16 to a /20 (the smallest taken: sixteen networks). `SettingsView::overlaps` names the machine's own ranges (its routing table: `netstat -rn` on
macOS, `/proc/net/route` on Linux, without the default route, host routes, loopback, link-local and the engine's own
bridges) that overlap the range new networks come from or the subnet of a network that exists; looked up when the
view is made, and empty when the table cannot be read. `--doctor` has the same as a warning (`address range`),
for the range alone.

## Crash safety

| What | How |
|---|---|
| A container's record | Two files: `containers/<id>.json`, written with a full flush (F_FULLFSYNC), and `<id>.run`, the unflushed moves (start, exit). The flushed record is never replaced without a flush. A `--rm` container's record stays in memory |
| Other state | `images.json`, `volumes.json`, `net.json` (flushed), `net.run`, `garbage.json`, `diffids.json`; `volumes.run` (not flushed: when each volume was last used) |
| The event log | Keeps a container event's id, not its state. Sequence numbers are promised to disk 4,096 at a time, so none repeats after a power cut |
| Blobs and layers | A blob is staged in its final directory and renamed. A conversion is staged under a `.convert-` name that the engine clears at start |
| Leftovers | A container removed while no agent runs is kept in `garbage.json` with its anonymous volumes and released at the next wake; `rm` of a container the agent does not hold still asks the agent to release it. A new agent on a host releases writable layers no record owns, and removes the engine's bridges (`dzc0`, `dz-*`) that have no port: one a killed agent or a wiped data directory left would keep its route, and a new network could be given its subnet and have no way out (`doze-guest/src/bridges.rs`) |
| A daemon that died | The next daemon finds the helper (or the host agent) by its lock and takes the VM and its containers over; requests wait until that has ended |

Checked by power cuts on the simulated disk after every operation of the state and the blob store, a soak of
29,384 runs with 30 daemon kills ([HISTORY, "Pass 2"](notes/HISTORY.md)), SIGKILL of the VM's process during
fsynced volume writes (8 of 8 rounds), and on Linux 6.8, 20 kills of the daemon and of the agent per operation
and 5 power cuts of the VM ([HISTORY, "Linux host, second session"](notes/HISTORY.md)).

## What needs the person

The engine says, as a `needs-you` event, the conditions it knows of itself (`engine/needs.rs`). Each has a stable
kind and a subject, is said once when it begins, said again when what there is to say changes, taken back when it
ends, and kept in memory (64 at most, the oldest taken back) for a client that connects later (`Engine::needs`).
None of them makes the engine try anything again (decision 0014).

| Kind | Subject | Begins | Ends |
|---|---|---|---|
| `container-keeps-exiting` | the container's id | 3 exits with a code other than 0 within 60 s, not counting a stop the user asked for, a sleep, or a VM that went away (`doze_containers_policy::Exits`) | it exits with 0, is stopped by the user, goes 60 s without failing, or is removed |
| `port-taken` | the container's id | a start could not have a published port: another container of this engine publishes it, or the bind failed with "address in use" | a start of it binds its ports, or it is removed |
| `pull-failed` | the reference | a pull failed at the registry or on the disk (not a reference that is not one) | a pull of the same reference works |
| `wake-failed` | empty (the engine) | a wake of the VM failed; the sentence names the step (`boot`, `agent`, `mounts`) and the problem | a wake works |

A port's holder is named where it can be: another container of this engine by name; else the process the system
names to an unprivileged caller, asked with `lsof -nP -b -w -iTCP:<port> -sTCP:LISTEN -Fpc` and, where there is no
`lsof`, `ss -H -ltnp sport = :<port>` (each given 2 s, run only after a bind has failed); else "another program".
On macOS an unprivileged `lsof` sees the user's own processes only. A pull a registry refused is told in the
refusal's own words, with which it was as the `refusal` detail: `wants-login` (no login was sent; the hint is
`docker login <registry>`), `wrong-login`, `no-access` (a registry answers the same for a repository it does not
have), `rate-limited` (with `retry_after_secs` when the registry gave a `Retry-After` in seconds; nothing is
tried again), `login-unusable`. A notice never holds anything of the login.

On the control protocol a `needs-you` event carries the sentence and its hint, the kind, the subject, when the
condition began and the facts; one with `cleared` says the condition has ended and carries the sentence it takes
back. `EngineView.needs_you` is what stands now, oldest first, for a client that connects after the events. Docker's
event stream carries all of it (a `daemon` event, action `needs-you`, attributes `kind`, `subject`, `state`
`raised` or `cleared`, `message` and the facts).

## The asset build

One command builds every asset, from pinned inputs, into a directory of its own:

```sh
cargo xtask containers-assets [--out DIR] [--force] [--only kernel,agent,helper] [--linux [aarch64,x86_64]] [-j N]
```

| Asset | From | How |
|---|---|---|
| `Image` | Linux 6.18.58 from kernel.org, its sha256 checked | `allnoconfig` plus `assets/kernel/{mini,run,boundary,engine}.config`, arm64, with `assets/kernel/arm64.Kconfig` appended to `arch/arm64/Kconfig` first (the memory `probe` option, decision 0020), in a Debian 12 container pinned by digest on the local Docker engine (whatever `docker` context is current). The resulting `.config` must equal `assets/kernel/config.lock` option for option (toolchain lines aside). Cached in `target/containers-assets/kernel-<key>`, keyed by every input: about 3 minutes on this Mac (4 CPUs of Colima's VM) the first time |
| `initramfs.cpio` | `doze-guest` for `aarch64-unknown-linux-musl` | static, `opt-level = "z"`, fat LTO, `panic = "abort"`, stripped, linked by `rust-lld`; a `newc` archive with it as `/init` and `/dev/console`, written by the xtask |
| `doze-vmm` (macOS) | `vmm/vmm.swift` | `swiftc -O`, signed with `vmm/ent.plist` (`com.apple.security.virtualization`), ad hoc unless `DOZE_SIGN_ID` |
| `doze-containers-linux-<arch>.tar.gz` (`--linux`) | `doze-containerd`, `dzc-test`, `doze-guest` for musl | static, `rust-lld`, ring's C by `clang` freestanding; with `assets/linux/` (install, uninstall, systemd units) and a manifest |
| `manifest.json` | | the engine's version, the source commit and whether the tree was clean, the guest protocol, the kernel's inputs, each file's size and sha256 |

The set is written to `DIR.partial` and renamed when whole; an existing `DIR` is refused without `--force`. The default
`DIR` is `target/containers-assets/<version>-<commit>[-dirty]`, and `spikes/e0-containers/engine/env.sh` takes the
newest. At start the daemon reads the manifest (`src/assets.rs`): it **refuses** a set of another guest protocol, a
set that does not name a file it needs, and a needed file whose size is not the manifest's (a file copied over the
set); it **warns** of a set with no manifest and of a set built for another engine version. It does not hash the
files at start (12 MB on every start after idle); the sizes catch a file put in another's place.

## Measured against Kiri

From the final head-to-heads, n = 10: macOS [final-1201](../../spikes/e0-containers/h2h/results/final-1201/REPORT.md)
(Apple M5 Max, macOS 27.0, both guests 4 CPUs and 2 GiB), Linux 7.0
[linux-7.0-final](../../spikes/e0-containers/h2h/results/linux-7.0-final/REPORT.md), Linux 6.8
[linux-6.8](../../spikes/e0-containers/h2h/results/linux-6.8/REPORT.md); summarised in STATUS.md, "Against Kiri, by
factor". Doze against Kiri 0.2.2; factor = Doze / Kiri where lower is better.

| Row | macOS | Linux 7.0 | Linux 6.8 |
|---|---|---|---|
| warm `docker run --rm alpine true` | 16 vs 48 ms (0.33) | 20 vs 17 ms (~1.2, noise) | engine part 0.39 |
| start after long idle (300 s on macOS) | 39 vs 439 ms (0.09) | 0.68 | ~1 |
| cold start | 218 vs 291 ms (0.75) | 76 vs 122 ms (0.62) | 55 vs 149 ms (0.37) |
| idle memory, engine up | 105 vs 128 MB (0.82) | 8 vs 5 MB (1.6) | 8 vs 5 MB (1.6) |
| idle CPU | 0.5 | 0.42 | 0.15 |
| memory 2 min after a heavy workload | 6.5 vs 1,609 MB (~0.004) | ~1 | ~1 |
| disk used, images of the run | 2.0 vs 26.2 GB (0.08) | 0.88 | 1.58 vs 1.08 GB (1.46) |
| published port, requests/s | 9,785 vs 9,140 (0.93) | 54k vs 14.5k, 8 processes (0.27) | 63k vs 17.7k, 8 processes (0.28) |
| soak, battery, differential | equal or better | equal or better | equal or better |

On Linux the head-to-head's verdicts against Kiri were 15 worse, 13 better, 40 equal on 7.0 and 13 worse, 14
better, 38 equal on 6.8; against dockerd, 3 rows worse on 7.0 and 1 on 6.8. The rows behind Kiri and their causes are in
STATUS.md and [HISTORY, "Linux host, fourth session"](notes/HISTORY.md). On macOS the rows behind Kiri are after
30 s idle (38.3 vs 32.9 ms), the VM's footprint after a heavy workload until the heavy sleep (1,801 vs 1,609 MB),
the container layer's small-file rows (50.4 vs 44.8 ms for a walk of 20,000 files), the pull (15.8 vs 13.6 s) and
one more process (3 vs 2).

## Known workarounds

Each is kept on purpose and scoped; the cause is outside our code unless said.

| Workaround | Why | Where |
|---|---|---|
| A listener's thread waits in `poll` for its socket and for a pipe, and a close writes to the pipe | Nothing of the network or the socket ends an `accept` on both systems: macOS refuses to shut down a listening socket, and a connection of our own may reach another program on 127.0.0.1 or, on a Linux host, the container. One descriptor more for each listener | `engine/closing.rs`; [HISTORY, "26 Dec"](notes/HISTORY.md) |
| A port this engine let go of less than 5 s ago is tried again for up to 1 s when "in use" | macOS lets go of a closed listener's address a moment late under load (36 µs to 40 ms measured), with no event to wait on. Root cause not pinned down. A port another process holds still fails at once | `engine/listen.rs`; [HISTORY, "3 Dec"](notes/HISTORY.md) |
| Wait in `poll` before reading a taken-over client connection, with a 1 s safety bound | macOS 27 sometimes does not wake a blocking `read` on a Unix socket for a half-close right after a write (79 lost in 696,000; 0 in 3.27 million with `poll`, `select` or kqueue) | `docker/mod.rs`, `Bounded`; `spikes/e0-containers/eofwake/` |
| Framed sessions on vsock | Virtualization.framework now and then loses a half-close on a vsock connection | `framed.rs`; agent `session.rs`, `linux/net/dialport.rs` |
| Windows on vsock sessions | Virtualization.framework writes to the host's sockets with a blocking call on one queue for the whole VM | `crates/doze-session`; `framed.rs` |
| The helper keeps each `VZVirtioSocketConnection` until the daemon is done with it, then closes it 100 ms later | Closing it while the descriptor is used breaks the connection; a descriptor only in flight can be collected by macOS | `vmm.swift`, `handover.rs` |
| The NAT road's budget | The Mac's packet filter state table (about 10,000 for the whole Mac, failures from 2,000 to 7,400 when other flows share it) | `engine/ports/budget.rs` |
| Early write-out of the data disk's image (`F_FLUSH_DATA`, at most every 20 ms after writes; `DOZE_VMM_NO_EARLY_FLUSH=1` turns it off) | Otherwise the guest's fsync waits for the Mac to write out everything it was given (145-165 ms per 1 GiB) | `vmm.swift` |
| The agent replaces the bridge's neighbour entry when it attaches an interface | The VM's kernel ignores a gratuitous ARP within a second of the entry's last confirmation, so a restarted container's new MAC was not learned | agent `netlink/rtnl.rs`, `set_neighbour` |
| Mount points on a full disk are made through a remount with the reserve group | overlayfs drops `CAP_SYS_RESOURCE` from the mounter | agent `mountpoints.rs` |
| On a host, `release` answers at once and unmounts the root on a thread | Unmounting overlayfs syncs the whole host file system under it (6.4 ms) | agent `linux/rootfs.rs` |
| Registry reads bounded: 60 s for a head, 30 min for a body | `ureq` has no per-read timeout; a stalled CDN connection hung pulls | `transport.rs` |
| Small bound trees are polled as well as watched | FSEvents was slow on the measuring Mac | `engine/watch.rs` |
| SELinux: the installed binaries are labelled `bin_t` | systemd starts a `lib_t` program as `init_t`, which may not connect to port 443 | `spikes/e0-containers/linux/install.sh` |

## Open items

- **One more process on macOS** (the helper): an open architecture question (STATUS.md, trades chosen).
- **Pulls are about 1.16 times slower than Kiri's** on both platforms (0.5-2 s on a 15 s pull), in the download
  itself.
- **Linux**: the engine's processes use about 3 MB PSS more than Kiri's (daemon 6.4 vs 3.9 MB, agent 2.0 vs
  0.7-1.3); disk against Kiri's unpack at first run (compressed EROFS is not built); postgres's first run after a
  pull against Kiri's warm unpack cache (46 vs 26 ms on 7.0; Kiri cold 1.2-1.3 s); container-to-container TCP 6 %
  behind on 7.0, not traced; 1 GiB through a port on 7.0 (18.1 vs 19.8 GB/s); the `TIME_WAIT` crossing of the
  kernel and relay roads above about 14,000 connections a minute; containers are not SELinux-labelled; no real
  x86-64 host and no WSL run.
- **macOS**: the engine part of a start after 30 s idle (12.5 vs 6.4 ms; the owner called a few ms noise);
  memory of a warm VM after a heavy workload until the heavy sleep.
- **Not run**: the helper outliving a killed daemon under launchd (`packaging/darwin/launchd-machine-test.sh
  --with-vm`; launchd activation itself ran on a Mac on 8 Dec, STATUS.md); a real power cut of the Mac; host sleep with containers running; the
  helper outliving the daemon across a logout. The full list is under "Not verified" in both HISTORY files.
- **Hooking into Doze** (launchd, `.doze` names, the app's pages, the CLI): after doze-kafka, doze-app and doze-aws
  wrap up; [INTEGRATION-MAP.md](../../docs/port/containers/INTEGRATION-MAP.md).
