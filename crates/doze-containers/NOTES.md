# doze-containers: notes

The engine of Doze Containers: a standalone daemon (`doze-containersd`), its VM helper (`vmm/vmm.swift`, built as
`doze-vmm`) and a test client (`dzc`). It is not wired into the rest of Doze: nothing outside the containers crates
depends on it, and it touches no file of the doze CLI, the doze daemon, the app or doze-aws. Written 2026-11-29.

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
