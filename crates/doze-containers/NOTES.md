# doze-containers: notes

The engine of Doze Containers: a standalone daemon (`doze-containersd`), its VM helper (`vmm/vmm.swift`, built as
`doze-vmm`) and a test client (`dzc`). It is not wired into the rest of Doze: nothing outside the containers crates
depends on it, and it touches no file of the doze CLI, the doze daemon, the app or doze-aws. Written 2026-11-29; the sections "Pass 2" and then "Pass 3" at the end are newer, and where one disagrees with an
older section (networking, the data disk, the battery and differential counts, the gates), the newest holds.

The real Docker CLI on this Mac runs `docker pull`, `run`, `ps`, `logs`, `exec`, `stop`, `rm` and more against it,
on our kernel and the agent, with no Docker engine involved. What does not work is listed, with the reason, in
"The battery", "The differential" and "Not verified". The measurements and the scripts that made them are in
`spikes/e0-containers/engine/` (`LAYERS.md`, `battery.sh`, `differential.py`, `replay.py`, `gates.py`, `test-vm.sh`).

## The architecture, as built

```
 dzc, docker CLI ──► RUN/engine.sock, RUN/docker.sock      one accept loop each; the first byte of a connection
                         │                                  says which protocol it is ('{' control, else HTTP)
                    doze-containersd  (threads, blocking I/O; exits when idle)
                         │  Engine: state (doze-fs), blob store (doze-oci), logs, timers, the policy machines
                         │
         RUN/vmm.sock ───┤  admin: status, stop, deadline          RUN/vmm.lock held while the helper lives
         RUN/agent-control.sock, RUN/agent-streams.sock            (the guest's vsock ports 10240, 10241)
                         │
                    doze-vmm  (Swift, one per VM, outlives the daemon)
                         │  Virtualization.framework: kernel + initramfs (the agent), the data disk (rw, serial
                         │  doze-data), the layers directory as a read-only virtio-fs share (tag doze-layers), NAT
                    the guest: doze-guest is PID 1
```

| Module | What it is |
|---|---|
| `state/` | Everything remembered, through `doze_fs::fs::Fs`: `images.json`, `containers/<id>.json` (flushed) and `<id>.run` (not flushed), `volumes.json`, `networks.json`, `garbage.json`, `diffids.json`, the event log |
| `logs.rs`, `logs/all.rs` | Containers' output on the host: records cut at line ends, two segments, a bound |
| `agent.rs` | The guest protocol's client behind the trait `Agent`; `Duplex` is a process's stream |
| `vmm.rs` | The helper's client behind the trait `Vmm` |
| `engine/` | The operations: `start.rs` (create, start), `life.rs` (stop, kill, wait, pause, rename, update), `remove.rs`, `exits.rs` (exits, restart policy), `exec.rs`, `health.rs`, `sleep.rs` (per-container sleep, the daemon's idle exit), `vm.rs` (wake, sleep, the agent's events), `reconcile.rs`, `images.rs` and `convert.rs` (pull, convert, tag, remove), `volumes.rs`, `hub.rs` (one process's stream shared out), `timers.rs` |
| `control/` | The control protocol's server (`doze_containers_proto::control`), every op |
| `docker/` | `http.rs` (our HTTP/1.1), and `doze-dockerapi`'s routes mapped onto the engine |
| `streams.rs` | Logs, attach and exec as byte streams, shared by the control protocol's stream connections and Docker's hijacked ones |
| `client.rs`, `bin/dzc/` | A blocking control-protocol client and the test CLI |
| `transport.rs` | HTTPS to registries |

How a `docker run --rm alpine echo hi` goes: `POST /containers/create` (the image config is read from the blob
store, `doze_runspec::RunPlan::new` checks the request, the record is written and flushed), `POST .../attach` (the
connection is hijacked and subscribed to the container's hub, which exists before any process does),
`POST .../wait?condition=removed` (headers at once, the body when it is over), `POST .../start` (the VM is woken if
it sleeps: helper spawned, agent greeted, `set-clock`, `list`; then `prepare` with one `LayerSource::File` per
layer, `start` with the plan, and a pump thread opens the process's stream), the pump copies the agent's frames to
the hub (so to the attached client, unchanged) and to the log (cut into lines), the agent's `exited` arrives, the
engine waits for the pump to see the end of the stream, records the exit, removes the container (`release`), and
the wait answers.

## Decisions the owner may want to change

| Decision | Why | The alternative |
|---|---|---|
| **Threads and blocking I/O**, no async runtime | The daemon's work is a few long-lived connections and one agent. Measured: 7.2 to 7.5 MB resident with the VM awake and postgres running, against the 20 MB gate. Every blocking call is an agent request, a disk write or a client's socket | tokio (it is in the lock for other crates): fewer threads under hundreds of clients, some MB more, and every seam (`Agent`, `Vmm`, `Fs`) would have to be async |
| **Our own HTTP/1.1 server** (`docker/http.rs`, 384 lines) | The API needs a connection handed over whole after `Upgrade: tcp`, and nothing else exotic. Parsing is sans-IO and tested at every split point | hyper: brings tokio; its upgrade API works but the hijack would be the only thing using it |
| **`ureq` + `rustls` (ring) + native roots for registries**, behind the feature `tls` (on by default) | The same stack and versions as `doze-fetch`'s `tls` feature, so the workspace has one TLS stack. `doze-fetch` itself was not reused: its client is shaped for release downloads (budgets, signatures) and its feature pulls tokio | Reuse `doze-fetch`'s `http` module if it grows a plain streaming GET |
| **Layers reach the guest as files on a read-only virtio-fs share**, mounted as file-backed EROFS with `directio` | `spikes/e0-containers/engine/LAYERS.md`: the only way a new layer costs the running system nothing; same read speed and memory as a block device | A pool disk with `dm-linear` (read fastest in two of three runs; needs an allocator and a new `LayerSource`) |
| **One listening socket speaks both protocols** (first byte) | So that one socket held by launchd or systemd is enough, and the Docker socket is a second name for it | Two sockets and two activation entries |
| **The helper owns the VM and outlives the daemon**; a daemon that exits hands it the VM's sleep deadline | Zero processes while idle and still a warm window: the helper stops the VM at the deadline by asking the agent to shut down itself | The daemon stays for the whole warm window (about 7 MB for 30 minutes) |
| **A container's unflushed moves are a second file** (`<id>.run`) | A start or an exit is not worth a full flush (F_FULLFSYNC), and an unflushed rename over the flushed record could leave it torn after a power cut. The flushed record is never touched without a flush | Flush every transition: simpler, one file, 5 to 20 ms more per `docker run` |
| **Converted layers are keyed by chain id** (the layer and everything under it), with the directory index after each chain kept beside it (`<chain>.dirs`) and a durable map from blob to diff id | A layer's EROFS image depends on the directories below it; the map is what lets a pull skip a conversion it has without decompressing the blob to learn its diff id | Key by diff id and reconvert on every new parent chain |
| **Logs are cut into lines on the host**, 16 KiB at most, two segments, 512 MiB per container by default | `--tail` and `--timestamps` then count and stamp what Docker's json-file does. The bound is high because Docker's default has none and a client that reads back 100 MB expects it all | Raw chunks (cheaper, wrong `--tail`); a lower default bound |
| **The event log keeps a container event's id, not its state**; a reader gets the state as it is when it reads | 1,024 events of full views would be megabytes resident. Numbers are promised to disk 4,096 at a time, so none repeats after a power cut | Store full views; flush per event |
| **Image id is the config digest**; `RepoDigests` use the digest the reference named | Classic Docker; Moby 29 with the containerd store shows the manifest digest | Follow the containerd store |
| **A sleeping container is asked for with a label** from Docker clients (`dev.doze.sleep=<seconds>`), `Sleep::After` on the control protocol; the default rule never sleeps | JOURNEYS rule 1: an ad-hoc container is never taken away. While asleep it is `running` to Docker with `dev.doze.state=sleeping` (D11); `exec`, `start` and `attach` wake it | A setting on the engine |
| **Restart policy `always` starts with the VM**, not with the daemon | The daemon starts whenever a client connects; starting containers then would wake the VM for a `docker ps` | Docker's rule (start with the daemon) |
| **`engine.stop` stops every container first** and marks them stopped by the user | So nothing restarts them | Leave them "running" for the next wake |
| **`update` stores limits and does not change a running container's cgroup**; it says so in `Warnings` | The agent has no request for it | An agent op |
| **`top` runs the image's own `ps`** | The agent lists no processes | An agent op |

## What the engine needs from the agent's author

In order of how much they block. The first is diagnosed; none was worked around by editing the agent.

1. **`exec` with a terminal fails**: `unable to start container process: taking the controlling terminal:
   operation not permitted`, for every image; `start` with a terminal works. `child.rs` calls `setsid()` once at
   the top; the exec path then forks (so the pid namespace applies) and the grandchild is not a session leader, so
   `TIOCSCTTY` is refused. Calling `setsid()` in the grandchild before `terminal()` should be all of it. Until
   then `docker exec -it` answers 500 with that sentence.
2. **Mount the layers share and use `directio`** (`spikes/e0-containers/engine/agent-virtiofs.patch`, 2 hunks):
   a virtio-fs device with the tag `doze-layers`, read-only at `/layers`; `directio` on file-backed EROFS. The
   engine's VM runs use a patched copy of the agent built by `build-agent.sh`; the crate's tests do not.
3. **Container networking wired to the plan**: the engine passes `RunPlan.net = None`, so containers get loopback.
   When the agent's bridge, DNS and published ports are ready the engine needs to call `doze_runspec::net`
   (`NetState`, `net_plan`, `publish`), keep `NetState` in `networks.json`, and relay published ports from the
   Mac to the guest's address.
4. **Remove a container's leftovers by id**: a container removed while the VM sleeps leaves its writable layer on
   the data disk; the engine keeps a list and at the next wake does `prepare` then `release`, which needs the
   image's layers to still be there. A `release` of an id the agent does not hold that removes
   `containers/<id>/` would make that exact.
5. **A process list** (`top`), **a signal to one process by its ticket** (a health probe that passes its timeout
   cannot be stopped now), **cgroup updates for a running container** (`docker update`), **reading and writing a
   container's files as a tar** (`docker cp`, `export`, `diff`, `commit`).
6. **The order between standard output and standard error**: three lines written `out, err, out` come out of the
   agent as `out, out, err` when they are written quickly (seen in `docker logs --tail 1`); Moby keeps the order
   for writes this far apart.
7. `stty size` in a container started with a terminal prints `stty: standard input` and no size before the first
   `resize` arrives; under Moby it prints `0 0`. Not looked into.
8. The harness (`boot.swift`) needed nothing changed; the engine's copy is `vmm/vmm.swift`.

Nothing was added to `doze-containers-proto`: `control.rs` was served as it is.

## The battery (`spikes/e0-containers/engine/battery.sh`)

The steps of `spikes/e0-containers/s2/run_all.sh` against our socket, images from public.ecr.aws. 28 rows (the
`image-ops` step is two: what the engine does and what it does not).

| Step | Result |
|---|---|
| basics (`version`, `info`, `ps -a`, `images`, `system df`, `network ls`, `volume ls`) | pass |
| pull (alpine, nginx, redis, registry) | pass |
| run-detached-everything (`-p -e -v --restart --memory --cpus --health-*`) | pass (the published port is recorded, not opened) |
| run-tty, run-stdin, run-pty-interactive, run-hardened, run-privileged | pass |
| networks | n/a-yet: container networking |
| exec | **FAIL**: `docker exec -it` (the agent, item 1 above). Plain `exec`, `exec -i`, `exec -e -w -u` pass |
| logs (`--timestamps --since --tail`, `-f`) | pass |
| attach | pass |
| inspect-and-stats | **FAIL**: `docker diff` (501: needs the agent) and `docker port` (nothing published). `inspect`, `top`, `stats`, `ls --filter --format` pass |
| lifecycle (`pause`, `unpause`, `update`, `rename`, `restart`, `stop`, `start`, `kill`, `wait`) | pass |
| cp | n/a-yet: an agent request for a container's files |
| image-ops (`export`, `commit`) | n/a-yet: the same |
| image-ops-tag-history (`tag`, `history`, `image inspect`, `rmi`) | pass |
| volumes | pass |
| events | pass |
| build-legacy, build-buildkit-docker-driver, build-output-local, buildx-container-driver | n/a-yet: BuildKit run as a container, which needs networking |
| registry-push | n/a-yet: published ports, and push |
| compose-up, compose-run-profile, compose-down | n/a-yet: user-defined networks |
| testcontainers | n/a-yet: published ports |

14 pass, 2 fail, 12 n/a-yet. Every n/a-yet call is refused with a 501 that names what it waits for. (The last run
of the day had a third failure: public.ecr.aws answered `429 TOOMANYREQUESTS` to the pull of an image that was
already here. A pull always asks the registry for the manifest; the engine does not answer "up to date" from
what it holds when the registry refuses.)

## The differential (`spikes/e0-containers/engine/differential.py`)

The same commands against Colima's Moby 29.5.2 and ours; exit code, standard output and standard error compared
after ids, times and durations are replaced. 39 cases.

Same on both (36): `run --rm`; exit codes 3, 125, 126, 127, 137, 143 (`--init` + `stop`) and 137 after a stop
without init; a `--name` conflict (same sentence); `-e -w -u --entrypoint`; `--read-only`; `--tmpfs`; a named
volume across two containers; `--memory --cpus` (the cgroup files read the same); `--restart on-failure:2`;
`--health-*`; `--init`; `--cap-drop ALL`; `--cap-add`; `--privileged`; the default capabilities and seccomp mode;
`echo x | docker run -i cat`; 1 MB through stdin, hashed; interleaved stdout and stderr; `-it` through a pty; `-t`;
`exec` with `-e -w -u`, its exit code, `exec -i`; `ps` columns; `rm` of a running container; `pause`, `unpause`,
`kill`, `wait`; every command on a container that is not there; **100 MB through attach** and **100 MB through
`docker logs`** (the same sha256 on both); **50 containers started in parallel**; the raw bytes of `logs` over the
API (78 bytes in 6 frames, identical); **`docker inspect` field by field**: of Moby's 91 fields outside the
documented list, 88 are equal, 2 differ only as empty values (`null` against `[]`), none differs.

Left (3):

| Case | Moby | Ours | Why |
|---|---|---|---|
| `exec -it` through a pty | works | 500 | the agent (item 1) |
| `docker logs --tail 1` of `out, err, out` | `three` | the stderr line | the agent's order between the streams (item 6) |
| events of run/stop/rm | `create start kill kill stop die destroy` | `create start kill kill die stop destroy` | both have every event; Moby writes `stop` when its wait returns and `die` after, ours records the exit before it answers the stop. Left as it is |

The fields of `inspect` that legitimately differ and are not compared: `Id`, `Created`, `Image`, `Name`, the three
`*Path` fields and `LogPath`, `Driver`, `GraphDriver`, `Storage`, `ImageManifestDescriptor` (the containerd
store's), `State.Pid`, `State.StartedAt`, `State.FinishedAt`, `Config.Hostname`, `NetworkSettings` (no addresses
until networking), `HostConfig.Runtime`, `HostConfig.LogConfig`, `HostConfig.CgroupnsMode`, `AppArmorProfile`.

## The replay (`spikes/e0-containers/engine/replay.py`)

The fixture holds method, target and client, no statuses; the statuses come from the S2 matrix's per-endpoint
column. Of the 423 captured requests, 256 (every GET and HEAD that ends) were sent down one keep-alive connection:
226 got a status Moby gave that endpoint in S2, 29 got a 404 with Docker's error body because they name a container
or image of the S2 run, 1 got the engine's 501. 158 change state and 9 are endless streams or tarballs: not sent
(the battery and the differential send their like). Every answer carried `Api-Version`, `Server`, `Ostype` and
`Docker-Experimental`.

## The gates of PLAN 4.2 (`spikes/e0-containers/engine/gates.py`)

Apple silicon, macOS 27.0, a shared machine (load 7 to 10), release build, the kernel of `chosen.config`
(9,486,344 bytes), a 2048 MB 4-CPU guest with a NAT device. See "Measurements" for the numbers of the last run.

**Cold wake, exactly**: `dzc run --rm alpine echo hi` from the moment `dzc` is executed to its exit, with the daemon
running and the VM stopped. That is the helper's start, the framework's VM start, the kernel's boot, the agent's
`ready`, `set-clock`, `list`, `prepare`, `start`, the output carried back, the exit and the removal. It is more than
the plan's "cold wake from a stopped VM" (which is the VM alone), so the gate is passed with room.

## Measurements

Filled in from the last runs of the scripts; see the hand-back report of this task for the same numbers.

| | |
|---|---|
| Idle, everything stopped | 0 processes of ours |
| Cold `dzc run --rm alpine echo hi`, no daemon and no VM | median 302 ms, worst 437 ms (10 runs); an earlier set 324 / 343 |
| The same, daemon running, VM stopped (the gate) | median 277 ms, worst 579 ms (10 runs); an earlier set 315 / 536 |
| Warm | median 53 ms, worst 61 ms in one set; 128 / 143 in another (the difference is the machine: a create and a remove are two flushes) |
| After the VM sat idle 30 s | first run 52 ms, the next 36 ms |
| After the VM sat idle 5 min | first run 234 ms, the next 79 ms: the macOS idle penalty of PLAN 4.2, about 180 ms |
| `_ping`, `containers/json?all=1`, a container's `json`, `images/json`, `version` with the VM asleep | median 0.07 to 0.10 ms, worst 1.04 ms over 100 each; the VM still asleep after |
| Warm VM, nothing running, 3 s after boot | 90 to 92 MB (`footprint`: the helper 8.6 MB, the VM's process 81 MB; the helper's own report agrees) |
| With postgres:16 running | about 243 MB; it stays there after postgres is removed: the guest gives nothing back |
| Daemon resident (`ps`) | 7.2 MB with the VM awake, 7.5 MB with postgres |
| Pull of postgres:16 from public.ecr.aws, 13 layers converted | 33 s (network-bound) |
| 100 MB of output through attach, and read back through `docker logs` | identical hashes to Moby's |
| Binaries (release, stripped) | `doze-containersd` 3.6 MB, `dzc` 0.8 MB, `doze-vmm` 146 KB |

## Not verified

- **A quiet machine.** Every time above was taken with other builds running.
- **The warm-footprint gate over time.** 92 MB is three seconds after boot. Whatever a container reads stays in
  the guest's page cache and the host is not given it back (no balloon, no free-page reporting: PLAN 4.1 says
  each is to be tested against the wake gates first). After postgres the VM held about 243 MB with nothing
  running; an image larger than that passes 300 MB. Stopping the VM is what returns memory today.
- **The helper outliving the daemon across a real logout or a launchd restart**; a helper whose parent daemon was
  killed with SIGKILL was adopted by the next daemon many times in these runs, and nothing else.
- **A real power cut of the Mac.** The state's power-cut tests are on the simulated disk; the data disk's are the
  agent's.
- **Host sleep and wake.** The clock is set at every VM wake and again before a start when it was last set more
  than 10 s ago; a Mac was not put to sleep with containers running.
- **Health checks on the real VM beyond `true`** (interval, retries and `unhealthy` are tested against the fake
  agent only through `doze-runspec`'s own machine); a probe that hangs past its timeout stays running.
- **Per-container sleep on the real VM.** Tested against the fake agent (freeze, stop, wake on use, `running` to
  Docker). Without networking nothing but an API call can wake one, so it was not driven on the VM.
- **The daemon's idle exit racing a client**: the socket names are removed first and connected clients are served
  to the end; a client that connects in the instant between is served too, but this was reasoned, not hammered.
- **launchd socket activation.** `--inherit` takes the listening socket from standard input and was not run under
  launchd.
- **Registries other than public.ecr.aws through the engine** (`doze-oci` pulled from six); credentials; a pull
  of two images at once (pulls are one at a time); a pull interrupted in the middle of a blob (the blob starts
  again; whole blobs and finished conversions are kept, tested on the simulated disk).
- **Docker API versions other than 1.54**, clients other than docker CLI 29.7 and Compose's read-only calls.
- **Detach keys** (`ctrl-p ctrl-q`), `attach` asking for only one of stdout and stderr (both are sent), `logs
  --details`, `ps --size`, `stats` beyond memory, CPU time and pids.
- **Anonymous volumes** are the agent's (`_anon.<container>.<n>`, removed with the container): Docker keeps them
  until `rm -v`, and lists them.
- **Volumes' sizes** in `df` and `volume ls` (always 0 or -1); `disk.usage` counts images and logs.
- **More than 50 containers, more than one client hammering, hours of uptime.**
- **x86-64 images, Linux and Windows hosts.**
- `src/testkit.rs` (430 lines), `src/bin/dzc/main.rs` (477) and `src/engine/life.rs` (412) are over the 400-line
  guide.

## What hooking into Doze will need

Facts for a later task; none of it is done.

- **Socket activation.** The daemon takes one listening socket on standard input with `--inherit` (launchd:
  `inetdCompatibility` with `Wait = true` and one `Sockets` entry; systemd: `Accept=no` with
  `StandardInput=socket`), which needs no FFI under `unsafe_code = forbid`. Both protocols are served on it, so the
  Docker socket is a symlink to the engine's. Until then `dzc` starts the daemon when the socket does not answer,
  and `dzc launch -- docker ...` does that and sets `DOCKER_HOST`; a bare `docker` cannot start it.
- **Signals.** The daemon installs no handlers (no `unsafe`): SIGTERM ends it at once and the helper keeps the VM
  with no deadline. `doze-os` has what is needed.
- **Directories.** `--data` (blob store, converted layers, state, logs, `vm/data.img`) belongs under Doze's data
  root and must be on APFS for the data disk's clone to be free; `--run` must be short (a socket path is at most
  103 bytes on macOS) and private to the user; `--assets` (the helper, the kernel, the agent's initramfs, the
  empty data disk) is what the signed kernel package and `doze-ext4` will provide.
- **The helper** must be signed with `com.apple.security.virtualization` under the product's identity; it
  re-executes itself once to be its own "responsible process" (how its VM's memory is found for `footprint`),
  which a notarised app should be tested with.
- **The data disk** is cloned from `data-template.img`, made by real `mke2fs` in a container today
  (`guest-boot/mkdata.sh`); `doze-ext4` replaces that.
- **The agent** needs items 1 and 2 above before the engine can ship with the agent as it is in the tree.
- **`.doze` names and published ports** wait for networking: the engine has `ContainerView.hostname` always
  `None` and records `-p` without opening anything.
- **The app's pages** have what they need on the control protocol: `engine.status` (phase, step, problem,
  footprint, when it sleeps), `events` with numbers to resume from, `disk.usage`, and lists that never wake the VM.
  `EngineView.problem` carries the last failed wake and memory pressure from the guest.
- **The doze CLI** would speak `src/client.rs`'s protocol; `dzc` is the model and is not to be shipped.
- **`control::Create` has no `auto_remove`** and no Docker body: `--rm` exists only through the Docker socket.
  Adding the field is an additive change when a native client wants it.
- **Settings** to surface: the warm window (`--warm-secs`), the guest's memory and CPUs, the log bound per
  container, the idle exit.

## Pass 2 (2026-11-29, later): networking, published ports, the data disk, Compose

What changed since the sections above were written. Scripts are in `spikes/e0-containers/engine/` (`ports.py`,
`soak.py`, `activation.py`, `compose/`, `tc_test.py` are new).

**The dev data directory.** The engine under test keeps its state in `~/.doze-engine-dev/data` (about 1 GB: pulled
images, converted layers, logs, the VM's data disk) and its sockets in `/tmp/dze-$UID`; both come from
`spikes/e0-containers/engine/env.sh`. `dzc engine data-dir` prints the data directory. To wipe it: `dzc engine stop`,
stop the daemon (`pkill -TERM -f doze-containersd`), then `rm -rf "$(dzc engine data-dir)"`. Nothing else on the
machine refers to it.

### What was built

| Step | State | Evidence with real clients |
|---|---|---|
| 1. Networking | built | `doze_runspec::net::NetState` is the engine's network state (`net.json` flushed for networks, `net.run` unflushed for endpoints). The default bridge and `docker network create/ls/inspect/rm/connect/disconnect/prune`; `RunPlan::with_net`; `bridge`, user networks, `host`, `none`, `container:<id>`; `network-create` when a container first needs the network, `firewall` only when the policy differs from the one last sent, `dns-replace` to every running container with a DNS server when names change; all of it rebuilt after a VM restart and compared with `network-list` when a daemon comes back. From the docker CLI: a container gets 172.17.0.2, resolves and fetches `example.com`; two containers reach each other by name on a user network and not across networks; connect and disconnect on a running container |
| `host.docker.internal` | decided for now | The Mac as a container sees it is the VM's router (192.168.64.1 under Virtualization.framework's NAT). Every container not on `none` gets `host.docker.internal` for it in `/etc/hosts`, and `host-gateway` means the same address. Proven: `python3 -m http.server` on the Mac fetched from a container by that name |
| 2. Published ports | built for TCP on IPv4 | A listener on the Mac per binding; each connection is carried through the agent's `dial`. `-p 8080:80`, `-p 127.0.0.1:8080:80`, `-P`, ranges, `docker port`, `ps` PORTS. Two refusals as Docker words them: `Bind for 0.0.0.0:P failed: port is already allocated` (another container) and `failed to bind host port ... address already in use` (a process on the Mac). Listeners stay while a container sleeps and are opened again by a daemon that comes back (found by the soak); a connection wakes the container and the VM |
| UDP and IPv6 bindings | not built | recorded, shown by `docker port`, reachable at the VM's address through the agent's DNAT; the agent this was run with has no UDP `dial` (the tree's protocol now has one) |
| The VM's address as a second road | decided for now: not used by the engine | The agent's DNAT makes every published port reachable at the VM's address too (192.168.64.x), and it is 16 times faster for bulk (see the numbers). The engine does not hand that address out: it changes at every VM start and nothing answers there while the VM sleeps. A `.doze` name could point at it while the VM is awake |
| Ports under 1024 | not tried | macOS lets an unprivileged process bind them on `0.0.0.0` since 10.14 and not on a specific address; no run here |
| 3. The data disk | built | Formatted by `doze-ext4` on first use (64 GiB sparse, 64 MiB journal, the real time, a random UUID): 1.7 MB on the host, the agent mounts it, the cold `docker run -v` that formatted it took 406 ms. `mke2fs` and `data-template.img` are gone from the engine and `mkassets.sh` |
| Volumes | as before, plus `--mount`, sizes in `system df` | named volumes, `docker volume create/ls/inspect/rm/prune`, `-v name:/path`, `--mount type=volume`, `rm -v`. Anonymous volumes are still the agent's own (`_anon.*`); the new `anonymous` and `volumes` fields of the guest protocol are passed as false and empty until the agent that has them is the one run |
| `docker system df` | built | Moby 29's shape (`ImageUsage`, `ContainerUsage`, `VolumeUsage`, `BuildCacheUsage`) beside the old one; volume sizes from the agent's bounded walk when the VM is awake, the last known ones when it sleeps |
| 4. Compose, the real plugin | works | `docker compose up -d --wait`, `ps`, `logs`, `exec`, `top`, `images`, `stop`, `start`, `restart`, `run --rm` with a profile, `events`, `down -v` on `compose/compose.yaml` (the S2 project with images from public.ecr.aws; `build:`, inline `configs:` and `secrets:` left out, each waiting for one thing: BuildKit, and `docker cp`). `depends_on: service_healthy`, per-network aliases from the create body, labels and filters, a published port |
| Pulls and registries | built | a pull by digest of an image that is here, and a pull of a tag resolved less than a minute ago, do not ask the registry; `docker run` of a present image never did |
| 5. The registry inside the engine | **not built** | `doze-registry` needs request bodies streamed (a layer upload), and this server reads bodies into memory with a 16 MiB bound; then a push must convert layers and record the image. Not started |
| 6. Smaller things | | SIGTERM and SIGINT: the names go, a warm VM is left its deadline, clean exit (`signal-hook`, the one new dependency). `auto_remove` on the control protocol's `Create` (additive). `stop` before `die`, as Moby. Socket activation simulated (`activation.py`): a bare `docker version` and `docker run` through a socket this script holds, the daemon started with it on standard input, 504 ms to the output, the daemon gone when idle and the socket still held. `dzc launch` runs a command with `DOCKER_HOST` set |
| not done of 6 | | detach keys; `dzc launch --docker-socket` as a flag of its own |

### Decisions taken alone ("decided for now")

- `host.docker.internal` and `host-gateway` are the VM's router, added for every container.
- A connection that wakes a container dials its port again every 3 ms until the program listens, for at most 30 s
  or until the container ends. Nothing else says when a server is ready; a container that was awake is dialled
  once. This is the one loop on the wake path, and it waits for the service, not for the engine.
- A container does not sleep under a carried connection or a running exec.
- A daemon stays while any published port is listened on, sleeping containers included: zero processes while idle
  holds only when nothing is published. launchd holding those sockets too is the product's answer.
- The engine does not hand out the VM's address.
- `--rm` containers found exited by a daemon that comes back are removed.

### Published ports, measured (`ports.py`; nginx:alpine, 10 runs each, connect to first byte of `GET /`)

| State | median | worst |
|---|---|---|
| hot | 3.1 ms | 4.6 ms |
| frozen (4 s idle) | 6.3 ms | 23.1 ms |
| asleep: the container stopped, the VM up | 38.8 ms | 48.5 ms |
| asleep and the VM asleep | 327.7 ms | 628.4 ms |

While asleep `docker ps` shows `running`, `Up 8 seconds`, and the label `dev.doze.state=sleeping`.

| | through the relay (127.0.0.1) | straight to the VM's address |
|---|---|---|
| 1 GiB download | 202 MB/s | 3,194 MB/s |
| small requests, a connection each | 679 per second | 1,283 per second |

### The battery now (28 rows): 18 pass, 3 fail, 7 n/a-yet

Newly passing: networks, compose-up, compose-run-profile, compose-down, testcontainers (with
`TESTCONTAINERS_RYUK_DISABLED=true`: Ryuk mounts the engine's socket into a container, which needs the agent's
socket forwarding). Failing: `exec` (only `-it`, the agent), `inspect-and-stats` (only `docker diff`, the agent's
new ops), and in the last run `pull` (public.ecr.aws answered 429 to a `docker pull` of a present tag, before the
one-minute rule above was in the build). n/a-yet, each for one piece: cp and image-ops (the agent's tar requests),
the four build steps (BuildKit as a container), registry-push (step 5).

### The differential now (54 rows): 50 the same

Added and the same: two containers by name on a network and the refusal to remove a network in use (same
sentence), isolation across networks, connect and disconnect, `-p` reached with curl and `docker port`,
`-p 127.0.0.1` and `-P`, `--network host` and `none`, `--dns` and `--add-host`, the outside by name, volumes with
labels and the in-use refusal, `--mount` and `rm -v`, Compose `up`/`ps`/`logs` shape and the events of `down`, and
the event order of run/stop/rm.

Left: `exec -it` (the agent); a port held by a process on the Mac (ours refuses with Docker's sentence; Colima's
Moby runs in its own VM and cannot see the Mac's ports, so it starts the container: ours is right); `--network
container:` of a container that is not running (both refuse with 125; Moby says "cannot join network namespace
of a non running container", `doze-runspec` says "cannot join network of a non running container"); `docker
network inspect` lacks `Status.IPAM` (two counters Moby 29 added).

### The soak (`soak.py 10`)

500 `docker run --rm` in a row: 0 failed, 70 ms each. Then ten minutes of 20 runs at a time (29,384 runs) with a
published nginx hit throughout (7,394 hits) and the daemon killed with SIGKILL 30 times: after every kill the next
client call started a daemon that found the VM, `docker ps -a` answered and the port served again; no run and no
hit failed outside the seconds around a kill. Daemon RSS 10 MB at the start, 21.1 MB at its highest under the
load (over the 20 MB gate, which is stated for an idle daemon), 15.7 MB at the end; descriptors 11 at the start,
136 at the highest, 13 at the end; `events.log` stayed between 450 and 750 kB; the state directory under 1.5 MB.
139 containers were left by runs whose client was cut off by a kill (created or exited, never removed by their
client): all removable, and removed. At the end the engine counted 0 running and nothing listened on the port.
The first soak run failed every recovery: listeners were not opened again by a daemon that came back. Fixed, and
the run above is after the fix. The VM's footprint went from 161 MB to 405 MB over the soak and stays there.

### The gates again (`gates.py`), with networking in the path

All pass. Cold wake (daemon running, VM stopped, to the exit of `dzc run --rm alpine echo hi`): median 371 ms,
worst 1,195 ms over 10 (277 ms before networking; the machine was busier too). Where the median goes:

| Stage | median | worst |
|---|---|---|
| helper started, sockets bound | 30.5 ms | 67.4 ms |
| kernel booted, agent ready | 258.4 ms | 536.9 ms |
| clock set, agent's list reconciled | 1.1 ms | 5.2 ms |
| waiting for the uplink's lease (DHCP) | 7.0 ms | 363.2 ms |
| bridge made, firewall sent | 2.4 ms | 3.7 ms |
| root prepared | 1.7 ms | 7.6 ms |
| process started | 7.3 ms | 40.4 ms |
| the rest (dzc, create, attach, first output, exit, removal) | about 63 ms | |

With no daemon either: median 399 ms, worst 3,193 ms. Warm: median 44 ms. Lists and pings with the VM asleep:
0.08 to 0.13 ms. Warm footprint 97 MB; 240 MB with postgres and after it. Daemon 11.7 MB. After 30 s idle the
first run took 131 ms.

### More for the agent's author

9. `id` in a container prints `groups=0(root),0(root),1(bin),...`; Docker prints `0(root),1(bin),...`. The
   engine passes no groups (`group_add` empty, `Facts::passwd_group` none), so the duplicate is made where the
   user is resolved in the guest.
10. A way to know that a container's port is being listened on (or a `dial` that waits in the guest), so that the
    engine's 3 ms loop after a wake can go.
11. `docker exec -i` with standard input ended at once hung once in the battery (the client never saw the end
    of the stream) and not in seven tries by hand; where the end was lost was not found.

### Tests

34 in the crate (5 new: what the agent is told and when, networks across a power cut, a published port carried
and given back, a port held by another process, a connection that wakes a sleeping container), 12 in
`doze-containers-proto`. `cargo clippy -p doze-containers --all-targets` is clean.

### Not verified, added

- Networking on a quiet machine, IPv6 networks, `--ip`, `--mac-address`, `--link`, internal networks, more than
  two networks on a container, and networks after a host sleep.
- A sleeping container's listeners across a daemon restart on the real VM (tested against the fake agent only
  through the record's `bound` ports being read back; the soak's container did not sleep).
- Compose beyond the one project; `docker compose build`, `watch`, `cp`.
- Testcontainers with Ryuk.
- The soak's leftovers on the agent's side were checked by the engine's own count (0 running), not by asking the
  agent for its list.
- The differential's new cases were run once or twice each.

## Pass 3 (2026-11-29, later still): the registry, D20's wake, memory, the checkpointed agent

**The agent.** `build-agent.sh` now builds the agent from the last commit, unpatched: the layers share and
`directio` are in the agent proper as of the checkpoint 33bb48112 (the patch file is kept for the record and the
script says "already in the agent"). On that agent `docker exec -it` works. **One thing that worked broke**: the
checkpointed agent refuses a plan with a volume mount that has no name ("the engine names an anonymous volume"),
so `postgres:16` (an image `VOLUME`) could not start. Fixed in the engine: every `-v /path` and every image
`VOLUME` nothing is mounted over gets a volume under a name the engine draws (64 hex digits, `anonymous: true`
in `volume-create`), listed by `docker volume ls`, kept in the container's record, and removed with `rm -v` and
`--rm` (`release` with `volumes`). `docker run -d postgres:16`, `psql` and `rm -v` proven with the CLI.

### 1. The registry inside the engine: built

- **Streamed request bodies** in `docker/http.rs`: `Conn::head()` and `Conn::body()` give a handler the head and
  then the body as a reader (Content-Length of any size or chunked, `100 Continue` first, nothing read ahead of
  the reader). The JSON routes keep `Conn::request()` and its 16 MiB bound.
- **`doze-registry` served on `127.0.0.1:5050`** by the daemon (`--registry-port N|off`; `registry.rs`), over the
  engine's own blob store: the engine now holds one `doze_registry::Registry` and uses its `BlobStore` for
  everything, so there is one instance and one directory.
- **A push of what the engine has copies no layer.** `docker push` is done by the engine (`engine/push.rs`:
  `HEAD` each blob, upload only what is missing, `PUT` the manifest; no credentials, so registries on this
  machine). The registry's listener gives a repository the link to a blob of the engine's just before it is asked
  about it. With the CLI: `docker tag alpine localhost:5050/doze-engine/alpine:1 && docker push ...` printed
  `Layer already exists` for both blobs; the store had 49 blobs before and after and no upload session.
- **A pushed image runs without a pull**: on an accepted manifest the engine reads it from the store, converts
  its layers and records it (`Engine::adopt_image`). `rmi`, `pull` and `run` from `localhost:5050` with the CLI;
  and after the original image was removed too, the image still ran, from blobs only the registry linked.
- **One rule for garbage** (`state::images::settle`): a blob stays while an image of the engine's names it OR a
  repository of the registry links it; the registry's own collection is never run. Tested on the simulated disk
  with a power cut after every third disk operation of pull, push, remove
  (`one_rule_keeps_what_the_engine_or_its_registry_refers_to_across_a_power_cut`).
- Decided for now: port 5050 (5000 is macOS's AirPlay); the link is written by the engine in the registry's own
  layout (`repos/<sha256 of name>/blobs/<alg>.<hex>`), because `doze-registry` has no public "link this blob"
  (asked of its author below); the registry listens only while the daemon runs.
- **Not built**: `images/load` and `images/get` (`docker save | docker load`), `docker import`. The streamed
  bodies they need exist; the image-archive reader does not.

### D20: the wake as an experience

- **(a) A wake event.** Control protocol: `EventKind::Wake { cause, took_ms, stages }` (additive; the wire line
  is held by `a_wake_is_an_event_with_its_cause_and_the_wire_line_is_held`:
  `{"seq":7,"at_ms":1000,"event":"wake","cause":"docker: POST /containers/create","took_ms":612,"stages":[["kernel booted, agent ready",258]]}`).
  Docker: `Type: daemon`, `Action: wake`, attributes `cause`, `tookMs`, `stages`, `name`. Seen with the CLI:
  `daemon wake a connection to published port 80 of 8097bb91ce1e | 251 ms | helper started, sockets bound: 31 ms;
  kernel booted, agent ready: 218 ms; ...`. Causes: a published port (which), a Docker API call (which), a
  control op, "early, for ...".
- **(b) Starting the wake early.** Measured on the S2 capture (130 commands, each beginning with `HEAD /_ping`):
  only 47 (36%) go on to a call that needs the VM, so a wake on `_ping` would boot a VM for nothing two times in
  three. `POST /containers/create` is followed by a start in 13 of 13. So the wake begins at `create` (Docker and
  control), on its own thread, and at `engine.wake`. When it guesses wrong (`docker create` and no start) a VM is
  up for nothing until the warm window ends. Decided for now.
- **(c) The waking page.** A connection that must wake a container has its first bytes read while the wake runs.
  If the wake passes `Config::waking_page_ms` (1000; `--waking-page-ms`) and the bytes are a whole `GET` head with
  `Accept: text/html`, the answer is a 503 page with `Refresh: 1`; anything else is held and carried untouched
  when the service is there. With the threshold at 100 ms and the VM asleep: the browser-shaped curl got the
  page; a plain curl got nginx's own `200` in 305 ms.
- **(d) Calibration.** Every real wake's milliseconds go into `state/calibration.json` (the last twenty), the warm
  footprint is sampled three seconds after a wake with nothing running, and `engine.status` carries
  `wakes_in_ms` (the median) and `warm_bytes` (additive fields). `dzc engine calibrate` does three cold wakes and
  prints "wakes in about X ms on this Mac; holds about Y MB while warm".
- **DHCP.** A start no longer waits for the lease when a lease was seen before: the last one is kept
  (`state/uplink.json`), used at once, and the real one is looked at when it comes (the firewall is sent again
  only if the VM's address differs). Only the first boot of a data directory waits. Decided for now: the router
  and resolvers are assumed the same from boot to boot, which is so under Virtualization.framework's NAT.
- The cold-wake gate is a measurement now; `gates.py` gates on "not more than 20% over the previous run"
  (`out/gates-previous.json`).

### Memory

`spikes/e0-containers/engine/memory/REPORT.md` has the measurements. In short: the guest frees its memory and the
host keeps it; dropping caches does nothing; Virtualization.framework's balloon does not offer free page
reporting; inflating the balloon to the floor for three seconds and letting go returns it. The policy
(`engine/vm.rs`, `schedule_reclaim`; `Config::reclaim_idle_ms`, 10 s): after the VM has had nothing running for
ten seconds, one such cycle. With the real engine: 252 to 279 MB after a postgres became 133 to 150 MB sixteen
seconds later; the next `docker run` took 94 to 278 ms under a load average of 25. It needs
`CONFIG_VIRTIO_BALLOON` in the guest kernel: the engine's test assets now boot a kernel built from
`memory/memory.config`, and the helper has a balloon device and a `balloon` admin op.

### Also

- A sleeping container shows its ports in `docker ps` and `docker port` exactly as a running one (the ports its
  listeners hold are kept in its record; `-P` wakes on the same port).
- Not done in this pass: `docker build` by either road (the Mac has no `docker buildx` plugin; fetching it was
  not permitted to this session, so road (a) could not be tried; BuildKit's image, `moby/buildkit:buildx-stable-1`,
  did pull from Docker Hub); UDP and IPv6 relays; ports under 1024; detach keys; `save`/`load`; replacing the
  3 ms readiness redial (it is kept: nothing in the checkpointed protocol says "this port now listens").

### More for the authors

- Agent: a `dial` that waits for the port (or an event when a container's port is bound); `id` still prints
  group 0 twice on the checkpoint.
- `doze-registry`: a public way to link a blob the store already has into a repository (the engine writes the
  link file itself today), and a collection that can be given extra roots, so that the registry's own mark and
  sweep of links could run without endangering the engine's blobs.
- Kernel: `CONFIG_VIRTIO_BALLOON=y`, `CONFIG_MEMORY_BALLOON=y` for the reclaim.

### After the agent's new ops (169b69546)

- **The agent** is built from the last commit with no patch (`agent-virtiofs.patch` is gone: the layers share and
  `directio` are the agent's own). The agent source is the checkpoint's (33bb48112); nothing it did before broke,
  except unnamed volumes, which the engine now names.
- **`docker cp` both ways, `docker diff`, `docker export`, `docker top`, `docker update`** through `archive-stat`,
  `archive-get`, `archive-put`, `changes`, `export`, `top`, `update` (`engine/files.rs`, `docker/files.rs`). An
  archive put into a container is read from the client as a stream (the server reads the head first; only a `PUT
  .../archive` body is streamed, every other body stays JSON within 16 MiB). With the CLI: a directory with a
  3 MB random file copied in and back out with the same sha256, a file out, `cp ... -` as a tar, a missing path
  in Docker's words, `cp` out of a STOPPED container, `diff` (`C /tmp`, `A /tmp/in`, ...), `top` (Docker's
  columns: UID PID PPID C STIME TTY TIME CMD), `update --memory 64m` (the cgroup's `memory.max` 67108864 at once),
  `export` (518 entries). The stat header's mode is converted to Go's `os.FileMode` bits, as the CLI expects.
  `top` with `ps` options other than none or `-ef` still runs the image's own `ps`. `commit` is still a 501: a
  layer made from the writable layer is the engine's to build.
- Found on the way, fixed: three self-deadlocks of one shape (a guard of the engine's lock alive in an expression
  that takes the lock again: `lock().x.filter(|_| self.pid_of(..))`, and `lock().held.contains(..) &&
  self.inspect(..)`). `docker top` hung the whole daemon until this was found.
- **Bind mounts from the Mac** (`engine/binds.rs`, `vmm.swift` op `binds`): a second virtio-fs device
  `doze-binds` that shows the directories containers bind and starts with none; the helper replaces its share at
  run time; the agent is told `share-add`. Sources are resolved as the Mac sees them (`/tmp` is `/private/tmp`);
  a missing `-v` source is made as a directory, a missing `--mount` source is refused in Docker's words. A share is
  the directory bound (a file's parent for a file), or an existing share that holds it, and is taken away when no
  container record binds from it. With the CLI: a directory read and written both ways, `:ro` refused writes
  ("Read-only file system"), a missing `-v` source made, a missing `--mount` source refused, a single file, a
  path under `/tmp`. Decided for now (the agent author's model): shares per bind, not the home directory.
- **Testcontainers with Ryuk** (`TESTCONTAINERS_RYUK_DISABLED` unset): the engine tells the agent
  `engine-sockets` (its own two sockets and `/var/run/docker.sock`) after every wake, and serves each
  `socket-connection` as a client of its own API. `tc_test.py` passed with Ryuk running (`testcontainers/ryuk:0.8.1`).
- Not wired yet: `file-events` (FSEvents on the shared directories), `--platform linux/amd64` through Rosetta,
  the `disk` event, UDP `dial`.

### The published-port relay (owner's rule: never below Kiri)

Before: every connection went Mac client -> the daemon (a copy, 64 KiB buffers) -> the helper's Unix-socket bridge
(a second copy) -> vsock -> the agent's `dial` -> the container. Measured 202 MB/s for 1 GiB and 679 small
requests/s against 1,283 direct (load 15 to 30).

Now: the daemon connects over TCP to the VM's own address at the published port, where the agent's DNAT already
publishes it, and copies between the two sockets with 256 KiB buffers, one thread per direction, Nagle off. The
`dial` road stays for a VM whose address is not known or does not answer within 200 ms. A port the client bound
to the Mac's loopback only (`-p 127.0.0.1:...`) is published on every address INSIDE the guest so that the relay
can reach it (decided for now: the VM's address is reachable from this Mac alone; the Mac's listener keeps the
binding the client asked for). The per-connection path takes the engine's lock once and copies nothing.

| (ports.py, `throughput`) | 1 GiB download | small requests, a connection each |
|---|---|---|
| before, relay (load 15 to 30) | 202 MB/s | 679 /s |
| after, relay (load 7 to 10) | 3,576, 3,894, 4,318 MB/s | 2,400 /s |
| after, the same run straight to the VM's address | 6,626, 6,931, 6,616 MB/s | 3,302 /s |
| an earlier run of the same build, relay / direct (load 10) | 4,032, 4,188, 3,197 / 7,531, 7,611, 10,912 MB/s | 1,885 / 5,533 /s |

So the download target (1.5 GB/s) is met with room. Small requests per second are 34 to 73 percent of the direct
path's, and not equal: each connection through the relay is one more TCP connect (to the VM) in series with the
client's, which a relay cannot avoid without keeping connections to the service open in advance (not done: a
server would see idle connections it did not ask for). The two runs above differ by 50 to 100 percent with the
same build: the direct path is that sensitive to the machine's load.

### Pass 3 continued (21:00 to 22:00): reclaim under load, save/load, UDP, IPv6, low ports, legacy build

- **Reclaim under load** (`engine/reclaim.rs`): looked at every 30 s while containers run; fires when the
  footprint is more than (what the containers use + a fresh VM's footprint + 128 MB); waits for a moment with no
  start in flight (at most 10 s), keeps 256 MB of headroom, at most once a minute, and is not let go by a start
  (an idle reclaim is). It takes back 30 to 55 MB each time; churn takes it again within a minute. No cost seen in
  run rate or latency. The daemon logs each look (`load check: ...`) and each reclaim. Five soaks with and without
  it: `memory/REPORT.md`, "Reclaim under load".
- **`docker save` and `docker load`** (`engine/saveload.rs`): save writes the OCI layout Docker 25+ writes (and its
  `manifest.json`), streamed from the store; load reads the OCI layout or the older one (`manifest.json` with
  `<id>/layer.tar`; that one is untested against a real archive), plain, gzip or zstd, with the body streamed.
  With Colima (Moby 29.5.2) both ways: ours -> Colima (`alpine`, ran), Colima -> ours (`redis:7-alpine`, plain and
  gzip, ran `redis-server --version`), two images in one archive ours -> Colima. A unit test saves, removes,
  loads back and creates.
- **UDP published ports** (`engine/udp.rs`): one socket per binding; per client address a `dial` with
  `"protocol":"udp"` and a stream of length-framed datagrams; a session ends after 60 s without traffic; the
  container does not sleep under one. With a Python echo server: IPv4 and IPv6, 1,000 round trips of 1,000 bytes
  in 281 and 312 ms, a 9,000-byte datagram back whole (macOS's loopback refuses bigger ones from the client),
  the port taken again after a restart. A new client's wake runs on the socket's thread (others queue meanwhile).
- **IPv6**: `docker port` said `[::]:port` and nothing listened there (curl to `[::1]` was refused). Now each
  `::` binding is its own IPv6-only socket (socket2), as Docker has them. `curl http://[::1]:port` 200.
- **Ports under 1024 without root**: macOS allows them on the wildcard address only. `-p 81:80 -p 444:80` work
  as they are; `-p 127.0.0.1:81:80` was refused ("Permission denied"); it is now bound on the wildcard and a
  connection to any other address is closed at once (127.0.0.1:81 200, the LAN address refused). Decided for now:
  the port is then held on every address. Not tested on 80/443 themselves: Doze's own app holds them on this Mac
  (and our message for that is Docker's "address already in use").
- **Legacy `/build`** answers 501 naming buildx ("build with buildx (`docker buildx create --name doze --driver
  docker-container --use`, ...)"); `/grpc` and `/session` say the same road. The buildx plugin is still not on
  this Mac (fetching it was refused to this session), so no build ran.
- **A pull that hung for ever**: a CDN connection over IPv6 stopped sending (no bytes for minutes) and the pull,
  and every later pull of the same image, waited on it. ureq has no per-read timeout; the transport now bounds the
  head to 60 s and a body to 30 min (`transport.rs`). For the authors of doze-oci: a per-read stall timeout and a
  retry of the blob would be better than either.
- **Wake stages**: a wake no start waits on (`dzc engine wake`, `docker images`) no longer runs its stage timing
  into the next start (that read as "uplink lease known (DHCP) 11,259 ms"; it was the time between). A start now
  counts itself before it wakes the VM.
- Tests: two flaky ones fixed. A container with "sleep after 0 s" could be put to sleep under a connection being
  carried (`sleep.rs`: in use now means skip the tick and look again in 0.5 s); the orderings property test now
  accepts a `--rm` container that removed itself between the list and the remove. 38 tests.

## Overnight: the head-to-head's findings (h2h dry run), in the coordinator's order

The h2h dry run used `target-h2h`, built at 18:58, before the fast relay and everything in "Pass 3 continued":
its port numbers (96 MB/s, 951 req/s) are the old relay's.

### 1. DONE: the soak's "unexpected EOF" (the warm-window deadline fired under a live daemon)

Cause: a daemon that exits leaves the helper a deadline (`hand_over`). The deadline was "now" whenever the policy
had none (a VM holding a running container, a VM not up yet, a window of "never") or one already past; the helper
then began a shutdown at once, which nothing cancels. The next daemon took the VM over, but cleared the deadline only
after agent-ready, `set-clock` and `engine-sockets`, too late, and connected to a guest already powering off: runs
in flight ended with "unexpected EOF", and the VM read "waking" when it should have been up.

Fixed three ways:
- `Helper::ensure` (`vmm.rs`): a daemon that finds a helper running takes its deadline away FIRST (admin
  `deadline null`, now synchronous on the helper's main queue and answering `stopping`); if a deadline had fired
  already, it waits for that VM to end (at most 20 s) and starts a new one, instead of connecting to a dying one.
- `hand_over` (`engine/vm.rs`): never "now". A VM that holds a running container, or whose window is "never", gets no
  deadline (the next daemon takes it over); one with no policy deadline gets a whole window; a deadline already past
  is moved to now + 10 s.
- `vmm.swift`: `deadline` answers `{"ok":true,"stopping":B}` once the change is made (it used to answer before).
- Test (`tests/life.rs`, `starts_across_a_warm_vm_deadline_left_by_the_last_daemon_all_work`): the fake VMM now acts
  as the helper (a passed deadline starts a shutdown that powers the guest off 100 ms later, whoever is connected;
  `ensure` claims). A daemon hands over, then two successive daemons run starts for 400 ms across a deadline 150 ms
  ahead and one 50 ms past. Without the claim in `ensure` it fails exactly as h2h did ("start 36 of round 1:
  unexpected EOF: the guest powered off"); with it, it passes. 39 tests.
- Real: 8 rounds of run / SIGTERM the daemon 1.5-3.5 s later (warm window 2 s, so some deadlines passed) / new
  daemon / 4 runs, and 3 more rounds by hand: no failure. One `docker run --rm alpine true` hung once (120 s, its
  exit never recorded: the engine kept it "running") in the first round after rebuilding the helper; not seen again
  in 9 rounds and 3 cold runs. Open: if it recurs, the agent's `exited` event for a process that ends in the first
  milliseconds after a fresh boot is where to look.
- Also: an idle reclaim no longer runs on a VM at about a fresh one's footprint (it was 99 MB -> 99 MB, 2 s of VM CPU,
  after every run on a just-booted VM).

### 23:37: stopped at the owner's request (the Mac's gateway drops); my VMs today

Stopped at 23:37: `daemon_beat.sh`, `heartbeat.py`, `which_side.py`, `split.py`; our daemon (SIGTERM) and our one NAT VM
(admin `stop`; it powered off at 23:37:46). Nothing of mine runs now. From here on, VMs only with `--no-net`.

What the logs show of my NAT VMs today (`/tmp/dze-501`; the engine's event log keeps wakes from 21:11 on, earlier
times are from the outputs of the runs):
- Through the day (before 21:11): `gates.py` (about 20 VM starts a run, spaced to one per 10 s since this
  afternoon), `ports.py` (10, spaced 10 s), `memory/tune.py` (3) and `measure.py` (several), the battery and the
  differential (a few each), in their own run directories (`/tmp/dzm-*`, `/private/tmp/claude-501/dzb*`) for the
  memory runs. Soaks kept ONE VM up throughout: 19:03-19:10, 20:28-20:34, 20:46-20:52, 21:01-21:07 (no VM restarts:
  KILLS=0 kills only the daemon, and the VM is taken over).
- From the event log, fresh VM boots: 21:18:35; 21:39:50; 22:09:45, 22:09:58, 22:10:01, 22:10:12, 22:10:16, 22:10:26,
  22:10:39, 22:10:42, 22:10:53 (the deadline-race test with a 6 s, then 2 s warm window: nine starts in 70 s, more
  than one per 10 s, my fault); 22:20:51, 22:20:55, 22:21:05, 22:21:10 (cold runs, `engine stop` between); 22:23:26,
  then that one VM stayed up until 23:37:46 (the heartbeat sweeps restarted the daemon, never the VM).
- On a 12-17 minute cycle: nothing of mine. The default warm window is 30 min (a VM idle that long stops). The
  heartbeat runs since 22:23 passed `--warm-secs 900` (15 min) but used the VM every few seconds, so it never
  expired. `/tmp/dzh-501` (19:02-21:54) is the head-to-head harness's, not mine.

### 2. Heartbeat: what removes the start penalty after 10-20 s of idle (not done; findings so far)

`docker run --rm alpine true`, median of 8 after 12 s with no run; load 6 to 12 throughout, so read loosely;
`--reclaim-idle-secs never` (files in `spikes/e0-containers/engine/heartbeat/`):

| Steady activity, once a second unless said | warm | after 12 s |
|---|---|---|
| none (five runs) | 31-53 | 95, 102, 111, 126, 126, 135, 143, 153 |
| helper: a stream-port round trip to the agent, every 0.5 / 1 / 2 s | 66 / 32 / 35 | 106 / 119 / 121 |
| daemon: an agent `stats` every 1 s (Kiri's balloon thread does this) | 31-34 | 117, 132 |
| daemon only (`curl /_ping` on the socket) | 59 | 144 |
| daemon and agent, no CLI (`curl` of `top`, of `stats`) | 34-37 | 105, 94 |
| daemon and helper (`dzc engine status`) | 29 | 98 |
| the docker CLI alone, its server elsewhere (`docker -H nowhere version`) | 40 | 100 |
| the docker CLI and the daemon (`docker version`) | 29 | **45** |
| the CLI, daemon and agent (`docker stats --no-stream`, `docker top`) | 29-58 | **54**, 74 |

What this says: a request from the host into the VM, by the helper or by the daemon, does not remove the penalty
(the coordinator's `docker stats` result is reproduced, but it is the `docker` CLI launched every second that does
most of it, with the daemon answering it). A Mac-side process woken each second keeps the penalty away; the VM side
alone does not. So the penalty looks like the Mac's (CPU idle states and process launch after idle), not the
guest's, and a heartbeat inside our helper or daemon does not buy it back at 1 Hz. Not yet known: why Kiri's after-idle
start is 37 ms with the same CLI (its daemon's own 1 Hz work is on the Mac side: worth testing a daemon-side busy
tick that does real work on the Mac, and Kiri's CPU and process layout, on a quiet machine). Built, off by default:
the helper's heartbeat (`DOZE_VMM_HEARTBEAT_MS`/`_OP`, admin op `heartbeat`; stream port only, never the control
port, whose single connection a new one would take from the daemon) and the daemon's (`--heartbeat-ms`). Both are off by default (a 2 s stream probe costs 0.02 % helper CPU, 0.15 % VM CPU, top's power 0.1, for nothing
measurable). Needs, in the morning, with one NAT VM or `--no-net`: the 60 s and 5 min rows, and a quiet run.
- 23:44: the coordinator's firmer instruction (leave pid 62436 running, stop no NAT VM) arrived after I had stopped
  it at 23:37:46 under the earlier one ("Stop ... anything else of yours that starts or stops VMs"). It stays
  stopped; I start no NAT VM. From now on every daemon of mine runs with `--no-net`.
- 23:58: read the freeze (no VM and no daemon started, stopped or restarted until 01:15; code, macOS tests and
  writing only). I stopped `pullbench.py` at once, because it restarts the daemon for each worker count; the daemon
  it had started (pid 72650, `--no-net --pull-workers 1`, no VM) is left running as it is. The pull benchmark
  resumes after 01:15.

### 3. Parallel pull (built; measured only serially so far)

`doze-oci`: `Puller::pull_parallel(reference, platform, workers, progress)` (`src/pull/parallel.rs`), additive:
the manifest is resolved as before; then the config and the missing layers, largest first, are fetched by `workers`
threads from one queue; the registry's token is shared between them (`get_shared`; `get` now uses it too); the
first error stops the queue (what was fetched whole stays). Progress is reported on the caller's thread and a layer
is reported fetched (or cached) only once every layer below it is, so the engine's converter, unchanged, converts
layer N while the layers above it still download. Test: `a_parallel_pull_fetches_largest_first_and_reports_layers_in_order`
(one worker shows the queue's order: config, then the larger layer; three workers; one token per pull; a second
pull reports both layers cached). The engine pulls with `Config::pull_workers` (4; `--pull-workers N`).

Serial baseline on this Mac at 23:57 (load 7, ECR, `pullbench.py`): postgres:16 23.8 s, node:22-slim 21.5 s.
Workers 3, 4 and 6: after 01:15.

### file-events (FSEvents on the bound directories): DONE in the engine, proven with the fake agent only

`engine/watch.rs`: one `notify` watcher (FSEvents) over the directories shared for bind mounts, made the set of shares
after each `share_binds` (also when every share was there already: a daemon before this one made it) and each
`unshare_unused`; paths gathered for 50 ms, sent as one `file-events` (more than 512 become their directories); never
wakes the VM. The earlier "no event seen" with a real container was the watch never being made when the share
already existed (fixed). Test `a_change_on_the_mac_under_a_bound_directory_is_told_to_the_agent` (a real temp
directory, the fake agent): passes; FSEvents' first report comes 1 to 6 s after the watch is made (a change in that
time can be missed; the test writes every 0.5 s until one is heard). With a real container (inotifyd in it): not yet
seen working; for after 01:15, `--no-net` (bind mounts need no network).

### Also tonight

- `engine/listen.rs`: the listeners moved out of `ports.rs` (500 lines -> 307 + 206).
- `--platform linux/amd64` through Rosetta: DONE. The helper shares Rosetta (tag `rosetta`) when macOS has it; a
  create with `--platform` and a local image of another architecture answers Moby's 404 ("image with reference ...
  was found but does not match the specified platform ..."), on which the CLI pulls that platform; the pull's
  one-minute shortcut no longer answers with an image of another architecture. With the CLI: `docker run --rm
  --platform linux/amd64 alpine uname -m` -> x86_64 and `apk` "compiled for x86_64"; then without `--platform`
  after an arm64 pull -> aarch64; flipped both ways four times. One failure seen in the first flip after the
  rebuild, not reproduced.

### For the morning (needs a VM; NAT ones only when the owner allows)

- With `--no-net` (allowed after 01:15): the pull benchmark (workers 3, 4, 6; `pullbench.py 1 3 4 6`); layers on
  the data disk vs the share (`layers/firstrun.py`, postgres:16 and node:22-slim after drop_caches); small-file
  writes with and without the data disk's `discard` (the agent mounts it `discard`: every delete sends a TRIM; a
  likely cause of the 2x; the agent author's change); file-events with a real container; the lost-exit hang
  (cold runs on a fresh VM).
- With one NAT VM: the published-port rows with h2h's own functions on this build (`h2hports.py`: first byte,
  req/s 8 at once, 64 MiB download; the h2h numbers were the old relay's), UDP and IPv6 again, the heartbeat's 60 s
  and 5 min rows on a quiet machine, the full final rerun (tests, battery, differential, replay, soak, ports, gates).
- Not started: Kiri-style continuous balloon (used + 256 MB, gradual shrink); `docker commit`; `docker build`
  (no buildx plugin on this Mac; its download was refused to this session).
