# Summary for the owner (30 Nov, 15:40): where the engine stands

**The final clean run** (15:20-15:38, this build, agent 2f5f50516, daemon and helper at normal priority for the
measurements, load 4 to 8; outputs in `spikes/e0-containers/engine/out/final2/`):

| | result |
|---|---|
| Unit tests (doze-containers, doze-oci, proto) | 196 passed, 0 failed, 1 ignored (real FSEvents, run with `--ignored`) |
| Battery, 28 rows | **28 pass** (15:38 rerun; the run before it had a 429 rate limit from ECR on `pull`, and a registry push begun before the registry listened, now waited for) |
| Differential, 54 cases | 50 the same; differences: a port held on the Mac (our message), `--network container:` wording, `docker logs --tail 1` order of stdout and stderr lines (flaky), network inspect IPAM counts |
| Replay | ok |
| Soak, 10 min, 30 kills | ok: 27,760 runs, 0 failed; 10,219 port hits, 0 failed; 0 failed recoveries; daemon RSS 12-15 MB |
| Published ports, h2h's own functions | first byte 0.31 ms (95th 0.39); 8,221-8,592 req/s, 8 at once; 64 MiB at 4.1-4.3 GB/s |
| ports.py | relay 1 GiB 2.4-4.6 GB/s, 1,868 req/s; direct to the VM 6.4-8.1 GB/s, 3,864 req/s |
| Gates | **all pass**: zero processes idle; cold wake 260 ms (previous 286); warm run 25 ms; daemon RSS 8.8 MB; idle VM 93 MB; one postgres 250 MB; idle-warm after reclaim 130 MB; API calls without waking 0.03-0.06 ms |

**Against Kiri** (its h2h dry-run numbers; the head-to-head decides): ports ahead on requests/s (8,400 vs 6,719)
and download (4.1 GB/s vs 1.96), first byte 0.31 vs 0.23 ms; pull at the link's floor (equal to `curl` of the
same layers 4 at once); small files 6.4 ms per 1,000 against Kiri's 17 in the dry run; first run after a pull
198 ms against 137 (most of it the first mount of new layers).

**Built since yesterday:**
- registry, save/load, commit, build through buildx (docker-container driver) and compose `--build`;
- UDP and IPv6 ports, low ports without root, `--platform` through Rosetta, file events (FSEvents plus polling
  of small trees), detach keys;
- parallel pulls, the continuous balloon (off by default), the heartbeat (off: it did not remove the idle
  penalty).

**Fixed:**
- the warm-window race (the soak's EOF);
- lost and early exits, and a deadlock of my own;
- the exec hangs (input not attached, macOS shutdown after a half-close, exit code race, forgotten execs);
- layer files never reused under the same name;
- `--no-net` runs;
- harness scripts that killed other sessions' daemons.

**Open:**
- `--push` from the builder straight to the engine's registry (use `--load` and `docker push`);
- the idle start penalty (the Mac's side: a 1 Hz heartbeat in our processes did not remove it);
- FSEvents is slow on this Mac (fseventsd at 100 %).

**For the head-to-head on this build:**

```
cargo build --release -p doze-containers --target-dir target-h2h -j 4
python3 spikes/e0-containers/h2h/run.py --wait-idle --refresh-assets --product doze --out spikes/e0-containers/h2h/results/final
```

(`--refresh-assets` copies the assets with the helper and agent 2f5f50516 used here.)

---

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
| 5. The registry inside the engine | **not built** | `doze-oci-registry` needs request bodies streamed (a layer upload), and this server reads bodies into memory with a 16 MiB bound; then a push must convert layers and record the image. Not started |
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
- **`doze-oci-registry` served on `127.0.0.1:5050`** by the daemon (`--registry-port N|off`; `registry.rs`; the
  listener and the flag were removed on 2026-12-11: ECR is served by doze-cloud itself, and only the builder's
  relayed connections reach the registry now, `build/kit/registry.rs`), over the
  engine's own blob store: the engine now holds one `doze_oci_registry::Registry` and uses its `BlobStore` for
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
  layout (`repos/<sha256 of name>/blobs/<alg>.<hex>`), because `doze-oci-registry` has no public "link this blob"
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
- `doze-oci-registry`: a public way to link a blob the store already has into a repository (the engine writes the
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

## After c04e41f84 (00:20 to 01:15, code only, the freeze)

- **`docker commit`: DONE in the engine, with a fake-agent test; not yet run against a real container**
  (`engine/commit.rs`, route `POST /commit`).
  - The layer is a tar of what `changes` names: an added directory whole (what is under it is not listed again),
    a changed directory as itself only, a file as itself, a deletion as a `.wh.` whiteout. The contents come from
    `archive-get`, rewritten under the right parent (hard-link targets too).
  - The config is the image's, then the container's own create settings over it (Cmd, Entrypoint, Env,
    WorkingDir, User, ExposedPorts, Labels, Volumes, StopSignal), then `--change` (CMD, ENTRYPOINT, ENV, EXPOSE,
    LABEL, USER, WORKDIR, VOLUME, STOPSIGNAL; anything else is refused in Docker's words: "RUN is not a valid
    change command"). Author, comment, created and one history entry are added.
  - The manifest is the image's plus one uncompressed tar layer. It is adopted like a loaded image (the new layer
    converted), and the answer is 201 `{"Id":"sha256:<config>"}`. The container is paused while read when
    `pause` is asked (the CLI's default).
  - Limits: the layer is built in memory (a commit of a very large writable layer costs that much RAM); extended
    attributes are not carried; an untagged commit is kept under a hidden `committed@<digest>` name.
  - Test `a_commit_makes_an_image_of_the_writable_layer_with_the_changes_asked` (fake agent now answers `changes`
    and `archive-get` from a list).
- **Continuous balloon (Kiri's way), behind a setting, fake-VMM test; not measured** (`engine/balloon.rs`;
  `--balloon-continuous`, which also turns the idle reclaim off).
  - Every `balloon_tick_ms` (5 s) while the VM is up: the guest keeps what the containers use (agent `stats`)
    + 256 MB, never under 256 MB.
  - It shrinks 256 MB a tick and grows at once. A pressure event lets it all go and holds it so for 60 s.
  - Test `the_continuous_balloon_shrinks_in_steps_and_lets_go_at_once_under_pressure` (2048 MB guest: 1792,
    1536, ..., 256, then let go on pressure). To be measured against the idle reclaim with `--no-net` after 01:15.
- **doze-oci: a bounded retry of a layer fetch**, additive. Three attempts, 1 s then 2 s apart, only for the
  connection's errors (transport, timed out, reset, aborted, unexpected end, broken pipe), never for the disk's or
  the registry's (a power-cut test had slowed to 30 s retrying disk errors; back under 1 s). Test
  `a_layer_whose_connection_breaks_is_fetched_again_a_bounded_number_of_times` (two breaks pass, three fail,
  nothing half-fetched is kept).
  - The per-read stall timeout could not be added to doze-oci without changing `HttpResponse::body` to `+ Send`
    (not additive). It is in the engine's transport instead: `transport::StallGuard` reads the body on a thread and
    gives up with `TimedOut` after 60 s of silence (test in `tests/http.rs`), which the retry then takes.
- The real-FSEvents test is now `#[ignore]`: its first report took 2, 7, 9 and 15 s in four runs on this Mac
  (fseventsd at 90-105 % CPU all evening, other sessions writing). It passes with `--ignored`.
- Tests: doze-containers 42 + 1 ignored (under 1 s); doze-oci 16 pull tests; clippy clean on both.
- `docker load` of the older layout (`manifest.json`, `<id>.json`, `<id>/layer.tar`, several RepoTags): now tested
  (`an_archive_in_the_older_docker_save_layout_loads_runnable`). 43 tests + 1 ignored.
- **The waiting dial**: the dial road asks `wait_ms` (30 s) for a container the connection has just woken; the
  3 ms redial stays as the fallback for an agent without it. This uses the agent author's uncommitted `wait_ms`
  field in `doze-containers-proto` (they had already added `wait_ms: 0` to our two `Dial` calls). The fast road
  (TCP to the VM's address) still redials on a refusal: the waiting dial is the agent's, on vsock.

### For the morning: needs a NAT VM (exact commands; `source spikes/e0-containers/engine/env.sh` first)

- Published ports on this build, h2h's own functions: `python3 spikes/e0-containers/engine/h2hports.py`
- The ports script (wake cases, 1 GiB relay and direct, 2,000 small requests): `python3 spikes/e0-containers/engine/ports.py throughput`
- UDP and IPv6 again: the `docker run -p 18094:9999/udp` echo test in NOTES "Pass 3 continued", and `curl 'http://[::1]:PORT/'`
- The head-to-head: `python3 spikes/e0-containers/h2h/run.py --wait-idle --product doze --out spikes/e0-containers/h2h/results/final` (after `cargo build --release -p doze-containers --target-dir target-h2h -j 4`)
- Gates with their network stages: `python3 spikes/e0-containers/engine/gates.py`
- Battery rows that need the network (compose, pulls, registry push to a remote, testcontainers): `sh spikes/e0-containers/engine/battery.sh`
- Differential (network, volume, compose cases): `python3 spikes/e0-containers/engine/differential.py`
- Soak with 30 kills: `KILLS=30 python3 spikes/e0-containers/engine/soak.py 10`
- Heartbeat rows after 60 s and 5 min idle on a quiet machine: `LONG=1 python3 spikes/e0-containers/engine/heartbeat/heartbeat.py none@0 stream@1000`
- 00:55: the three code items are done (above); waiting for 01:15 for the --no-net runs; meanwhile a UDP relay test with the fake agent: `a_published_udp_port_carries_datagrams_both_ways_for_each_client` (two clients, two guest sockets, a 1,200-byte datagram whole, the port given back on exit). 44 tests + 1 ignored.
- 00:57: `a_port_published_on_every_address_answers_on_ipv6_too` (a connection to [::1] carried; 45 tests + 1 ignored).
- 00:57: `spikes/e0-containers/engine/night.sh` written: from 01:15, with --no-net only, the agent rebuilt from HEAD, then pullbench, firstrun, smallfiles, a real file-events check, a real commit check, the lost-exit reproduction (200 cold runs, 10 s apart); outputs in out/night/.

## After 01:15 (`--no-net` only)

- 01:16: the test assets' agent rebuilt from HEAD (ebc0c35e9; the agent author's `wait_ms` and `trim` work is not
  committed yet, so it is not in it).
- **Pull benchmark (A), 01:16-01:18, load 5.5, ECR, `out/night/pull.out`:**

  | workers | postgres:16 | node:22-slim |
  |---|---|---|
  | 1 (serial) | 22.0 s | 11.1 s |
  | 3 | 20.1 s | 9.3 s |
  | 4 (default) | 21.6 s | 9.1 s |
  | 6 | 19.8 s | 8.4 s |

  Parallel fetching takes off 10-25 %, not the 33 % to Kiri's 15.2 s. So the fetches are not what the pull waits
  on. The pull now logs how much of it is conversion (`pull <ref>: N s in all, M s of it converting`), to see
  whether the EROFS conversion, which runs on one thread and in layer order, is the rest. Next: that number, then
  converting each layer on its own thread as soon as it and those below it are whole.
- **Found: with `--no-net` every `docker run` failed** ("this machine has no interface that leads out, so there is
  nothing to make rules about"): the engine sent the guest firewall rules for a VM with no network device. Now it
  sends none (`net.rs`, `firewall`); bridges still join containers (a run gets 172.17.0.3 on eth0).
- `tests::net::a_published_port_is_carried_to_the_container_and_given_back_when_it_exits` failed once while a
  release build ran beside it (the listener not closed in time); not in the next four runs.
- **A, why the pull is not faster: it is at the network's floor.** Back to back at 01:27 (load 4.4): `curl` of all
  13 layers of postgres:16, 4 at once, took 19.9 s; our pull took 19.2 s (of which 1.5 s converting; node:22-slim
  12.6 s, 0.7 s converting). One `curl` of the largest layer (118 MB) ran at 10.8 MB/s. The Wi-Fi gives what it
  gives, minute to minute: the h2h's 22.6 s against Kiri's 15.2 s were taken at different times. Parallel fetch
  helps when the link is not full (10-25 % above); conversion is 7 % of the pull and runs while later layers still
  download. DONE as far as this Mac's link allows; to be compared with Kiri back to back in the morning.
- **B, layers on the data disk instead of the share: no gain, the share stays.** `layers/firstrun.py` at 01:21
  (load 5.5), each run after the guest's caches were dropped, timed inside the container:
  - postgres:16 `postgres --version`: share median 13 ms, data disk 14 ms.
  - node:22-slim `node -e 0`: share 28 ms, data disk 26 ms.

  Our first run right after a fresh pull, now (01:25, load 4.4, `docker run --rm --entrypoint sh IMAGE -c true`,
  whole CLI time): postgres:16 198 ms, then 61 and 60 ms; node:22-slim 44, then 30 and 29 ms. The h2h's 813 ms was
  the old build. The ~140 ms first-run extra is the first mount of the new layers. Not done: the same first run on
  Kiri back to back, and the boot-time layer-disk variant (not worth it at these numbers).
- **5, small-file writes: not reproduced as 2x.** `layers/smallfiles.py` at 01:21 (load 5.4), 1,000 x 1 KiB
  files, 100 to a directory, timed inside (Python):
  - named volume: 9.3 ms;
  - container layer: 9.5 ms;
  - tmpfs (the floor): 6.5 ms.

  The data disk is mounted `discard,data=ordered,commit=5,...` (the agent's change to drop `discard` is not
  committed yet: deletes are not in this measurement). The h2h's 33 against 17 ms used node with the old build on
  a busy machine: to be compared back to back with Kiri.
- **`docker commit` against a real container: DONE** (`night_commit.py`, 01:23).
  - A directory and a file added, a symlink, `/etc/motd` changed, `/etc/issue` deleted; `-a`, `-m`,
    `-c 'ENV MADE=yes'`, `-c 'CMD ["cat", ...]'`, `-c 'EXPOSE 8080'`.
  - The new image runs its CMD ("hello"), keeps the symlink, the change and the deletion, and has MADE=yes,
    8080/tcp, 2 layers.
  - `docker history` shows "docker commit made by night_commit".
  - Found and fixed: `docker image inspect` showed Author and Comment empty (now from the config and its last
    history entry).
- **file-events with a real container: NOT working tonight**; the cause looks like the Mac's FSEvents, not the
  wiring. With inotifyd in a container on a bound Mac directory, five edits were not heard in 20 s each. The
  daemon logged that it watched the directory, and never "paths told": FSEvents delivered nothing. The
  real-FSEvents unit test, which passed 4 of 4 earlier (2-15 s), now fails (nothing in 20 s). fseventsd has been
  at 90-105 % CPU all evening with little else running. To retry on a quiet machine; a polling fallback for small
  trees is an option if FSEvents stays unreliable.
- **The lost exit: reproduced, explained, fixed with a test that fails without the fix.**
  - Reproduced: `lostexit.py 200` (01:27-02:01, `--no-net`, a fresh VM before each run, 10 s apart): 1 hang in
    200 (run 27 at 01:32:34: `true` exited, the engine kept the container "Up"). Cold run median 118 ms, 95th
    476 ms.
  - Cause: the agent's `exited` event can arrive before the start that made the process has recorded it (phase
    and ticket). The exit was then taken for a stale one and dropped.
  - Fix: such an exit is kept by its ticket (`exits.rs`, `keep_early_exit`; at most 64), and the start takes it
    as soon as it has recorded the process (`start.rs`, `after_started`).
  - Test: `a_process_that_ends_before_its_start_is_recorded_still_exits`. The fake agent can now end a process
    before answering `start` (`ends_at_once`), and a stream opened after its process ended is at its end. 50
    starts all exit; without the fix it fails. 46 tests + 1 ignored.
- 02:38: 200 cold runs again with the fix: 0 hangs (median 259 ms, 95th 292 ms, load 2-5; the earlier run's median was 118 ms, a difference to look at).
- 03:2x: the flaky `a_published_port_is_carried...`: may_exit waits on `busy`, which the relay's thread releases a moment after the client sees the end; the test now waits for it (6 of 6 runs pass). A woken container's connection now goes by the agent's waiting dial (`wait_ms` 30 s); the fast road is for awake ones; both 3 ms redials are gone. Assets' agent rebuilt at acc63c6e9 (03:13).
- **5, small-file writes, measured as h2h measures them (node `fs.writeFileSync`, 1,000 x 1 KiB, 100 to a
  directory, timed inside node by `docker exec`), 03:19, load 3.9, `--no-net`, agent acc63c6e9 (no `discard`):**

  | | named volume | container layer | tmpfs (floor) |
  |---|---|---|---|
  | default seccomp | 6.4 ms | 6.7 ms | 4.1 ms |
  | seccomp=unconfined | 5.4 ms | 6.4 ms | 4.3 ms |

  The h2h row (33 ms against Kiri's 17 ms) is not reproduced on this build: we write 1,000 files in 6.4-6.7 ms.
  The number does not include a container start (node times its own loop). Our seccomp filter costs at most
  1 ms here. What was different in the dry run: the old build, the old agent, and a busy machine. To be confirmed
  back to back with Kiri.
- **Found and fixed on the way: an exec that ended at once could be left "running".** The agent's `exited` for an
  exec, handled on the events thread, could come before `exec_start` marked the exec running. Then it was marked
  running after its exit, and held the VM. Now `exec_began` marks it running only if no exit has been seen. One
  `docker exec` hung in the run before the fix (03:16, in the container layer); none in 30 after.
- The cold-run median in the second `lostexit.py` (259 ms) against the first (118 ms): the first run's `dzc engine
  stop` did not always leave a stopped VM (a daemon restart between runs), so many of its "cold" runs were warm.
  259 ms matches the calibrated wake (`wakes_in_ms` about 270 ms).
- 12:56-13:04: the battery from 03:21 had hung 9 h at `docker exec web nginx -v`: when an exec's output ended, the client's connection stayed open (a thread still read the client's stdin), so the CLI waited for ever. Now the bridge closes the connection both ways when the output ends, as Moby does. 40 `docker exec nginx -v` in a row: no hang; `echo hi | docker exec -i cat` works.

## Morning (30 Nov): the final pass

### 1. `docker build`, road (a): blocked by one agent fix; the engine side is done up to it

- **BuildKit's image without Docker Hub:** `public.ecr.aws/vend/moby/buildkit:buildx-stable-1` (a mirror on ECR
  Public; `ghcr.io/moby/buildkit` refuses anonymous pulls, MCR has no such tag). Given to buildx as
  `--driver-opt image=...`.
- **Found and fixed:** `docker cp` into a container that was created and never started failed ("Could not find the
  file in container"). buildx copies its config into the builder before starting it. The engine now prepares the
  container's root in the guest for file operations (`prepare_root`, shared with the start).
- With that, `docker buildx create --name doze-engine-builder --driver docker-container --bootstrap` gets as far as
  a running buildkitd ("running server on /run/buildkit/buildkitd.sock" in its log). buildx then reaches it by
  `docker exec buildctl dial-stdio`, which **the agent refuses: "starting the process: clone3: Resource busy (os
  error 16)".**
- **Cause (agent):** buildkitd's entrypoint moves itself into a child cgroup (`/init`) and enables controllers in
  the container's cgroup. cgroup v2 then refuses new processes in that cgroup (EBUSY on `CLONE_INTO_CGROUP`).
  runc, in Moby, falls back to the cgroup of the container's first process.
- **Reproduction for the agent's author** (no BuildKit needed):

  ```
  docker run -d --name nest --privileged alpine sh -c 'mkdir -p /sys/fs/cgroup/init && echo $$ > /sys/fs/cgroup/init/cgroup.procs && echo +pids > /sys/fs/cgroup/cgroup.subtree_control; sleep 1000'
  docker exec nest echo exec-ok
  ```

  Ours: "unable to upgrade to tcp, received 500". Colima: "exec-ok", in cgroup `0::/init`.
- Until the agent places such an exec in the cgroup of the container's first process when the container's own
  cgroup has controllers enabled, no `docker buildx build` runs, so the four build rows, cache timings and
  `compose up --build` wait for it. The legacy `/build` answers 501 naming buildx.
- **Road (b)** (the default `docker` driver through `/grpc` and `/session`): not worth it now. `/grpc` could be
  bridged to a buildkitd in a container. But `/session` is Moby's own session manager, which would have to be
  rebuilt here, and road (a) needs only the agent fix above.
- The builder and its state volume were removed (`docker buildx rm`). buildx's "current" for our socket was not
  set (`--use` was not given).

### 2. Published ports on this build: DONE, ahead of Kiri on two of three rows

h2h's own functions (`h2hports.py`), 13:12, load 2.9 to 3.5:

| | this build | h2h dry run, our old relay | Kiri (h2h dry run) |
|---|---|---|---|
| connect to first byte (100) | median 0.32 ms, 95th 0.36 | 1.89 ms | 0.23 ms |
| requests/s (2,000, a connection each, 8 at once) | 9,130, 8,880, 8,758 | 951 | 6,719 |
| 64 MiB download | 4,139, 3,840, 5,961 MB/s | 96 MB/s | 1,955 MB/s |

First byte is 0.09 ms above Kiri's dry-run number (taken at another time, on a busier machine): to be compared back
to back by the head-to-head.

- **Open: one more `docker exec` hang**, in this run's `docker exec ... sh -c 'ip ... | sed ...'`.
  - The daemon held the client's connection on two descriptors, with only the exec's stdin thread alive. The
    connection's own thread had returned, which should have shut the connection down both ways (`Closing` on drop,
    and now `close()` at the end of `bridge`).
  - Killing the CLI released it. The same command 5 times more and 40 `nginx -v` did not hang.
  - Not understood yet. The next step is a log line at the end of `bridge` (output ended, connection shut down),
    then catching the next one.

### 3. Detach keys and `dzc launch --docker-socket`: DONE

- `detach.py` (the real CLI in a terminal, 13:16): `run -it`, `attach` and `exec -it`, each with the default
  `ctrl-p,ctrl-q` and with `--detach-keys ctrl-a,x`. All six: the CLI ends 0.1 s after the keys, and the
  container is still running.
- Through `attach`, input reaches the shell and its output comes back (`touch` made the file, `marker-2` printed).
  In `detach.py` the attach rows' own output check reads too early: that is the script.
- `dzc launch --docker-socket` starts the engine if needed and prints `unix:///tmp/dze-501/docker.sock`, so that
  `export DOCKER_HOST=$(dzc launch --docker-socket)` works; `docker version` through it answered.

### 4. file-events with a real container: DONE; FSEvents is slow here, so small trees are also polled

- With a real container (`night_fileevents.py`, inotifyd watching a bound Mac directory, 13:17): edits were heard
  after 3.0, 4.6, 5.2, 5.5 and 10.3 s. FSEvents was slow; fseventsd at 100 % CPU.
- **Found and fixed: a feedback loop.** The agent raises an event by creating and removing `.doze-file-event` in
  the directory. That change went out through the share, FSEvents reported it, and the engine told the agent
  again, for ever (inotifyd showed the pair repeating). The marker is now never told back (`is_marker`).
- **Polling fallback** (`watch.rs`, `poll`): a bound tree of at most 1,000 entries is also walked every second
  while the VM is awake, and what changed (mtime or size, or gone) is told at once. A larger tree relies on
  FSEvents alone.
  - Edits heard after 1.1, 0.1, 0.9, 1.0, 1.0 s.
  - Its cost (13:23, load 4.3): the daemon used 0.02 % CPU with a container running and nothing bound, and 0.82 %
    with a 1,919-entry tree polled each second. The bound was then halved to 1,000 entries, so about 0.4 %, only
    while a container with a bind runs.
- The real-FSEvents unit test passes again (2 of 2).

### 5. The full clean rerun: found two things in the first pass (13:25-13:44), fixed, run again

- `docker save`, `docker rmi`, `docker load`, `docker run` of a committed image (the battery's new image-ops row)
  failed: "mounting the layer /layers/<chain>.erofs as EROFS: No such file". The rmi removed the layer file; the
  load made it again under the same name within a second. The guest's virtio-fs still had the old lookup; a run a
  minute later worked.
  - Fix: the engine asks the guest to prepare the root again, every 200 ms for up to 2 s, while it answers "No
    such file" (`prepare_root`). Save/rmi/load/run three times: all ran.
  - For the agent's author: the layers share could be looked up again on a miss (a zero negative-entry timeout).
- `h2hports.py` stopped on nginx's first, empty answer while it started; its warm-up now waits that out.
- Second pass of the rerun (13:46-14:05). Two problems found, both in the harness:
  - **The scripts killed and counted every Doze daemon and helper on the Mac**, not only ours: `gates.py`
    (`pkill -f doze-containersd`, and the "zero processes when idle" gate counted another session's helper,
    `/tmp/dzg-501`, and failed on it), `soak.py` and `battery.sh` (`pkill -f doze-containers[d]`). Other
    sessions' daemons (h2h's `/tmp/dzh-501`, the guest author's `/tmp/dzg-501`) may have been killed by my runs
    today. All now match `--run $DOZE_CONTAINERS_RUN` only.
  - **The soak's "running 1" was a container the battery left behind.** Its build rows ran `docker buildx build`,
    which made buildx's default builder container `buildx_buildkit_default`. It could not start BuildKit (the
    agent's exec EBUSY above). The battery now removes it and its volume on exit.

### Afternoon (15:00): the owner's order — layer names, the exec hang, then builds and the rerun

- **A deadlock I had introduced, found in the third rerun: fixed, with a test that fails without the fix.**
  - At 14:21 `gates.py`'s `dzc run --rm alpine echo hi` hung for 41 minutes. The daemon's `control-op` thread
    was waiting on a mutex for ever.
  - Cause: the early-exit fix (02:05) took the exit inside the start. The start holds the container's lock, and
    an exit of a `--rm` container removes the container, which takes that lock again.
  - Fix: the early exit is taken on a thread of its own, as an exit from the agent is.
  - Test: `a_removed_on_exit_container_whose_process_ends_before_its_start_is_recorded_is_removed` (20 `--rm`
    starts whose process ends before the start is recorded). It fails without the fix ("never happened: it is
    removed") and passes with it. 47 tests + 1 ignored.
  - The third rerun's soak passed (26,000+ runs, 30 kills). Its h2hports and gates rows are void (this hang).
- **Niced daemons:** every measurement of mine since 29 Nov was taken with the daemon and helper started from a
  niced shell. That is `nice -n 10`, plus zsh's BG_NICE (+5) for background jobs: nice 5 to 15. This covers the
  soaks, ports.py, h2hports.py, gates.py, the heartbeat and pull benchmarks, firstrun, smallfiles and lostexit.
  From here on, measurements start the daemon with `renice 0` on it and its helper.
- **1. Layer names: DONE (the clean fix), the 2 s retry is gone.**
  - A converted layer's file is now `<chain>.<8 random hex>.erofs`, never a name used before. Its name is kept in
    the image record (`LayerRecord::file`, saved with the images). Records from before keep `<chain>.erofs`.
  - A conversion reuses a file of the same chain only while it exists: another image's, or one a pull cut short
    left.
  - A container records the files its root was prepared with (`ContainerRecord::layer_files`, written before the
    guest is asked). A layer file is removed only when no image and no container record names it.
  - `prepare_root` asks the guest once (the retry loop is removed).
  - Unit test `a_layer_converted_again_gets_a_new_name_and_a_prepared_container_keeps_its_file`:
    - a converted layer's name is not `<chain>.erofs`;
    - removed with its image, then pulled again: a new name, the old one gone;
    - a prepared container keeps its file with no image naming it, and the file goes with that record.

    48 tests + 1 ignored.
  - Real, 15:09, agent 2f5f50516, daemon and helper at nice 0: a committed image saved, `rmi`'d, loaded and run,
    three times in a row, with another nginx container running throughout. All three ran ("loaded-run-N: x").
- **2. The exec hang: caught, explained, fixed.** `exec_stress.py`: 2,000 `docker exec`, 8 at a time, of seven
  kinds. An exec over 10 s leaves the daemon's stacks, trace lines, descriptors and the container's processes in
  `out/exec-hangs/<n>/`. The daemon was run with `DOZE_CONTAINERS_TRACE_STREAMS=1`: each hijacked connection's
  hijack, half-closes and close are logged.

  | build, 15:10 to 15:16, load 4.6 to 6.8, daemon at nice 0 | hangs | wrong answers |
  |---|---|---|
  | before: exec records forgotten at random past 256; reads bounded | 0 | 779 of 2,000 ("No such exec instance"; exit code 0 for `exit 3`) |
  | the read bound taken away (`DOZE_CONTAINERS_UNBOUNDED_READS=1`) | 6 (plain, `-i` closed at once, big, 3 exit codes) | 43 (exit code 0 for `exit 3`) |
  | after the fixes below, the bound taken away | 1 (`-i` with stdin closed at once) | 0 |
  | **after the fixes below (as shipped)** | **0** | **0** |

  Causes, from the evidence:
  1. **An exec made without `AttachStdin` still took the client's input.** The agent's stream stays open until
     its input ends. A client that attached no input never half-closes, so the stream waited for ever. A hung
     exec's "output ended" line came 13 s later, only when the CLI was killed. Now such an exec's input is
     closed at once, as Moby gives it /dev/null (`AttachStdin` kept per exec).
  2. **macOS does not end a Unix socket for the peer when `shutdown` is called after the peer's half-close.** It
     fails with ENOTCONN and the peer reads nothing while another descriptor is open (`python3` check:
     "shutdown(SHUT_RDWR) after the peer's SHUT_WR: error 57 | peer sees EOF: no"). So no read of a hijacked
     connection blocks without a bound any more: one second, and once the connection is closed the reader ends
     and lets its descriptor go (`split_hijacked`, `Bounded`). This also follows the agent author's rule.
  3. **The exit code was asked for before it was recorded.** The end of the output is now sent only once the
     exit code is known (at most 2 s), so `docker exec ... exit 3` gives 3.
  4. **Exec records were forgotten at random past 256.** HashMap order: 40 % of 2,000 got "No such exec
     instance". Now the oldest finished go first, never one made in the last minute. Test
     `an_exec_that_just_ended_is_still_known_among_hundreds` fails without the fix.

  The test `a_client_that_half_closed_first_sees_the_end_when_the_server_closes` holds the shipped behavior for
  the half-close case. It does not fail without the bound: in the test the reader sees the client's end itself.
  The deterministic failing test for the hang is the stress run above. 50 tests + 1 ignored.
- **3. `docker build`, road (a): DONE** on the agent at 2f5f50516 (its exec now goes into the cgroup of the
  container's first process). 15:17-15:20, load about 5, daemon at nice 0.
  - **Builder:** `docker buildx create --driver docker-container --driver-opt
    image=public.ecr.aws/vend/moby/buildkit:buildx-stable-1 --bootstrap`: up in 2.5 s.
  - **Multi-stage build:** a cache mount (apk), a secret, a static C binary, `--load` through `images/load`.
    Cold 17 s; warm with the last COPY changed 1 s (5 steps CACHED). The image runs ("hello from a multi-stage
    build"), and the secret was seen in the build ("secret-seen").
  - **`--output type=local`:** wrote the binary to the directory.
  - **`--push` to the engine's own registry from the builder: not done.** The registry listens on the Mac's
    loopback, and from the guest `host.docker.internal:5050` is refused. Decided for now: `--load`, then
    `docker push localhost:5050/...`, which works ("Layer already exists": the push copies nothing) and runs
    after a pull back.
  - **`docker compose up --build`** on the S2 project with `api` built again (`compose/build.yaml`,
    `BUILDX_BUILDER=doze-engine-builder`): 6 s, all three services healthy, api printed "built".
  - **Road (b)** (the default driver through `/grpc` and `/session`): not worth it now, as said above.
  - The battery's four build rows are now real tests (legacy answered with buildx named, builder created, `--load`
    and run, `--output type=local`).

## 30 Nov evening: the flushes on a run's path (from the idle investigation)

A full flush (`write_durably`: `F_FULLFSYNC` of the file and its directory) costs about 8 ms on this Mac, a
`sync_dir` about 4 ms (`spikes/e0-containers/idle/fullfsync.py`, README).

**Taken off:**
- **A `--rm` container's record** is written only unflushed (`<id>.run`), at create and after. Its removal needs no
  directory flush (`Store::put_container`, `remove_container`, `soft_only`). The store's open now accepts a
  container that exists only as a whole `<id>.run` with `auto_remove`, and removes a torn one, so it never lists a
  half-made container. A power cut may lose only the `--rm` container.
  - Test `a_power_cut_anywhere_in_a_removed_on_exit_run_loses_at_most_that_container`: a cut at every disk
    operation of a run that pulls, creates an ordinary container, then creates, runs and removes a `--rm` one. The
    store opens; it lists only "kept" or a whole "brief" (`--rm`); an acknowledged "kept" is never lost; the engine
    pulls and creates after it. 51 tests + 1 ignored.
- **The wake calibration** (`calibration.json`) was flushed under the engine's lock at every wake (about 8 ms on
  each cold wake) and after each reclaim. It is now written whole without a flush (`state::write_soft`): it is a
  measurement.
- **The lease cache** (`uplink.json`) is written without a flush: a cache; after a power cut the next boot waits
  for DHCP once.

**Kept, because the state promises it:**

| Path | Flush | Cost | Why it stays |
|---|---|---|---|
| `docker create`/`run` (not `--rm`) | the new record | ~8 ms | an acknowledged create survives a power cut |
| `docker stop` | the record (`user_stopped`) | ~8 ms | after a crash, `unless-stopped`/`always` must not restart what the user stopped |
| `docker rm` (not `--rm`) | the directory | ~4 ms | a removed container must not come back |
| rename, update, network connect/disconnect, a service's sleep | the record | ~8 ms each | user actions whose result must survive; not on a run's path |
| any event | `events.seq` every 4,096 events; the log's compaction every 2,048 lines | ~8 ms, amortised | event numbers never repeat across a power cut |

- Without a flush already: start, exit, restart counts, exec (memory only), endpoints and published ports
  (`net.run`).
- A pull flushes its layers and `diffids.json`; that is not on a run's path.

**Measured (17:16-17:21, load 2.8 to 3.8; daemon and helper at nice 0).** The idle investigation's instance and
harness were used (`bench.py` and `split.py` through its proxies). "Before" is HEAD 30244aa56, built from
`git archive`; "after" is this tree. Each was run as `target-idle`'s binaries for its run, and the original was put
back afterwards.

| `docker run --rm alpine:3.20 true` | before | after |
|---|---|---|
| warm, median of 10 (worst) | 38 ms (50) | **22 ms** (24) |
| after 12 s idle, median of 10 (worst) | 102 ms (146) | **50 ms** (156; the CLI's own launch varies by tens of ms, see the idle README) |
| engine: first connect to last byte (median) | 24.4 ms | 20.3 ms |
| engine: start request to wait's answer (includes the removal) | 12.4 ms | 10.1 ms |

`create` timed straight on our socket (15 each, no CLI, no proxy): **0.14 ms with `AutoRemove`**, 8.0 ms without
(the flush that stays for an ordinary create). The proxied split's "create request to its answer" (8.2 -> 7.3 ms)
also counts the CLI's own image inspect before the create.

## 30 Nov evening: cold start against Kiri (unfinished; stopped for the final head-to-head)

`cold.py`: a cold `docker run --rm alpine:3.20 true` with the VM stopped before each run, 10 per variant, the
daemon and helper at nice 0, one VM start per 10 s. Load 2.3 to 3.6 (17:29-18:38). Medians in ms:

| variant | total | kernel booted -> agent ready | helper started | process started |
|---|---|---|---|---|
| base: 4 CPU, 2 GB | 304 | 186.4 | 15.4 | 3.0 |
| + `rcupdate.rcu_expedited=1` | 303 | 181.4 | 17.3 | 3.0 |
| + `swiotlb=noforce` | **271** | **175.4** | 18.9 | 4.0 |
| + both | 298 (one run hung 30 min: see below) | 182.4 | 17.7 | 4.0 |
| 2 CPU, 1 GB | 296 | 186.8 | 17.4 | 4.0 |
| 2 CPU, 1 GB, + both | **257** | **171.1** | 18.1 | 4.0 |

- Every other stage was under 1 ms: clock and list, DHCP (the cached lease), bridge and firewall, prepare.
- The rest of the total (about 90 ms) is the CLI, create, attach, wait and removal.
- **The kernel's boot to the agent's first answer is 60 % of a cold run.** Kiri boots with `rcupdate.rcu_expedited=1
  swiotlb=noforce quiet loglevel=0`, 2 CPUs and 1 GiB. It does not boot from a saved state, and its DHCP runs
  in the agent's poll loop, not before the agent answers (read in its source, not copied).
- **Kept:** the helper boots with `swiotlb=noforce` (`vmm.swift`; the helper is rebuilt in `out/assets`). It was
  the best single option, and Kiri uses it for the same reason: virtio devices address all memory.
  `DOZE_VMM_CMDLINE_EXTRA` adds kernel options for experiments.
- **Not changed, noted:**
  - `rcu_expedited` did not help on its own here.
  - 2 CPUs and 1 GB together with both options was the fastest (257 ms). It changes what a user's containers
    get, so it is a decision for the owner. The balloon would make the memory size matter less; this was not
    measured.
  - The differences are 10 to 30 ms on runs that vary by ±40 ms at this load. They need a quiet machine.
- **One run of the "both" variant hung for 30 minutes** (1,800,516 ms). It was not investigated: the run was
  stopped for the head-to-head.
- **Not done** (the owner's head-to-head needed the machine):
  - item 2, the engine part after 20 s idle at n = 10;
  - item 3, the first run of postgres:16 after a pull at n = 10. Layers are mounted per container with EROFS
    `directio`, and the first mount reads through virtio-fs;
  - item 4, the postgres peak footprint at n = 3;
  - any overlap of the helper's start with the daemon's preparation.

## 1 Dec, 03:30-04:00: the final head-to-head's findings (partly done)

- **2. Restart with a published port: FIXED.**
  - Reproduced: `docker restart -t 2` of an nginx with `-p` failed 9 of 20 ("failed to bind host port").
  - Cause: `stop` returned when the container was down, but its listeners were let go only after that (the exit
    told its waiters first; the listener's thread had not dropped its socket yet).
  - Fix: the exit lets the ports go before it tells waiters. `close_ports` waits until each listener's thread has
    dropped its socket (`released`). `stop` waits for the ports too (`holds_ports`).
  - Test: `a_container_with_a_published_port_restarts_fifty_times`, fake agent. It failed at restart 0 before
    the `stop` change and passes after.
  - Real: 50 restarts, 0 failed; the port answers 200. 52 tests + 1 ignored.
- **1. Published ports collapse: diagnosed, not fixed (no change kept).**
  - Reproduced with h2h's own `_rps` (`portstress.py`): 9,104, 9,111, 9,038, 9,122, then 1,916, 91, 112, 485
    req/s, with 10 s stalls. Our descriptors (19) and threads (11) do not grow.
  - The Mac then holds ~3,600-8,700 sockets in TIME_WAIT on the listener's address. A no-linger close at the end
    did not remove them: the socket is already in TIME_WAIT before the close.
  - Kiri's source names the cause: every connection over the VM's NAT network is a flow in the Mac's packet
    filter. Its state table holds 10,000 entries and keeps each up to 90 s after close; once full, the Mac
    drops new SYNs. Kiri sends a burst of 512, then 32 a second, over NAT, and the rest over vsock.
  - The same budget here sent the rest by our `dial` road, which ran at only 194-197 req/s with stalls. So it was
    reverted.
  - Needed: a `dial` road that takes thousands of connections a second (today each connection is an agent call
    plus a stream connection through the helper), then the NAT budget.
- **3. Memory after a heavy workload: the balloon no longer gives memory back; not fixed.**
  - `afterpg.py` (postgres:16 with 300,000 rows, then removed), daemon at nice 0: the footprint stayed 316 MB
    from 0 to 120 s, VM awake.
  - The reclaim ran ("316 MB -> 316 MB"). The guest does inflate the balloon (`nr_balloon_pages` 491,520), yet
    the Mac's footprint does not fall.
  - The same without `swiotlb=noforce`: 299 -> 303 MB, so not that option.
  - On 29 Nov the same reclaim gave 250 -> 130 MB. What changed since then is the agent (now 2f5f50516: periodic
    trim instead of `discard`, and other changes) and the data disk's use.
  - Not found yet. A VM sleep after 60 s (Kiri's default) would bring the memory back regardless. Not changed:
    it costs a cold start (~260 ms) for every start after 60 s idle, which is the owner's trade.
- Not started: 4 (the engine part after 30 s idle), 5 (the first postgres run at n = 10), 6 (one sleeping-container
  first byte timed out).

## 1 Dec: the classic builder (`POST /build` without BuildKit)

Why: the final head-to-head's `build-legacy` (`DOCKER_BUILDKIT=0 docker build` of `s2/api`) failed here and passed
on Kiri and Podman. buildx with the docker-container driver stays the recommended road.

**Built** (`src/build/classic/`, routed from `docker/mod.rs`): Moby's classic builder with what the engine has.
- Our own Dockerfile parser (`dockerfile.rs`): parser directives (`escape`, `syntax`, `check`), continuations with
  the escape character, comments and empty lines inside a continued instruction (with Moby's warning), flags,
  JSON and shell forms, every instruction's argument checks in Moby's words, "unknown instruction: FOO (did you
  mean FROM?)". 429 Dockerfiles found on this Mac (Go module cache) read; the 27 that do not are heredocs (refused
  by name), BuildKit-only flags (`ADD --checksum`), files that are not Dockerfiles, and one broken for BuildKit too.
- The shell lexer (`words.rs`): `$V`, `${V}`, `:-`, `-`, `:+`, `+`, `:?`, `#`, `##`, `%`, `%%`, quotes, escapes, word
  splitting for EXPOSE. `.dockerignore` and `filepath.Match` (`ignore.rs`), Moby's `patternmatcher` rules.
- Instructions: FROM (stages, `AS`, `--platform`, scratch, a previous stage, the ONBUILD triggers of the base), ARG
  before and after FROM (meta args, defaults, `buildargs`, the unused-args warning; BuildKit's platform args are
  given too), ENV, LABEL, WORKDIR (its directory made as a layer), USER, RUN (shell and exec form, SHELL), CMD,
  ENTRYPOINT (resets a CMD of the base), EXPOSE, VOLUME, STOPSIGNAL, HEALTHCHECK, ONBUILD, MAINTAINER, SHELL, COPY
  and ADD (context, `--from=<stage|index|image>`, `--chown` with names from the image's `/etc/passwd` and
  `/etc/group`, `--chmod`, wildcards, a local tar, tar.gz or tar.zst unpacked by ADD), the query's `labels` as LABEL
  steps, `target`, `nocache`, `pull`, `rm`, `forcerm`, `q`, `platform`, `networkmode`, `buildargs`.
- RUN is a container (create, attach, start, wait, `docker commit`'s layer); COPY, ADD and WORKDIR make their layer on
  the Mac (`copy.rs`) from a tree of the image read from its layers (`tree.rs`, whiteouts and opaque directories as
  overlayfs has them, symlinks followed inside the root), so `FROM scratch` stages need no container.
- Each step is an image named `doze-build-cache@<manifest>`: hidden from `docker images` (shown with `-a`), named
  `<none>` for clients. The cache (`cache.rs`, `state/build-cache.json`, unflushed) keys a step as Moby does: the
  parent image and the `#(nop)` line, the `|N args` and argv of a RUN, `COPY file:<checksum> in <dest>`.
- Beyond Moby's classic builder, which refuses them: `RUN --mount=type=cache|tmpfs` (a tmpfs for the step),
  `type=secret|ssh` (left out; `required=true` fails: the legacy API carries no secrets), `RUN --network`,
  `COPY --chmod`. That is what makes the battery's `s2/api` build (Moby's says "the --mount option requires
  BuildKit").

**Refused by name:** heredocs (Moby's classic builder swallows the body without running it), ADD of a URL or git,
`RUN --mount=type=bind`, a remote context, bzip2 and xz archives in ADD, `version=2` (BuildKit: buildx).

**Checked against Colima's Moby 29.5.2** (raw `/build` answers with ids masked, `docker image inspect`, `docker
history --no-trunc`, and `stat` of every copied path in a container): a 26-step multi-stage build (scratch stage,
ONBUILD trigger, ARG/ENV interplay, relative WORKDIRs, `COPY --from` a stage, wildcards, a multi-source COPY, ADD
tar.gz, a symlink source, `COPY .`, `target`, query labels, an unused build-arg): **the stream is the same line for
line**, but for RUN output, which Moby sends in read-sized chunks and we in lines; **config, history and every
file's mode and owner are the same** (directory sizes differ: EROFS against ext4). A 22-step build (oracle 1,
`--chown`, HEALTHCHECK, ONBUILD, SHELL, VOLUME): the same once `COPY --from` kept the source's owners as Moby does.
Errors: a failing RUN (message and code), a missing COPY source, an unknown instruction: the same.

**Measured** (04:20-04:25, load 2.5 to 3.4, release build, daemon at nice 0; ms, CLI `-q`):

| build | Doze | Colima's Moby |
|---|---|---|
| `s2/api` cached, 5 runs | 159 (first, a changed COPY key), 37, 36, 37, 36 | fails (`--mount`) |
| the 26-step build cached, 5 runs | 35, 34, 36, 35, 35 | 529, 120, 120, 135, 124 |
| the 26-step build `--no-cache`, 3 runs | 941, 1033, 1033 | 1394, 1387, 1432 |
| `s2/api` `--no-cache` (apk add curl), 3 runs | 2733, 2295, 2242 | fails |

- h2h's battery step `build-legacy`, run with the battery's own functions: **pass**. `engine/battery.sh`'s step is now
  the same build and a run of the image.
- `DOCKER_BUILDKIT=0 docker compose build` (args, the label Compose adds): 0.28 s, then 0.05 s cached; the image runs.
  The S2 project's `compose.yaml` + `build.yaml` builds `api` with the classic builder.
- A static C binary built in one stage and copied into `FROM scratch`, `USER 65534`: runs. `-f` outside the context,
  `--network none`: as Moby. A client that leaves (Ctrl-C) mid-RUN: the container is killed and removed.

**Still unlike Moby:**
- `docker rmi` of a built image only untags it: the image stays as a (hidden) cache entry; Moby deletes it and its
  untagged parents. `docker image prune -a` takes them. `docker builder prune` is not routed.
- Metadata steps print `Running in <id>` with an id no container has (Moby makes and removes a container for each).
- RUN output comes in lines, not in Moby's read-sized chunks (the same text).
- `created` is UTC; Moby writes the daemon's local offset. Image ids are config digests, as Moby's graph-driver
  store has them (its containerd store uses manifest digests).
- The context is held in memory (at most 4 GiB). `COPY --from` reads the files it needs from the layers on the Mac.
- `.dockerignore` is applied by the engine too (the CLI and Compose apply it before they send; Moby's daemon only
  takes out the Dockerfile and `.dockerignore` when they are listed).
- Not checked: Windows-style escape builds run for real; `--platform` builds of `linux/amd64` stages (Rosetta);
  very large contexts; `ONBUILD` triggers that COPY.
- Seen on the way, not the builder: `docker run -u 0 alpine id` lists group 0 once among the supplementary groups;
  Moby lists it twice.


## 1 Dec, 04:05-05:35: published ports no longer collapse (the dial port)

**The cause, measured (no root; `spikes/e0-containers/engine/portstress.py` and `natdiag.py`: `burst`, `cap`
(connections until 40 fail), `watch` (20 every 5 s), `linger0`; `sidebyside.py` runs Doze and Kiri interleaved).** Before the change, h2h's `_rps` through our port: 10,351 / 10,497 / 10,475 / 10,371 / 10,192,
then 158 / 74 / 1,374 / 391 / 1,021 req/s, worst connection 10.2 s. The relay's connections to the VM's address
then stopped being answered: each waited out `connect_vm`'s 200 ms and went by the old `dial` road.
- **It is the Mac, not us and not the guest.** Straight to the VM's address (no daemon), 8 at once, the
  9,957th connection in 3.2 s was the first to fail (first failure after 8,432 on another try); after 30 s,
  connections went through again. The guest's conntrack table was at 8,352 of 65,536. Our descriptors and
  threads did not grow.
- **Not TIME_WAIT on the Mac.** With HTTP/1.0 the Mac held 0 sockets in TIME_WAIT during the collapse (nginx closes
  first). Closing with a reset instead (`SO_LINGER 0`, the Mac never in TIME_WAIT): the same limit (9,880), and the
  way open again after ~10 s instead of ~30 s. So the Mac's being the active closer does not matter; how a
  connection closes changes only how long its entry stays.
- That is a table of about 10,000 flows for the whole Mac, each kept ~30 s after a FIN (~10 s after a reset):
  the packet filter's state table, as Kiri's source also says. Its holding time here is shorter than the 90 s
  Kiri assumes. `pfctl -si` (root) was not run.
- **The NAT road cannot carry thousands a second for long, whatever is done on our side**: at 9,000 a second the
  table is full in a little over a second.

**Why the old `dial` road ran at 194-197 req/s: not its cost, a lost half-close.** Through a vsock connection,
Virtualization.framework now and then does not pass the guest's half-close on to the host: the response arrives
whole, then nothing, and an HTTP/1.0 client that reads to the end waits (1 connection in 2,000 to 4,000; 10 s
each with h2h's timeout, so a run of 2,000 took 10 s: "194 req/s"). Seen in the guest: the response and the
half-close written in 0.5 ms; on the Mac: the bytes, then the end only when the client gave up. A Python relay of
the same shape showed it too. Kiri's source frames its replies for the same reason (`RELAY_FRAMED_PORT`).
And `VZVirtioSocketConnection.close()` while the descriptor is in use breaks the connection now and then.

**The change.**
- **The helper hands vsock connections over** (`vmm.swift`, `DIR/vsock.sock`): "PORT COUNT" lines ask for
  connections; each comes back as its descriptor (SCM_RIGHTS) with a number; "c NUMBER" says one is done with,
  and only then does the helper close the framework's object (100 ms later). Nothing of the helper is on the
  bytes' path. Measured: 26,800 hand-overs a second with 32 asked at once, 9,700 one at a time. The helper's
  open-file limit is raised to 65,536.
- **The agent's dial port** (vsock 10242; `doze-guest/src/linux/net/dialport.rs`; protocol
  `guest::PortDial`, `frames`): a connection is a run of sessions. Each opens with a `PortDial` line (container,
  port, optional `wait_ms`); the agent connects to the address the last `firewall` policy publishes for that pair
  and nothing else (`link::dial_targets`), answers one byte, and both directions are length-prefixed frames, each
  ended by an empty frame: the end no longer depends on the framework's half-close. Then the next line on the same
  connection. No request on the control connection per connection, no agent lock, no ticket.
- **The engine** (`handover.rs`, `engine/ports.rs`): keeps a few connections made ahead (8 asked when fewer
  than 8 idle), sends the line with the client's bytes that are already there in one write, and gives the
  connection back after a whole session (at most 64 idle). A woken container's first connection is a session
  with `wait_ms` 30 s (the old `dial` road is now only for an agent or helper without the port).
- **Roads** (`ports.rs`, `Road`): NAT for a connection the container has alone (nothing else being carried to
  it), within a budget of 512 at once then 32 a second (as Kiri), paused 10 s after two NAT connections in a row
  got no answer; everything else by the dial port. `DOZE_PORTS_ROAD=nat|vsock` for measurements.
- The NAT relay reads up to 4 MiB at once (64 KiB, doubled while reads fill it): 1 GiB 6,885 -> 8,672 MB/s.
- The agent raises its own open-file limit to 1,048,576 (process 1 gets 1,024; each carried connection holds
  two); a container's process is put back to the limit the agent started with unless its plan sets one. The old
  `dial` copy no longer duplicates its two descriptors.
- `spikes/e0-containers/guest-boot/boot.swift` exposes the dial port as `dial.sock`; `vmtest dial-port` is new.

**Costs per connection** (CPU, 10,000 or 20,000 connections): new vsock connection per request: daemon 144 us,
helper 143 us, VM process 383 us; sessions reused: daemon 123 us, helper 6 us, VM process 278 us; NAT road:
daemon 204 us, VM process 196 us. The vsock device carries at most ~1.2 GB/s in all (1, 2 and 4 downloads at once:
1,124, 1,182 and 1,228 MB/s together; larger socket buffers on our end change nothing): bulk is NAT's.

**Measured after** (load 2.0 to 3.3; daemon and helper at nice 0; h2h's own functions):

| | before | after |
|---|---|---|
| `_rps` x 10 back to back (`portstress.py 10`) | 9,104 / 9,111 / 9,038 / 9,122 then 1,916 / 91 / 112 / 485 (h2h, 10 s stalls) | 9,578 / 9,751 / 9,505 / 9,686 / 9,620 / 9,402 / 9,655 / 9,914 / 9,642 / 9,066, no stall |
| `_rps` x 25 = 50,000 connections | collapses at ~10,000 | 8,995 to 9,996, median ~9,790, no stall, no failure; daemon fds 44 and threads 10 throughout; 0 TIME_WAIT |
| interleaved with Kiri 0.2.2, run by run (`sidebyside.py`) | | Doze 9,882 9,753 9,860 9,736 9,815 9,704 9,886 9,685 8,826 9,850 (median 9,784); Kiri 9,199 9,379 9,212 8,878 9,242 8,451 9,171 9,267 8,986 9,144 (median 9,185) |
| 1 GiB download, 10 | 6,756 (h2h), 6,885 here | 8,483 median, worst 8,244 (Kiri in the same minutes: 7,832, worst 2,360) |
| first byte, 100 | 0.32 ms (h2h), 0.217 here | 0.192 (dial port) to 0.234 (NAT, a lone connection); Kiri 0.243 alongside |
| ab, 10,000 a connection each, 8 at once | | dial port 13,000-13,700/s; NAT 13,800-14,600/s (3,000 only) |

- With h2h's client the rate is the client's: straight to the VM's address (no relay at all) gives 11,700 where
  the dial port gives 10,700-11,100 with the same client. Under load spikes a run can fall under 9,147; Kiri
  fell to 8,451 in the same minutes.
- Last run of the final build (05:43, load 3.5 to 4.4): `portstress.py 10` 9,648 / 9,609 / 9,640 / 9,425 /
  9,623 / 9,596 / 9,790 / 9,175 / 9,612 / 9,787; 1 GiB x 10: 7,388 (the first, as Kiri's first) then 8,274 to
  8,617, median 8,479; first byte median 0.184 ms, worst 0.284.
- **A socket only in flight can be flushed by macOS.** With a stand-in helper that closed its copy of a socket
  right after sending it (SCM_RIGHTS), and Unix sockets opened and closed on other threads, the receiver's copy
  now and then read its end at once and its peer's writes failed (EPIPE): macOS's collector of descriptors in
  flight. The real helper keeps the framework's descriptor until it is told the connection is done with, so
  the socket is never only in flight; the stand-in now does the same (with the churn: 12 of 12 runs passed;
  before, 3 to 5 runs in 10 failed).

**Tests.** `cargo test -p doze-containers -p doze-guest -p doze-containers-proto`: all pass (engine 115 + 2
ignored: new `handover::tests` x 2, `ports::tests` x 3; guest 189 with `link::tests` x 2 new; proto wire golden
tests for `PortDial` and the frames). VM tests with this tree's agent and harness (`DOZE_OUT` a copy): `dial-port`
8/8 (sessions, 20 on one connection, refusals, 800 sessions on 200 connections 8 at once, a waiting session),
`dial-wait` 4/4, `net-udp` 13/13, `net` 74/74, `dial-soak` (30 transfers) no stall.

**Left.**
- The helper's own copying bridge (control and stream ports) and the old `dial` road still rely on the framework's
  half-close; `exec` and `attach` streams could meet the same lost end.
- A thread is spawned per connection on both sides (two in the daemon, one per session in the agent); a pool
  would save ~10 us each (measured: spawn+join 12.5 us, hand-off to a waiting thread 2.9 us).
- The agent's stream port's accept loop still ends at its first accept error (the dial port's does not).
- The budget's 32 a second is Kiri's, for a 90 s hold; here the hold measured ~30 s.
- `out/assets` has this tree's helper (with the memory work's uncommitted `memoryOf` too) and agent
  (`out/agent.rev`).

## 1 Dec, 04:00-06:30: memory back to the Mac, the start after idle, postgres's first run, the sleeping container

Own instance `/tmp/dzm-501` (data `~/.doze-engine-dev/dzm`), daemon and helper at nice 0, load 2 to 4.

**1. Memory after a heavy workload: cause found; returned only by a sleep, which stays the owner's choice.**
- Cause (details and evidence: `spikes/e0-containers/engine/memory/REPORT.md`, "1 Dec"): Virtualization.framework
  frees a ballooned page only if macOS has compressed or swapped it out. On a Mac with free memory the VM's pages
  are resident and the balloon returns nothing (316 -> 317 MB). On 29 Nov the Mac was deep in swap, so they were
  compressed and the balloon looked like it worked. Shown: 800 MB compressed, then a balloon: 896 -> 97 MB in 1 s.
  Not the helper's Rosetta, bind share or network, not the agent, not the kernel. Kiri is the same (1,838 MB flat).
- Changed: the helper reports the VM's footprint and resident size and the Mac's pressure; a balloon cycle runs
  only for at least 32 MB that macOS has compressed (after the last container, and every 30 s while idle); the Mac's
  pressure feeds the warm window (warn: a quarter, critical: sleep now; the policy had it, nothing fed it).
- **For the owner:** `--sleep-heavy-secs N` (off by default) puts an idle VM to sleep after N s when it holds more
  than a fresh VM + 128 MB. `afterpg.py` with 50: 283 MB at 0-30 s, asleep (0 MB) at 60 and 120 s; the next start
  is cold (200-220 ms instead of 15). Light use (alpine runs) stays warm, so "after 300 s idle" keeps its 37 ms.
  This is the only way found to match Kiri's 11 MB at 60-120 s on a Mac with free memory.

**2. Start after 30 s idle (engine part 12.3 ms against Kiri's 6.1).**
- Measured (`bench.py --gap 30`, proxied, n = 10 each): before 11.9 ms. The penalty is spread over every hop
  (each agent round trip 1.5-2x its warm time) and is bimodal with the whole Mac: in runs where the docker CLI
  itself launches in ~9 ms the engine part is 8.5 ms; where the CLI takes ~20 ms it is 12-15 ms. Kiri's 6.1 was
  in the slow state; it has fewer cross-process hops (VZ in its daemon).
- Changed: the guest's clock is no longer set before every start more than 10 s after the last setting, only when
  the Mac's wall clock ran away from the monotonic one (the Mac slept or its clock was stepped) or after 10 minutes
  (`clock_stale`). One agent round trip off every start after idle: 11.9 -> ~11.2 ms median.
- Tried and not kept: setting the clock ahead on the client's first connection ("prewarm": 13.8 ms, no gain:
  the ops after it were still slow); the 1 s heartbeat (`--heartbeat-ms 1000`: 12.8 ms, no gain).
- Not done, needs the vsock code (another agent's): the control connection still goes daemon -> helper copy
  threads -> vsock. Handing it to the daemon as a descriptor (as the dial port's sessions now are) removes two
  thread wake-ups per agent op, which is where the after-idle time is.

**3. postgres:16 `postgres --version` after a pull (68 ms against Kiri's 45, n = 3).** At n = 10, proxied:
- Before: first 79.1 ms (engine 60.5), second 60.7 ms (engine 51.6). Not the first mount: prepare is 2.8 ms
  first, 1.4 ms after. The cost was three full flushes of `volumes.json` (~8 ms each) for the image's `VOLUME`:
  the anonymous volume's record at create (create 9.8 ms against 0.6 for alpine), at start (`in_guest`), and at
  the removal.
- Changed: a `--rm` container's anonymous volumes are kept in memory only (`VolumeRecord::ephemeral`), like that
  container's own record; one another container still mounts becomes durable at the removal.
- After: first **61.1 ms** (engine 33.3, create 0.6), second **35.8 ms** (engine 26.9). What is left of the first
  run's extra is the docker CLI's own cold launch after the pull (21 against 9 ms, Mac-side, the same for Kiri)
  and ~6 ms of first reads of the new layers through virtio-fs.

**4. "First byte, container asleep": one in 10 timed out. Diagnosed, not fixed (the code is the ports agent's).**
- Reproduced with `asleep.py` (h2h's row: nginx with `dev.doze.sleep=3`, 10 s between requests, every request
  a wake): 2 of 30, 1 of 16, 1 of 56, 1 of 39, 2 of 26 hung; 0 of 60 with the timestamping proxies on the hops
  (timing-sensitive). One `ENOBUFS` on connect was the Mac's, not ours.
- At each hang (sampled 5 s in, symbolized daemon): the connection is on the `join` road (agent `dial` with wait,
  one stream). **nginx served the request** (its access log: `GET / 200 896` within 3 ms of its start). In the
  guest the dialled connection to nginx is in `CLOSE_WAIT` with an empty receive queue: the agent read the
  response and nginx's close. The helper's copy thread for that stream (guest -> daemon) is blocked in `read`:
  nothing arrived from the guest. The daemon's relay waits on that stream. Other vsock traffic during the hang
  (a `docker run`) does not release it: not a lost notification for the device.
- So the response is lost between the agent's `copy` (guest `net/dial.rs`) and the vsock. The agent's copy loop
  ends silently on a write error, and the hello on the same connection had arrived, so the likeliest cause is
  the agent's write to its stream connection failing (its descriptor closed or reset under it) around the wake.
- Next (for the ports agent, whose files these are): log write errors in `dial.rs`'s `copy`; check for a raw
  descriptor closed twice around a container's start/exit; the new dial-port sessions (no per-connection helper
  bridge) should be run through `asleep.py 120` before the per-connection road is dropped. `asleep.py` is in
  `~/.doze-engine-dev/dzm/work/` (copied to `spikes/e0-containers/engine/memory/asleep.py`).

**Files** (this pass): `engine/reclaim.rs`, `engine/vm.rs`, `engine/volumes.rs`, `engine/start.rs` (create),
`engine/remove.rs` (forget_volumes), `state/mod.rs` + `state/records.rs` (`ephemeral`), `vmm.rs`, `config.rs`,
`bin/daemon.rs` (`--sleep-heavy-secs`), `engine/mod.rs` (two fields), `vmm/vmm.swift` (memory section and the
`status` answer only), tests `tests/memory.rs`, `tests/rm_volumes.rs`, `engine/vm.rs` (clock), `testkit.rs`
(the fake helper's memory). Helper rebuilt from HEAD's `vmm.swift` plus this change into `out/assets/doze-vmm`
(sha256/16 d6b40dd65f22f513; status gains fields, nothing else). Agent and kernel unchanged.


## 1 Dec, 06:30-06:45: published ports after `docker restart`; wakes; the control connection handed over

**`docker restart` left the port unreachable: two causes, both older than the dial port, which only stopped
hiding them** (its fallback no longer goes by the agent's `dial` to the container's address).
- **The firewall policy could end older than the state.** The old run's exit sent a policy without the
  container's ports while the new run's start compared its policy with a record the exit's send had not
  updated yet, found it unchanged, and sent nothing: the agent kept the policy without the ports (dial port:
  "port 80 of <id> is not published"; DNAT gone too). Now one send at a time, from the look at the state to
  the record (`engine/net.rs`, `firewall`). The exit also leaves the network before `stop` can return
  (`exits.rs`: `ports_closing` covers `net_leave` too), so a restart's join cannot be undone by the old exit.
  Test: `tests::net::a_restarted_container_stays_published_in_the_agents_policy_fifty_times` (the fake agent
  now holds the policy it was sent and can take a while to apply one, `testkit.rs`); it failed at restart 0
  before and passes after.
- **The VM's neighbour table kept the old container's Ethernet address.** A restart gives the same address
  and a new MAC; the container's gratuitous ARP is ignored by the VM's kernel within a second of the entry's
  last confirmation (`locktime`), so the first connection went to the old MAC and timed out (every other
  restart: 000 after 5.2 s; `ip neigh` showed the old MAC as REACHABLE). The agent now replaces the entry on
  the bridge with the new MAC when it attaches or connects an interface (`rtnl::set_neighbour`, `Net::learn`;
  test `a_neighbour_is_replaced_whole_and_left_stale`).
- Real, fresh instance: `docker restart -t 1` x 50 with a curl after each: 50/50 (before: 36/50 with only the
  first fix; without either the port did not answer again after the first restart); stop+start x 10: 10/10; `network connect`/`disconnect` x 10 with a
  curl after each: 10/10; container asleep: 3/3 (25 ms); container and VM asleep (`engine stop`): 3/3 (210 ms);
  a sleeping container restarted x 3: 3/3.

**"First byte, container asleep" (the memory pass's item 4):** wakes now go by a dial-port session (framed, the
end not left to the framework's half-close). `memory/asleep.py 60`: 60 of 60, median 25.8 ms, worst 47.1 ms
(before, on the `dial` road: 1 or 2 hung in every 15 to 56).

**The control connection is handed over** (`agent.rs`, `handover::Kept`): the helper makes it and hands its
descriptor to the daemon, and keeps the framework's object until the daemon lets go; an older helper's bridge is
used otherwise. Lines only and no half-close, so the lost half-close does not touch it. Measured (`spikes/e0-containers/engine/ctlrtt.py`: `list` requests one at a time, 3 rounds each): back to back 34-35 us against 34-47
through the bridge; with 250 ms between requests (the threads gone cold) 395-407 us against 437-455.
Warm `docker run --rm alpine true` 13.5 ms median of 10 (load 2.3).

After all of it (06:43, load 2.3): `portstress.py 10` 9,714 / 9,639 / 9,655 / 9,791 / 9,921 / 9,269 / 9,672 /
9,458 / 9,641 / 9,567; 1 GiB x 5 7,023 (first) then 8,694 / 8,786 / 8,432 / 8,404; first byte 0.227 ms median.
Agent rebuilt into `out/assets` and `out/` (`out/agent.rev`); the helper there (06:18, from the working tree) is
unchanged by this pass.

## 1 Dec: the data disk, large files (h2h section 5 against Kiri)

Own instance `/tmp/dzd-501` (data `~/.doze-engine-dev/dzd`), Kiri 0.2.2 headless in `~/.doze-engine-dev/dzd-kiri`
(socket `/tmp/dzd-501/kiri.sock`), both 4 CPUs and 2 GiB. Measured with `spikes/e0-containers/engine/storage/fbench.py`:
the h2h's own node ops (`FILES_JS` read from `h2h/sections.py`), its fixtures, order and n = 10, load under 4 before
each row. `storage/seqsplit.js` times a 1 GiB write's two halves (the writes, the fsync) with the guest's dirty and
writeback pages and the disk's flush count and time (`/sys/block/vda/stat`) between them.

**Cause 1: the guest's page cache was one 4 KiB page per folio.** Our kernel had no `TRANSPARENT_HUGEPAGE`, and
without it `mapping_max_folio_order` is 0: ext4's large folios (6.16+) never happen. Kiri's kernel has it. Every
1 GiB write, read, write-back and delete went page by page. In the same VM, same file, before and after:
read of a 1 GiB file just written 45-48 ms (21-22 GB/s) -> 25-27 ms (38-41 GB/s); its delete 35-46 -> 11 ms.
Fixed: `TRANSPARENT_HUGEPAGE` with `_MADVISE` as the default (`guest-boot/boundary.config`). Anonymous memory gets
huge pages only where asked, so a VM's footprint does not grow by itself; `always` was tried and changed no row
(pointer-chasing over 512 MB in node: 126 -> 113 ns, but walks and reads of small files the same).

**Cause 2: the guest's fsync waited for the Mac to write out what it had been given.** The data disk is
`.cached` with `.fsync` (as Kiri's): the guest's writes sit in the Mac's cache, and the guest's flush is an fsync of
the image, which then writes all of them. `seqsplit.js`: by the time a 1 GiB fsync starts, the guest has sent
780-880 MB already; the flush itself took 145-165 ms in 20 of 25 runs (0-1 ms in the rest), and a `sample` of the
VM's process showed its disk thread in `fsync` 57 % of the time. Kiri has the same flush cost when it happens (3 of
12 runs), less often because its write half is slower. A process calling `fsync` on the image every 20 ms during the
writes took the flush to 0-1 ms in 10 of 10; `F_FLUSH_DATA` (macOS's start-a-write-out, which does not wait) did the
same. Fixed in the helper (`vmm.swift`): a dispatch source on the image's write events, and at most every 20 ms
after a write `fcntl(F_FLUSH_DATA)`. Nothing runs while the disk is idle; `DOZE_VMM_NO_EARLY_FLUSH=1` turns it off.
The guest's flush is untouched (still the framework's fsync), so no acknowledged write depends on it.
A/B on the new kernel, container layer, 1 GiB write with fsync, n = 10: without 3,750-7,113 (median ~4,950) MiB/s,
with 5,566-7,898 (median ~6,000); 5, 20 and 50 ms between write-outs measured the same.

**Kill test** (`storage/killtest.sh`): a container fsyncs records (file and directory) to a volume, 64 MiB bursts
in between, and prints each only after its fsync; the VM's process and the helper are SIGKILLed mid-stream; after a
restart every acknowledged record is there, whole: 8 of 8 rounds (1,063 to 1,695 records acknowledged per round).
The vmtest `cuts` (power cuts while volumes fill) on the new kernel: 34 passed, `e2fsck -fn` clean.

**Every row of section 5, one session (07:43-08:00, load 2.5-3.5), n = 10, medians**: Doze before (the old kernel and
helper), Kiri, Doze after. ms lower is better, MiB/s higher. Kiri's volume walk and read lost its page cache in
this session (it gives memory back), as in the h2h; the copy is one sample. Git status A/B again (old, new, old,
new): volume 9.5, 8.5, 9.7, 8.7 ms; layer 9.4, 8.9, 10.3, 9.1 ms: no loss.

| row | Doze before | Doze after | Kiri | after vs Kiri |
|---|---|---|---|---|
| copy 20,000 files bind -> volume (once) | 3,972.2 | 4,991.5 | 4,974.5 | behind (+0.3 %) |
| bind mount: stat walk of 20,000 files | 920.8 | 955.6 | 1,550.8 | ahead (-38.4 %) |
| bind mount: read 20,000 files | 2,496.7 | 2,622.7 | 3,098.4 | ahead (-15.4 %) |
| bind mount: write 5,000 small files | 1,110.5 | 1,107.6 | 1,087.6 | behind (+1.8 %) |
| bind mount: 1024 MiB sequential write (fsync) | 2,648.5 | 2,618.2 | 2,221.6 | ahead (+17.9 %) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | 4,617.2 | 4,590.2 | 3,940.5 | ahead (+16.5 %) |
| named volume: stat walk of 20,000 files | 47.5 | 47.9 | 244.2 | ahead (-80.4 %) |
| named volume: read 20,000 files | 50.4 | 52.0 | 739.3 | ahead (-93.0 %) |
| named volume: write 5,000 small files | 25.4 | 25.7 | 26.7 | ahead (-3.7 %) |
| named volume: 1024 MiB sequential write (fsync) | 3,470.6 | 5,631.7 | 5,444.1 | ahead (+3.4 %) |
| named volume: 1024 MiB sequential read (just written: may be cached) | 28,190.7 | 38,629.4 | 38,897.7 | behind (-0.7 %) |
| container layer: stat walk of 20,000 files | 51.5 | 51.7 | 46.1 | behind (+12.3 %) |
| container layer: read 20,000 files | 57.4 | 58.1 | 52.8 | behind (+10.0 %) |
| container layer: write 5,000 small files | 32.1 | 32.3 | 30.9 | behind (+4.6 %) |
| container layer: 1024 MiB sequential write (fsync) | 3,366.9 | 6,595.6 | 5,912.3 | ahead (+11.6 %) |
| container layer: 1024 MiB sequential read (just written: may be cached) | 27,341.2 | 38,501.1 | 38,665.7 | behind (-0.4 %) |
| bind mount: git status, 15,000 files | 204.2 | 212.2 | 206.4 | behind (+2.8 %) |
| named volume: git status, 15,000 files | 8.6 | 9.2 | 7.6 | behind (+21.1 %) |
| container layer: git status, 15,000 files | 8.8 | 9.6 | 8.8 | behind (+8.1 %) |

**Looked at and not the cause:** the caching and synchronization modes (Kiri's are the same; `.full` would make every
fsync a drive flush); `dirty_background_bytes` 16/64/128 MB (no change: the guest's write-back already keeps up);
mount options (`noatime` A/B on the volume and on the container root: no change; Kiri mounts `noatime`, we keep
`relatime` as Docker does); the formatter (journal 64 MiB against Kiri's 512, same features otherwise; small-file rows
equal); the I/O scheduler (none in both), queue settings (identical), seccomp (our filter and Kiri's cost the same
per call; unconfined A/B within noise); overlayfs over EROFS against overlayfs over ext4 (a same-fs overlay on our
disk walks no faster; the container-layer rows only touch the upper ext4 anyway).

**Left: the container layer's small-file rows are about 4-8 % behind Kiri's, and the cause is not found.** Stat walk
51-54 against 47-50 ms, read 56-60 against 53-55, consistently over five sessions. The same gap is in a plain
`find` (busybox, kernel only) on both the volume and the layer (287-301 against 261-271 ms for ten walks), so it is
not overlayfs. Pure CPU (17.5 ms both), one system call (fstat 250 ns both) and the kernels' configurations
(Kiri's full `.config` made from its fragment: it has more options, none that should be faster) are the same; a
pointer chase over 64 MB is 75-83 ns in our VM against 64-73 in Kiri's, so it looks like the memory under the
guest (host side). Not tried: the VM created on its own dispatch queue as Kiri does; the helper not disclaiming
responsibility (one noisy A/B, inconclusive).

**Tests:** `cargo test -p doze-containers -p doze-guest -p doze-ext4` all pass. vmtest on the new kernel with the
working tree's agent: `cuts` 34/34, `disk-trim` 1/1, `disk-full` 12/12, `clean-stop` clean, `volumes` 26/27: the one
failure ("deleting 1 GiB gives the blocks back" within 30 s) fails the same on the old kernel (it expects `discard`;
the agent now trims every ten minutes). `disk-full`'s hog was changed: with large folios ext4 refuses a whole 1 MiB
write it cannot reserve room for instead of writing part of it, so `dd bs=1M` stops with up to a megabyte free and a
small write after it still succeeds (as on any Linux 6.16+ host); the hog now fills the rest with 4 KiB writes and
the test passes on both kernels.

**Assets:** kernel `engine/out/Image-storage` (+ `.config`: the old engine kernel's configuration plus the THP
options, nothing else) copied to `out/assets/Image`; helper rebuilt from the working tree's `vmm.swift` into
`out/assets/doze-vmm`. The agent in `out/assets` is unchanged.


## 1 Dec, 06:50-08:10: streams without the half-close; a lost exit; `docker rmi` of a built image; `docker builder prune`

Own instance `/tmp/dzs-501` (data `~/.doze-engine-dev/dzs`), daemon and helper at nice 0, load 2 to 4 when measuring.
`spikes/e0-containers/engine/exec_stress.py EXECS RUNS` now also runs attached `docker run --rm` of four kinds
(`echo`, `-i` with input, `-i` with stdin closed at once, an exit code), 8 at a time, 10 s = a hang.

**1. The `docker run` hang was a lost exit, not a stream.** Before (this morning's build): 30,000 execs, 0 hangs;
`docker run --rm` 1 in 5,000 (twice), 4 in 10,000, 13 in 10,000 with stream tracing on. Each: the container stayed
"Up" with no pump, no exit thread, and the agent saying it was not running. Traced: the agent's `exited` arrived,
`current_process` saw no recorded start, then the start was recorded, then `keep_early_exit` saw the ticket
recorded and dropped the exit as a second report (two looks at the state, two locks). Now one look under one lock
(`engine/exits.rs`). Test `a_process_whose_exit_races_the_recording_of_its_start_still_exits` (the fake agent's new
`ends_racing`: the exit sent from another thread 0-300 us after the answer): fails 3 of 3 on the old code, passes.

**2. The lost half-close on streams, seen:** with that fixed, 1 `docker run --rm -i alpine cat` in 10,000 runs hung:
the input arrived (`docker logs`: `in`), `cat` still running, its stdin's end never came (the engine's half-close
through the helper's bridge). And once a 256 MiB `docker cp` into a container hung (engine waiting for the agent's
`ok` line, the archive's end never passed on) on the bridge road.

**The change: streams are sessions on the dial port** (`guest::STREAM_SESSIONS`, feature `stream-sessions` in
`ready`). A session opens with the stream connection's own hello line in place of a `PortDial` line; every byte after
it, both ways, is in `frames` (the agent's hello or `err` line first), each direction ended by its empty frame.
- Engine: `framed.rs` (`Framed`, a `Duplex`): the connection is one the helper handed over from the dial port's pool
  (`handover.rs`, no helper copy on the path); header and payload in one `writev`; `close()` after the agent's end
  is the end frame and the connection goes back to the pool, before it the session is cut (shut both ways, closed,
  the helper told). `unix()` (a container's connection to the engine socket) is a socket pair carried by two threads.
  `agent.rs` `open_stream`: a session when the agent has the feature and a pooled connection is had within 100 ms,
  else the stream port through the bridge (older agent or helper). `DOZE_STREAMS_ROAD=bridge` forces the old road.
- Agent: `session.rs` (pure, tested on macOS): the relay between the dial-port connection and a socket pair whose
  other end goes to the usual stream handler (process stream, archive, dial, engine socket) as if it were a stream
  connection; the handler's half-close becomes the end frame, the engine's end frame the handler's half-close; input
  the handler no longer takes is read and dropped so the session still ends whole. `net/dialport.rs` tells the two
  openings apart (`link::stream_session`); `serve.rs`: `serve_stream` shared by both ports.
- **The stream port's accept loop no longer ends at its first accept error** (it sleeps 5 ms and goes on).
- No helper change (`vmm.swift` untouched by this pass).

**After** (final build): `exec_stress.py 10000 10000` four times (one on the final binary): **0 hangs in 40,000 execs
and 40,000 attached runs** (10,000 each of echo, `-i`, `-i` closed, exit code). 300 cycles of exec-cat / cp-out /
cp-in of 30 MB: 0 hangs. With out/assets (the storage pass's kernel and helper) and this agent: 2,000 + 1,000, 0.
Daemon fds 33, threads 10 after 20,000 sessions.

**Latency**, before/after alternated, each a fresh VM (verified by the helper's assets), n = 200 engine-only
(`apilat.py`: API calls on the socket, no CLI) and n = 30 through the CLI; medians, ms:

| | before | after |
|---|---|---|
| exec (create, start to the end, inspect), API | 1.775 / 1.815 / 1.774 | 1.787 / 1.764 / 1.778 |
| `run --rm true` (create, attach, start, wait), API | 5.98 / 6.11 / 6.09 | 6.10 / 6.03 / 5.99 |
| `docker run --rm alpine true`, CLI | 19.9 / 20.1 / 20.0 | 19.7 / 20.0 / 19.9 |
| `docker exec c true`, CLI | 14.5 / 14.3 / 14.4 | 14.1 / 14.1 / 14.2 |

The Mac was in its slow-CLI state throughout (the same CLI rows were 15.7-16.4 / 11.3-11.8 an hour earlier, both
builds alike). No difference beyond noise. Bulk, 256 MiB, 3 each, s: `exec cat` 0.33 -> 0.31-0.33; `docker cp` out
0.42 -> 0.46-0.48; `docker cp` in 0.48 -> 0.59-0.62. The copy through the agent's socket pair costs cp 10-25 %
(coalescing input writes, 1 MiB pair buffers and reading in place after the header did not change it; a
`BufWriter` on the engine's side made cp-in slower, 0.74, and was taken out). Left: archives could use the framed
connection directly in the agent.

**3. `docker rmi` of a built image** (`engine/rmi.rs`, moved out of `images.rs`): an image record keeps its build
parent (`ImageRecord::parent`, the config digest; set by the classic builder; shown as Moby's `Parent`/`ParentId`).
`rmi` counts only real names (a build's `doze-build-cache@` name is not one): with its last real name the image is
deleted, then each parent in turn while it has no name, no container uses it and no other image was built on it;
`noprune` keeps the parents; the build cache's entries for every deleted image go (`cache::forget`). Real engine:
`Untagged: dzs-rmi-test:1`, `Deleted:` the image and its three step images, the base kept.
**Against Colima's Moby 29.5.2 (containerd image store):** the same lines for the plain case. Two differences, by
choice (the owner's rule, and Moby's graph-driver store): Moby 29's containerd store also deleted parents that
another built image still had under it, and deleted an intermediate by id that had children; here a parent with
another child stays. A container on a parent stops the chain there, as Moby. Not matched: `docker rmi <id>` of an
image a stopped container uses says Moby's "unable to remove repository reference ... (must force)" where Moby says
"unable to delete <id> (must be forced) - image is being used by stopped container <id>" (older code).
(The oracle was used read-only plus my own `dzs-rmi-test` images and one container, all removed after.)

**4. `docker builder prune`** (`POST /build/prune`, new route in `doze-dockerapi`: `all`, `filters`,
`keep-storage`, and 1.48's `reserved-space`, `max-used-space`, `min-free-space`): deletes the classic builder's
cache images that no container uses; without `-a` only the dangling ones (no named image built on them); with `-a`
all of them, and unfiltered `-a` also empties the cache file and takes the build names off named images (their next
build runs every step). `until` and `id` select; `keep-storage`/`max-used-space` delete oldest first down to that;
other BuildKit filter keys are taken, unknown ones are Moby's `invalid filter 'x'`. Answers `CachesDeleted` (ids)
and `SpaceReclaimed` (bytes of layers no other image has). CLI: `DOCKER_BUILDKIT=0 docker builder prune` prints
"Deleted build cache objects: ..." and "Total reclaimed space: 10.24kB"; plain `docker builder prune` goes to buildx
(BuildKit's API, "driver not running" here), as before.

**Tests.** `cargo test -p doze-containers -p doze-guest -p doze-containers-proto -p doze-dockerapi`: 484 passed, 0
failed (new: `framed::tests` x 5 incl. a session given back to a fake helper's pool and reused; `tests::framed` x 3,
the fake agent's framed streams through the agent's own relay with the guest's end never closed; `session::tests`
x 3; `link` x 1; exits race x 1; rmi/prune x 3 in `build/classic/tests.rs`; `cache` forget; proto golden
`a_stream_session_opens_with_the_stream_hello_and_is_frames_each_way`; route `build_prune_parameters_have_their_values`).
Clippy clean, host and aarch64-linux-musl. VM tests with this tree's agent and harness (`DOZE_OUT` a copy, boot.swift
built from the tree): new `vmtest stream-sessions` 6/6 (exec output, input and its end on the same connection, a
refused ticket inside a whole session, 3 MB after it, 64 sessions on 8 connections at once); `dial-port` 8/8,
`streams` 7/7, `tty` 5/5, `transport` 23/23, `quick-exit` 6/6, `dial-wait` 4/4.

**Assets:** agent rebuilt from the working tree into `out/assets/initramfs.cpio`, `out/doze-guest`,
`out/initramfs.cpio` (`out/agent.rev`). `out/assets/Image` and `doze-vmm` are the storage pass's, unchanged.

**Left:** cp throughput above; the helper's bridge and the old `dial` road remain for older agents; the rmi-by-id
conflict wording; the 1 s outlier seen in every build (worst of 10,000 execs or runs ~1,020 ms, both roads).


## 1 Dec, 08:05-08:45: "the memory under the guest is slower" (the storage pass's "Left"): not so; the gap is Kiri's balloon

Own instance `/tmp/dzl-501` (data `~/.doze-engine-dev/dzl`, assets a copy of `out/assets`), Kiri 0.2.2 headless in
`~/.doze-engine-dev/dzl-kiri`, both 4 CPUs / 2 GiB, load 2.7-3.6. Tools in `~/.doze-engine-dev/dzl-work/`: `memlat.c`
(static aarch64 pointer chase: random lines, one line per 4 KiB page for the TLB, sequential; MADV_HUGEPAGE or not),
`qb.py` (the layer's small-file rows plus ten busybox `find`s, Doze and Kiri alternated), `wr.py`, `ab.sh`.

**The memory is the same.** C pointer chase in a container, Doze / Kiri, same session: 1 MB 4.6 / 4.8 ns, 4 MB 8.6 /
8.6, 64 MB 88.0 / 86.4, 256 MB 117.2 / 117.9; one line per 4 KiB page (TLB) 16 MB 17.6 / 18.0, 64 MB 23.1 / 24.4,
128 MB 28.9 / 29.4; 256 MB with huge pages 107.7 / 108.4; sequential 1.45 / 1.44. The 64 MB chase in node that was
75-83 against 64-73 ns is the THP policy (Kiri `always`, ours `madvise`) and V8's arena landing on huge pages or not
(bimodal in both VMs: 45 or 104 ns with `madvise`, 32 or 98 with `always`); the h2h's rows do not change with it.

**The cause of the small-file gap: Kiri's balloon throws the guest's caches away, and the tree is read back compact.**
Kiri keeps its guest at what the containers use plus 256 MB (`engine.rs`, `start_balloon`, every second, shrinking in
256 MB steps). In section 5 that evicts the trees: its first layer walk takes 285 ms (disk), and the nine after are
47-50 ms because the dentries, inodes and page cache were just allocated in walk order. Ours keep the objects where
`cp -a` made them (interleaved with the bind and volume trees' own), 51-55 ms. Shown three ways:
- Kiri with `KIRI_NO_BALLOON=1`, fbench volume+layer twice, alternated with Doze: layer walk 51.9 / 57.7, read
  56.3 / 63.4, write 31.6 / 35.1 against Doze 52.1 / 53.2, 57.9 / 59.2, 33.9 / 34.2: equal; its volume rows then keep
  their cache too (47.8-49.6 against 154 with its balloon).
- In our VM, the fbench-made tree (`cp -a` bind -> volume -> layer) walks 52.7 ms; after `drop_caches` and one
  re-read: **46.2 ms** (read 57.6 -> 52.2), Kiri's number. A node-made tree in the same VM: 48.9 -> 48.0.
- `qb.py` with Kiri's balloon off, six runs of n = 6-10: walk 48.1-49.7 against 48.1-49.3, find 296-301 against 290-298.

The price of Kiri's way is the volume rows (154 / 635 ms against our 48 / 52) and every re-read after a squeeze;
not copied.

**Looked at and not the cause (each measured):** the helper not disclaiming (VM responsible to the terminal as Kiri's
is): no change; the balloon squeezing our guest to 640 MB after the tree was made: no change (the objects do not
move); THP `always` against `madvise` in either VM: rows the same; `rodata=noalias` (the guest's linear map in blocks
instead of 4 KiB pages; the CPU is not on 6.18's BBML2 list, so `rodata=full` maps it page by page): no gain in four
alternated fbench runs (54.1, 53.0 against 51.9, 54.2), not kept; memory, CPUs and the balloon device are configured as
Kiri's (`apple.rs`); kernels: same 6.18.58, both PREEMPT_VOLUNTARY and HZ 250 (Kiri's by default), no KPTI (meltdown not
affected), the same mitigations, no `init_on_*`; Kiri has more (LRU_GEN, ZSWAP, BLK_CGROUP, BPF_JIT), nothing that
should be faster for these rows (seccomp's allow cache skips the filter for these calls either way).

**Same-session section 5 (Kiri with its balloon, as the h2h; one fbench each, 08:20-08:24), Doze / Kiri:** copy
5,344.8 / 3,946.6; bind walk 893.4 / 1,265.8, read 2,393.4 / 2,808.2, write 1,105.9 / 1,106.8, seq write 2,418.5 /
2,246.9 MiB/s, seq read 4,490.2 / 4,189.5; volume walk 48.3 / 154.5, read 52.4 / 635.3, write 26.3 / 26.8, seq write
4,884.0 / 4,920.3, seq read 38,668 / 38,149; layer walk 52.7 / 48.4, read 58.3 / 57.1, write 32.5 / 31.0, seq write
7,169.1 / 4,696.8, seq read 36,564 / 38,224; git status bind 183.1 / 200.3, volume 8.36 / 8.36, layer 9.38 / 9.89.
No code, kernel, agent or helper changed by this pass.


## 1 Dec, 08:10-10:45: `docker cp` faster again, the helper `engine stop` left running, the ~1 s worst case

Own instance `/tmp/dzc-501` (data `~/.doze-engine-dev/dzc`), daemon and helper at nice 0, load under 4 before each
round. Builds compared: "old" = 936f5b985 (its daemon, and the agent then in `out/assets`); "new" = this tree. Kernel
and helper the same in both (`out/assets` as of 07:43). The Mac went to sleep (maintenance and "dark wake thermal
emergency" sleeps, `pmset -g log`) several times during the session; rows hit by one are said so.

**1. `docker cp` regression: fixed, and faster than before the sessions.**
- Agent: an archive (`archive-get`, `archive-put`, `export`, `changes`' lines) that comes as a stream session is
  served straight on the dial-port connection's frames (`session::Framed`: reads in place into the handler's buffer
  after the header, writes header and payload in one `writev`, the end frame as the half-close; `finish` reads the
  engine's frames to its end frame and gives back what came after it, so the connection carries the next session).
  No socket pair, no relay thread. `archive::Pipe` lets the transfer run over a `Conn` (stream port) or a `Framed`;
  `Transfers::serve_over`; `dialport::Streams` now has `paired` (the relay, every other stream) and `direct`.
- Engine: `cp` in reads the client's body in filled 256 KiB pieces and writes them to the agent on a thread of its own
  (`util::copy_pipelined`, 4 in flight). Filled pieces on one thread were slower (0.78 s): reading the client and
  writing the agent each take about as long. `cp` out and `export` read up to 1 MiB at once (`util::copy_bulk`, was
  `io::copy`'s 8 KiB), and a chunk of the HTTP answer is written with one `writev` (head, data, end; no copy). The
  HTTP reader fills 64 KiB at a time straight into its buffer (was 16 KiB through the stack).
- Tried and not kept: a read-ahead thread in the agent for `put` (0.47-0.50 against 0.43-0.45 s: the extra copy
  costs more than the overlap gives); 1 MiB frames and pieces (no change).
- 256 MiB, s, n = 10 rounds alternating old/new, each round on a fresh VM (`bulk.py`, medians [range]):

| | old | new |
|---|---|---|
| `docker cp` in | 0.552 [0.512-0.599] | **0.447** [0.429-0.485] |
| `docker cp` out | 0.418 [0.403-0.438] | **0.371** [0.359-0.446] |
| `docker exec c cat` (out) | 0.270 [0.259-0.543] | 0.267 [0.259-0.283] |
| `docker exec -i c sh -c 'cat >/dev/null'` (in) | 0.528 [0.502-0.589] | 0.532 [0.500-0.550] |
| `docker run --rm alpine head -c 256M /dev/zero` (attach out) | 0.775 [0.723-0.834] | 0.750 [0.695-0.812] |
| `docker run --rm -i alpine sh -c 'cat >/dev/null'` (attach in) | 0.548 [0.530-0.578] | 0.547 [0.500-0.597] |

  (This session's "old" cp rows are slower than the 0.48 / 0.42 quoted before; the new ones beat both.)
- Against Kiri 0.2.2 (headless, own HOME/data/socket, 4 CPUs 2 GiB), interleaved round by round, n = 10:
  `cp` in Doze 0.446 [0.437-0.464], Kiri 0.468 [0.464-0.484]; `cp` out Doze 0.374 [0.360-0.394], Kiri 0.381
  [0.367-0.452]. Ahead on both; on `cp` out only by ~2 %, where the docker CLI's own untar and write on the Mac is
  most of the time (exec `cat` of the same 256 MiB is 0.27 s).
- Correctness on the real engine: a tree of 300 files, a link and 20 MB copied in and out, `diff -r` equal; missing
  path and missing directory give Docker's errors; `cp` into and out of a stopped container; 5 copies in and out at
  once; daemon fds 34 after.

**2. `dzc engine stop` after the daemon exited idle left the helper (and VM) running: fixed.** Reproduced: daemon
with `--idle-exit-secs 3` exits; `dzc engine stop` starts a new daemon whose `resume` had not yet taken the VM over
(the answer said `"vm": "waking"`), so the policy had nothing to stop, then `resume` took the VM over and took its
deadline away. Now `stop_engine` takes over a VM a daemon before it left running (`Engine::take_over_vm`: under the
wake's lock, and only if one runs; never boots one) and stops it as usual (its containers, then the guest); if its
agent cannot be reached the helper is stopped anyway (`vmm.stop`, KILL after the grace). `resume` takes the VM over
the same way, so a `resume` after the stop does not boot it again. Real: helper gone 0.2 s after `dzc engine stop`.
Test `tests::life::engine_stop_after_the_daemon_exited_idle_stops_the_vm_it_left_warm` (stop before `resume`, and
with `resume` at the same time); fails on the old code. `engine/restart.sh` also stops its own run directory's helper
(SIGTERM, its graceful stop; KILL after 8 s), for an older `dzc`.

**3. The ~1 s worst case: a missed wake-up of a read of the client, now bounded short.** Traced
(`DOZE_CONTAINERS_TRACE_STREAMS`, `stress.py` = `exec_stress.py` printing each command over 200 ms): every slow one
(8 in 4,000, each 1,016-1,044 ms) was an `-i` kind (`exec -i` with input or closed input, `run -i`, `run -i` closed).
In each, the `exec-in` thread logged "client's input ended" exactly when its 1 s read bound expired (hijacked at
.481, input end and output end both at +1,001 ms): the client's half-close was there, but macOS had not woken the
read blocked on the Unix socket. The bound (`docker/mod.rs`, `Bounded`) is now adaptive: 4 ms after the client was
last heard from, doubling while it is quiet up to 1 s, back to 4 ms after each read that brings bytes. A missed
wake-up then costs about as long as the client had been quiet; a quiet client still costs one wake-up a second. The
trace says "the client's end was there when a read timed out (no wake-up)" when it happens: 4 in 4,000 with the fix.
No hang brought back (the bound still never goes away).

| `stress.py 10000 10000`, 8 at a time | median | 99th | worst |
|---|---|---|---|
| old, 2,000 + 2,000 | exec 15.5, run 30.6 ms | 22.7 / 45.8 | **1,017 / 1,044 ms** |
| new, exec, 10,000 (four runs) | 16.0 / 16.2 / 16.0 / 15.9 ms | 24.8 / 24.2 / 23.7 / 23.5 | **64 / 51 / 56 / 55 ms** |
| new, run, 10,000 (four runs) | 30.5 / 29.2 / 30.7 / 30.3 ms | 49.0 / 45.1 / 54.6 / 44.6 | each run had 8 at once stalled by a Mac sleep (43 s; 229 s and 933 s; 43 s; 916 s; `pmset -g log`); in the last, apart from those, worst **66 ms** (the worst: 62 65 66, then one of 317 ms started the instant the Mac woke); in the others nothing else over 200 ms |

0 hangs throughout. The Mac's sleeps happened even under `caffeinate -i` ("Dark Wake Thermal Emergency").

**Tests.** `cargo test -p doze-containers -p doze-guest -p doze-containers-proto -p doze-dockerapi`: 489 passed, 0
failed (new: `session::tests` x 3 for `Framed`, `util` pipelined copy, the `engine stop` test). Clippy clean, host and
aarch64-linux-musl. VM tests with this tree's agent and harness (`DOZE_OUT` a copy: `boot` built from the tree's
`boot.swift`, `out/assets/Image`): `stream-sessions` 9/9 (new: a 3 MB archive in through a session, out again whole
on the same connection, a refused archive whose input is still read, the session whole after each), `dial-port` 8/8,
`streams` 7/7, `tty` 5/5, `quick-exit` 6/6, `transport` 23/23.

**Assets:** agent rebuilt from the working tree into `out/assets/initramfs.cpio`, `out/initramfs.cpio`,
`out/doze-guest` (`out/agent.rev`). Helper and kernel not touched (`vmm.swift` unchanged by this pass).

**Left:** `cp` out is only ~2 % ahead of Kiri (CLI-bound); process streams (exec/attach) still go through the agent's
socket pair (their throughput did not change, so it was left); a client that half-closes after a long quiet spell can
still meet a missed wake-up of up to its quiet time (at most 1 s).

## 1 Dec: the heavy-VM sleep is on by default

The owner's decision: `sleep_heavy_ms` defaults to 60 s (`--sleep-heavy-secs never` turns it off). An idle VM that
holds more than a fresh one plus `HEAVY_MB` sleeps after 60 s, as Kiri sleeps every idle VM after its default 60 s;
a light VM keeps its warm window, so the after-idle start of light use stays warm. Test:
`a_heavy_idle_vm_sleeps_after_sixty_seconds_by_default`.

## 1 Dec, 12:15-12:35: saving the VM to disk instead of shutting it down: evaluated, not built (keep today's sleep)

Own instance `/tmp/dzr-501` (data `~/.doze-engine-dev/dzr`), helper and daemon at nice 0, load 2.8-3.5. Tools in
`spikes/e0-containers/save/`: `probe.swift` (asks `validateSaveRestoreSupport` about the helper's configuration and
each variant), `sr.py` (the helper alone: cold boot, balloon, `save`, `--restore`, the agent's greeting, footprints),
`vmm-save-restore.patch` (the prototype in `vmm.swift`: `--identity FILE` keeping the machine identifier and the MAC,
`--restore FILE`, admin `save`; not applied), `natcap.py`, and the logs `n10.log`, `natcap.log`.

**What Apple supports.** The SDK headers (macOS 27 SDK) list no device as refused. They say: the VM must be paused
to save; restore needs a stopped VM with a compatible configuration and **the same `machineIdentifier`**
(`VZGenericPlatformConfiguration`; ours is new for every VM today); the file is encrypted with a key tied to the host,
and a macOS update may make it unreadable ("the virtual machine should be restarted"). On this Mac,
`validateSaveRestoreSupport()` accepts our exact configuration, Rosetta share, both virtio-fs shares, NAT, vsock,
balloon, entropy, console and the block device included, and every caching and sync mode (`probe.swift`). The changes
it would take: a kept machine identifier and MAC (the prototype's `--identity`), a guest-side flush before the save,
a host `F_FULLFSYNC` of the state and of the disk image before the state is published, and a state used once.

**Why it is not built: a restored VM holds the guest's whole configured memory.** (Helper alone, 2 GiB, 4 CPUs,
n = 10, `n10.log`.)

| | cold boot (today's wake) | save, then restore |
|---|---|---|
| to the agent's greeting | 183-227 ms | 264-301 ms |
| save (pause, write, F_FULLFSYNC, rename) | | 246-299 ms; file 20 MiB |
| the VM's footprint after the wake | **88 MB** | **2,116-2,119 MB** (resident 2,121-2,124), with or without the balloon inflated to 128 MB before the save |
| the same, 2 minutes later (Mac 65 % free) | | 2,119 MB, flat |
| balloon to 128 MB after the restore | | 2,117-2,118 MB: nothing back |

The restore writes every page of the guest's memory, so all of it is resident (the 2 GiB guest in 20 MiB of file is
mostly zero pages). The balloon frees only pages macOS has compressed (this file, "1 Dec, 04:00-06:30"), so nothing
documented brings that memory back on a Mac with free memory. It matches the 26 Nov harness (`spikes/e0-containers/
logs/vz_save2.log`: 2,135 MB after a restore of a 2 GB guest; `vz_ram_scaling.log`: restore time and footprint grow
with the configured size). EXPERIMENTS finding 6 still holds, with a ballooned guest too.

So against today's sleep a save/restore sleep is **0 MB while asleep either way**, a **slower wake** (~270-290
against ~185-230 ms), and a VM that wakes **24 times heavier** than a cold one, which is past the heavy threshold
(fresh + 128 MB) at once: the 60 s heavy sleep would fire after every wake. For a light idle VM it is worse on both
counts than the warm VM it would replace (~37 ms starts, ~100-200 MB). The one real gain, containers that survive a
sleep, does not apply to today's sleeps (a running container holds the VM: `vm.hold` at start; both sleeps happen
only with nothing running). Suspending running containers would need its own product decision, and it would still
wake into 2 GB. Seen on the way, for if this is ever revisited: a control connection left open across the save was
dropped cleanly by the restore (a new one was greeted 10 of 10), and no restore failed (13 of 13).

Not done, given the above: the engine wiring, the 200-cycle and kill tests, the heavy-workload repeat.
Nothing of it is in the crates or in `out/assets` (`vmm.swift` as at HEAD).

**The NAT budget (`ports.rs`, 512 at once then 32 a second): measured, unchanged.** `natcap.py`, straight to the VM's
address (nginx, `GET /` HTTP/1.0, 8 at once, nice 10), until 40 failures; 5 repeats, 45 s apart:

| repeat | 8 failures in a row after | 40 failures after | kinds | passing again |
|---|---|---|---|---|
| 0 | 4,569 | 4,570 | 17 reset, 29 timeout | at once |
| 1 | 1,999 | 5,995 | 48 timeout | 6.4 s |
| 2 | (no run of 8) | 5,387 | 28 reset, 12 timeout | at once |
| 3 | 7,405 | 7,405 | 42 timeout, 7 reset | 4.8 s |
| 4 | 2,536 | 6,517 | 34 timeout, 11 reset | 4.4 s |

The limit is not one number: failures start between ~2,000 and ~7,400 connections (other flows on the Mac share the
table) and clear in 0-6.4 s, not the clean ~10,000 / ~30 s of the 04:05 runs. The budget holds at most ~1,500 NAT
states (512 + 32/s x ~30 s), under the lowest onset seen (1,999), and the pause after two unanswered connections is
already the adaptive back-off. Raising it would change only lone connections past 32 a second, which then go by the
dial port at the same rate and first byte (0.19 against 0.23 ms; "1 Dec, 04:05-05:35"): no material gain, and less
margin against a collapse. Left as it is (the owner: change it only for a material difference). The engine's port
answered after every fill (200, first byte < 1 ms).

## 1 Dec, 12:15-13:00: the gaps after the rerun: disk space on the Mac, the 20,000-file copy, the half-close wake-up

Own instance `/tmp/dzg-501` (data `~/.doze-engine-dev/dzg`), Kiri 0.2.2 headless in `~/.doze-engine-dev/dzg-kiri`
(socket `/tmp/dzg-501/kiri.sock`), both 4 CPUs / 2 GiB, daemon and helper at nice 0, load under 4 before each
measurement. Scripts in `spikes/e0-containers/gaps/`. Items 3 (start after 30 s idle) and 4 (postgres's first run)
were dropped by the owner ("a couple of ms ... immaterial noise"); nothing was changed for them.

**1. Disk used on the Mac (22.8 GB in the rerun, 2.0 GB the night before): FIXED.**
- Cause: the agent stopped mounting with `discard` (acc63c6e9) and trimmed only every ten minutes; nothing else
  trimmed (the engine never sends `trim`). Section 5 writes and deletes 1 GiB ~30 times; section 9 measured
  `du` within ten minutes of it. ext4 does not reuse freed blocks in place, so the image kept every one.
- The Mac does give the blocks back on a trim: Virtualization.framework punches holes in the sparse image
  (`gaps/trimcost.sh`: 1 GiB written, deleted: `du` stays 1,050,544 kB for 20 s; after `fstrim` 1,816 kB; `ls -l`
  stays 64 GiB). A trim costs 12-24 ms per GiB freed and ~1.4 ms with nothing freed (`gaps/trimcost2.sh`, in the
  guest by node's clock).
- `discard` measured again (one fbench pass each, volume and layer rows): no row faster, the reads after a write
  slower (volume 38,297 -> 28,540 MiB/s), small-file rows 5-10 % slower. ext4 issues `discard`'s TRIMs inside the
  journal commit an `fsync` waits for. Not taken.
- Change (agent): `doze_guest::trims` (pure, tested on macOS) decides; `linux/trim.rs` runs it. A container's
  process ending (`ended`, execs too), a container's removal (`forget`) and a volume's removal kick it; once
  nothing was kicked for 2 s, and only if the disk's written-sector count (`/sys/dev/block/M:m/stat`) moved since
  the last trim, it does `syncfs` (commits the journal: blocks freed by an uncommitted transaction are otherwise
  passed over) then `FITRIM`. The ten-minute look stays for what a running process frees, with the same gate.
  An idle VM and a `run --rm alpine true` that writes nothing cost no trim; a burst costs one trim after it.
  No timer while idle beyond the old ten-minute look.
- Tests: `trims::tests` x 8 (quiet time, a burst = one trim, nothing written = no trim, written-then-deleted
  still trims, periodic, unreadable count). vmtest `volumes` with two new checks (a gigabyte deleted without a
  `sync`; a volume holding a gigabyte removed): old agent **26 passed, 3 failed** (each still 1.05 GB after 30 s);
  new agent **29 passed, 0 failed**, each given back in 2.1 s.
- Section 5 (fbench, every row n = 10), then `du` of the data 10 s after, two passes each, alternated:
  **new agent 88.5 / 90.2 MB; old agent 10,865 / 10,874 MB; Kiri 12,133 / 12,294 MB.** No row slower beyond its
  noise (bind walk 974/949 vs 1,105/1,097 old, 1,546/1,341 Kiri; volume walk 51.0/48.1 vs 51.9/51.3, Kiri
  46.5/132.6; layer walk 56.1/51.7 vs 56.1/56.3, Kiri 49.7/46.2; volume 1 GiB fsync write 5,980/6,193 vs
  6,902/7,359, Kiri 3,798/5,814; layer 8,363/7,945 vs 9,208/8,058, Kiri 5,572/7,052; git status the same). The
  volume write's dip was checked on its own (`gaps/holes.py`, n = 10 alternated): writing into trimmed holes
  7,127 MiB/s against 6,615 into blocks still allocated: not slower; the fbench difference is the row's noise.
- Left: a large delete by a process that keeps running (a database dropping a table) waits for the ten-minute
  look; the engine does not ask for a trim before the VM sleeps (`engine/vm.rs`'s sleep path is being changed by the
  save/restore work; one `trim` call there would cover it).

**2. "Copy 20,000 files bind -> volume" (3,860 ms the night before, 5,130 in the rerun, Kiri 5,059): not a
regression in our code; equal to Kiri in the same session.**
- The h2h row is one sample. `gaps/copybench.py` runs it n times as the h2h does (guest caches dropped, a new node
  container with the fixture bound and a new volume, `ls`, then the timed `rm -rf && cp -a` by `docker exec`).
- A/B of the two suspects, n = 10 each, blocks of 5 on fresh VMs, order reversed in the second round
  (`gaps/copyab.sh`): THP kernel + early write-out 3,453 ms median; THP, write-out off (`DOZE_VMM_NO_EARLY_FLUSH`)
  3,452; kernel without THP (`out/Image-memory`) + write-out 3,449; neither 3,435. **Neither costs anything.**
  Every variant is bimodal (~2.6 s or ~3.45 s).
- Untrimmed garbage in the image (20 GiB written and deleted) against the same after a trim: 3,472 / 3,473 ms
  (`gaps/garbage.sh`, n = 10 each): no effect either.
- Against Kiri, same session, interleaved (`gaps/copyvs.sh`, n = 10): **Doze (rerun's agent) 3,469, Doze (this
  agent) 2,658, Kiri 3,490 ms.** The fbench single samples of this session ranged 2,791-4,934 for Doze and
  5,304-5,436 for Kiri. Kiri itself moved 5,059 -> 3,490 between sessions: the row's level follows the Mac's state,
  and 3,860 vs 5,130 were single samples of different sessions. Nothing changed; the early write-out and THP stay
  (their 1 GiB gains are in the table above).

**5. The half-close wake-up: an event-based wait, proven, in place of the adaptive bound.**
- Stress programs (`spikes/e0-containers/eofwake/eofwake.c`, `run.sh`; 8 threads, socket pairs and accepted Unix
  connections, write then `shutdown(SHUT_WR)`, with and without traffic the other way, 200 ms waits, interleaved):
  blocking `read` with `SO_RCVTIMEO` **missed 79 ends in 696,000 rounds**; `poll(POLLIN)`, `select`, kqueue
  `EVFILT_READ` (edge and level) **missed 0 in 3,270,000**. Every miss was the end after all bytes were read, the
  half-close landing within ~1 ms of the read going to sleep: the loss is in the blocking read's sleep.
  (`guest-boot/eof-wakeup.c` as it was, single-threaded, gave 0 in 20,000 today: too weak to measure with.)
- Change (`docker/mod.rs`, `Bounded`): a read of a taken-over connection waits in `poll` (rustix, safe; the
  workspace forbids `unsafe`, and rustix's `kevent` is unsafe) for the client to be readable, then reads. One
  safety bound of 1 s remains, only to notice a connection the server closed if no event comes (the server's own
  `shutdown` does wake the `poll`: test below). The 4 ms .. 1 s adaptive bound is gone.
- Tests (`tests/http.rs`): `a_clients_half_close_wakes_its_reader` (8 x 500 rounds, each end within 200 ms);
  `a_waiting_reader_ends_when_the_server_closes` (within 200 ms of the close, 20 times); ignored stress
  `a_clients_half_close_wakes_its_reader_under_stress` (160,000 connections): **slowest end 1.9 / 0.74 / 0.70 ms
  in three runs**; with `DOZE_CONTAINERS_UNBOUNDED_READS=1` (a plain blocking read) it fails: rounds hang ("no end
  within 5 s") after 880-1,188 rounds per thread.
- Real engine (`exec_stress.py 4000 4000`, 8 at a time, this daemon and agent): 0 hangs; exec median 15.7 ms, worst
  **38 ms**; attached runs median 29.8, worst **48 ms** (the adaptive bound's worst was 51-66 ms, the fixed bound's
  1,017-1,044 ms).

**Tests and builds.** `cargo test -p doze-containers -p doze-guest -p doze-containers-proto -p doze-dockerapi`: all
pass. Clippy clean, host (the four crates' changes) and aarch64-unknown-linux-musl (`doze-guest`). `unsafe`
unchanged (no new block). Agent built from the working tree (`gaps/build-agent.sh`) into `engine/out/doze-guest` and
`engine/out/initramfs.cpio` (`out/agent.rev`); `out/assets` untouched (h2h's `prepare` takes the newer agent). No
helper or kernel change.

## Linux host (1 Dec): the engine with no VM

The same daemon on Linux runs the agent on the host's kernel. `doze-containersd` (root) starts `doze-guest --host`
as a child in its own process group, and everything above the `Vmm` trait is the code macOS runs. Built, installed
and tested in Lima VMs on this Mac (Ubuntu 26.04, kernel 7.0; Ubuntu 24.04, kernel 6.8, standing in for WSL's
6.6); how to build, install and test is in `spikes/e0-containers/linux/README.md`.

### How each part of the VM maps on a Linux host

| On macOS (the VM) | On a Linux host | Where |
|---|---|---|
| `doze-vmm` helper, `vmm.lock` | the agent as a root child (`setsid`-like process group), holding `RUN/agent/agent.lock` itself (`--lock`); found again by a daemon that comes back, as the helper is | `src/hostagent.rs` |
| vsock control and stream ports behind the helper; framed sessions; the dial port; the handover of the control connection | `RUN/agent/control.sock` and `streams.sock` (`--listen`), plain Unix sockets. Linux keeps a half-close on a Unix socket, so no framed sessions and no dial port; `AgentLink` finds no `vsock.sock` beside them and uses them as they are | `hostagent.rs`, unchanged `agent.rs` |
| VM sleep (shutdown) and wake (boot) | "sleep" is the agent shutting down (its containers end, its bridges and tables go); "wake" is a new agent, a few ms. The warm window applies unchanged | `HostAgent::stop` |
| the helper keeps the warm deadline when the daemon exits | no process stays for it: a daemon that exits idle with nothing running stops the agent with it (zero processes while idle); one that holds containers leaves the agent and the next daemon takes it over | `engine/vm.rs` `hand_over` |
| per-container sleep (freeze, then stop) | the same, on the host's cgroups | unchanged |
| the data disk (ext4 image, `doze-ext4`) | `DATA/host/` on the host's own file system: writable layers (`containers/`) and volumes (`volumes/`). No image, no FITRIM (the host trims its own: `fstrim.timer`) | agent `--data`, `--host` |
| the layers share at `/layers` (virtio-fs) | the layers directory itself: the engine names host paths (`Engine::layer_source`) | `engine/start.rs` |
| EROFS layer files, file-backed | file-backed where the kernel can (`EROFS_FS_BACKED_BY_FILE`), else through a loop device (`LOOP_CONFIGURE`, read-only, direct I/O, autoclear). Decided by the kernel's answer: the daemon mounts a tiny EROFS image on the data directory's file system at start (`host::probe_layer_mounts`) and passes `--layer-mounts file|loop`; the agent still falls back on `ENOTBLK`. One mount per layer file shared by every container that stacks it, kept 10 minutes after its last container (with its page cache), let go when the file is removed or replaced | agent `linux/layers.rs` |
| bind mounts from the Mac (virtio-fs shares, FSEvents) | the host's paths, bound directly; no shares, no watcher (inotify works natively) | `engine/binds.rs` |
| the engine's socket in a container | unchanged (the agent's relay socket) | |
| Rosetta | none: an arm64 host runs arm64 images; amd64 images would need the host's own binfmt (not built) | |
| `set-clock` | ignored by an agent on a host: the host keeps its time | agent runtime |
| the VM's DHCP lease (router, resolvers) | no lease: resolvers from the host (`/etc/resolv.conf`, or systemd-resolved's upstreams when it names only its stub; Google's when none, as Docker); `host.docker.internal` / `host-gateway` = the default bridge's gateway | `host::resolvers`, `engine/net.rs` |
| networks: `docker0` 172.17/16 and `br-<id>` | `dzc0` and `dz-<12 of the id>`; 10.208.0.0/12 in /16s (default bridge: the first a host route does not overlap), then 10.224.0.0/12 in /20s; new networks skip host routes. Neither Docker (172.17-31, 192.168) nor Podman (10.88-89) uses these | `engine/hosted.rs`, `net_ops.rs` |
| nftables table `inet doze` (input drop from the uplink, forward policy drop) | `inet doze_containers`, host shape: the forward policy is accept and only traffic entering or crossing our bridges is judged (own-bridge traffic accepted first, for br_netfilter hosts), masquerade by "not leaving by its own bridge", input drops only what internal networks send | agent `nft/rules.rs` `ruleset_host` |
| published ports: DNAT at the VM's address + the daemon's relay on the Mac | the kernel's translation in `ip doze_containers_ports` (`fib daddr type local` or the published address; prerouting and output; 127.0.0.1 through `route_localnet` on our bridges only, with a masquerade back; the guard drops what a container addresses to 127/8). The daemon still listens on every port and relays (splice) what the table does not take: IPv6, containers with a sleep rule (a connection must reach the engine to wake them), kernels that refuse the table | `nft::ports_host`, `engine/net.rs` `firewall`, `engine/ports.rs` |
| host-wide switches the VM's agent sets | on a host only `ip_forward=1` (as Docker). The bridge netfilter calls and IPv6 forwarding are the host's (IPv6 forwarding would stop the host taking router advertisements) | agent `net/mod.rs` |
| another firewall | Docker (and ufw) leave iptables' `FORWARD` at policy drop, which wins over our accept: three rules with the host's `iptables` in `DOCKER-USER` (or `FORWARD` without Docker), for `dz+` only: leaving our bridges, replies back, and connections the kernel translated in. `uninstall.sh` removes them | `host::foreign` |
| the agent's mounts | in a mount namespace of its own (`unshare`, receive-only propagation): the host's mount table shows none, and they go with the agent | agent `hosted.rs` |
| an agent that crashed | the next one ends its containers' cgroups and makes again the bridges it left | agent `hosted.rs`, `net/links.rs` |
| `engine.status` footprint | the agent's RSS plus its containers' `memory.current` | `HostAgent::status` |

### Refusals and the doctor

The daemon refuses to start, naming each missing piece and pointing at `dzc doctor`: not root; no cgroup v2 at
`/sys/fs/cgroup`, or without the memory or pids controller or the freezer; no overlayfs, EROFS, nftables (with NAT,
masquerade, conntrack), veth, bridge, network/pid/cgroup namespaces, seccomp or cgroup BPF. A feature is "missing"
only when the kernel's configuration or module list says so; when neither is readable it is "unknown" and the agent's
own `not-ready` names what it lacks. What a boot of a kernel has is checked once and kept in `RUN/host.json` (keyed by
`boot_id` and the release): about 9 ms of each socket-activated start otherwise.

`dzc doctor [--json PATH|-]` (no root needed) prints and writes: the OS, kernel and architecture, `/proc/version`,
WSL (version, distro, interop, systemd), the kernel options that matter (from `/proc/config.gz` or `/boot`), every
check above with where its answer came from, the cgroup controllers, how layer files are mounted (probed when root,
else the daemon's own finding), the network as it meets other programs (our bridges, Docker's socket and `docker0`,
`ip_forward`, bridge netfilter, routes, the containers' resolvers, iptables' `FORWARD` when root), the engine's status
(without starting it), the agent, and the last error lines of `daemon.log` and `agent.log`.

### Found on the way (each with a test)

- **File-backed EROFS is refused from tmpfs**: the kernel mounts a file only from a file system that reads pages
  (ext4, xfs, btrfs) and answers `ENOTBLK` on tmpfs as an old kernel does for any file. The first probe ran in RUN
  (tmpfs) and reported "loop devices" on 7.0; it now runs on the data directory's file system.
- **The seccomp filter must be built for the kernel's architecture**, not the agent binary's (`Arch::of_machine`): an
  x86-64 agent under Rosetta on an arm64 kernel would kill every container.
- **`/proc/net/route` prints each address as a number in the machine's byte order**: read as little-endian on
  purpose it gave 0.5.168.192 for 192.168.5.0 (`host::parse_routes`, test).
- **A listener woken by a connection to itself never wakes once the kernel translates 127.0.0.1:PORT**: `docker rm`
  then `docker run -p` of the port failed "address already in use". Listeners are woken by a shutdown of the socket
  (Linux wakes a blocked `accept`/`recv`). `linux/ports.sh` runs it ten times per address kind.
- **A killed agent leaves its bridges** (they are the host's): the next one made `dzc0` with "File exists". It takes
  a bridge of that name down and makes it again (ring b test `on_a_host_a_bridge_a_killed_agent_left_is_made_again`).
- **Docker's `FORWARD` drop** (above): seen on a fresh Ubuntu with `docker.io` installed and stopped.
- `docker info`/`version` said arm64 and kernel 6.18.58 everywhere: now the build's architecture and, on a host, the
  host's kernel, CPUs and memory.
- `--network container:X` of a stopped X: Moby's words (`cannot join network namespace of a non running container:
  container X is exited`), refused before anything is made (test).
- systemd-networkd logs "Foreign process doze-guest changed sysctl .../eth0/disable_ipv6": it watches sysctl writes by
  name across namespaces, and the agent's write is the container's own `eth0`. The host's `eth0` is untouched
  (checked: 0). Harmless; not changed.

### Measurement notes

- **Memory on a Linux host** is PSS of the product's processes plus `memory.current` of its containers' cgroups.
  A page is charged to the cgroup that first touches it: an engine that unpacks layers at pull time (Kiri, Docker)
  has their cache charged to its own service and a container reading them is charged nothing, while EROFS pages are
  charged to the container that reads them. Measured, postgres:16 after a 100,000-row workload: warm caches Kiri
  109 MB, Doze 135 MB; from an empty page cache Kiri 174 MB, Doze 135 MB. The Linux head-to-head drops the page cache
  at the start of each memory section.
- **Disk on a Linux host**: Kiri's agent keeps unpacked layers in `/var/lib/kiri`, outside its store; h2h counts both
  now. Our compressed blobs cannot be dropped and regenerated: a recompressed gzip blob does not reproduce the
  pulled digest, which push and save need. Compressed EROFS (lz4) would shrink the layers: not built.

### The start on a Linux host, per hop (1 Dec, evening)

`DOZE_CONTAINERS_TRACE=1` (a measurement switch, `util::trace`) writes one line per Docker API request and per
agent request with its start (µs since the daemon started) and its length; `spikes/e0-containers/linux/trace-run.sh`
runs `docker run --rm alpine true` under it. On Linux 6.8, warm, before:

| hop | ms |
|---|---|
| `create` | 0.18 |
| agent `prepare` (the shared layer mount is kept) | 0.18 |
| agent `start` (cgroup, device filter, clone3, the child's setup to `started`) | 2.5-3.6 |
| agent `release` (answered before `wait?condition=removed` is) | **3.8-4.1** |
| the Docker API around them (attach, wait, start; the CLI's own requests) | the rest |

`release` was the overlayfs unmount: `umount2` of the container's root took **6.4 ms** under strace. Unmounting an
overlayfs syncs the whole file system under its upper layer (`ovl_sync_fs`: a journal commit of the host's ext4),
whatever the container wrote. Moby unmounts lazily for the same reason. On a host the agent now answers `release`
at once and takes the root down on a thread of its own. A `prepare` of the same id and the agent's shutdown wait for
it; its mounts are in the agent's own namespace, which goes with the agent if it dies first
(`linux/rootfs.rs`, `release`). After: `release` **0.18-0.28 ms**; the run's wall time 16-18 ms -> **10-12.6 ms**
(n = 8, 6.8). The n = 10 rows are in the head-to-head below.

**A request that came before the takeover**: after a daemon was stopped with a container running, the first
`docker exec` (whose connection socket activation had started the new daemon for) answered **409 "Container ... is
not running"**. The container's process was not yet taken over from the agent (`resume` runs on its own thread).
Requests now wait until `resume` has ended (`Engine::hold_until_resumed`, `wait_resumed`; the daemon holds them
before it listens). Test: `a_request_waits_until_the_engine_has_taken_up_what_the_last_daemon_left` (fails
without the gate: "answered before the engine resumed"). Seen by `linux/scenarios.sh` on 6.8 every time, on 7.0
never: a race of a few ms.

### The pull (postgres:16 from public.ecr.aws, 1 Dec, evening)

`spikes/e0-containers/linux/pullfloor.py` fetches the same layers with 4 connections, largest first, and throws the
bytes away: the link's floor at that moment, about 15.2-16.1 s here (10.3-10.8 MB/s, 1.4-1.6 s of it the token and
manifests). `pullrow.sh` runs the engine's pull right after the floor, n = 3. The engine already fetches as Kiri
does: 4 workers, the largest layer first, conversion in layer order as each becomes whole. Its trace
(`pull fetched and converted`) shows where the time over the floor goes. The largest layer (0f040d12b715,
about 100 MB) is fetched last, and its conversion runs after its last byte: **0.79-0.83 s** on the tail, nothing
else in parallel. The other layers convert while it downloads.

- gzip through `zlib-rs` (pure Rust, already in the lock through another crate) in place of `miniz_oxide`
  (`doze-oci`): that layer's conversion **0.79-0.83 s -> 0.66-0.67 s**; all conversion 1.2-1.4 s -> 1.0-1.1 s.
  Layer digests are unchanged (doze-oci's tests).
- Engine pull against the floor measured just before it: 15.6 / 17.1 s against 15.5 / 15.2 before; 15.4 / 16.4 s
  against 16.1 / 15.5 after. The link moves by ±0.5 s from one run to the next, more than the engine's tail does.
  Products measured at different hours (the head-to-head runs them one after another) can differ by 2 s for the
  link alone.
- Not built: converting the last layer while it downloads. The EROFS builder needs the lower layers' directory
  index, which the largest-first order does not have when that layer starts. It would remove the remaining
  ~0.65 s.

### Handover (1 Dec, 21:10): what is done, what is not, how to go on

Done and tested: everything in this section and in `spikes/e0-containers/linux/README.md` ("Results"). The tree
passes `cargo test` for doze-containers, doze-guest, doze-containers-proto and doze-dockerapi on the Mac, and clippy
for those and doze-oci on the host and both musl targets. Both Lima VMs are stopped, not deleted, set up as the
README says; reuse them.

Not done, in the order the coordinator gave:
1. **Kill tests on 6.8** beyond `scenarios.sh` (which passes there): the power cut was run on 7.0 only.
2. **The start gap against Kiri**, re-measured at n = 10 on 7.0 and 6.8 after the `release` fix (`h2h` section 2;
   `trace-run.sh` for the hops). What is left after it: agent `start` 2.5-3.6 ms warm and 5.8 after 30 s idle, and
   the CLI's own gaps after idle. Not traced further.
3. **The pull gap**: measure Kiri beside the floor too (`pullrow.sh unix:///run/kiri-h2h/kiri.sock` with Kiri
   started as `products_linux.py` does), then decide on converting the last layer while it downloads (above). Run the
   macOS pull row after the gzip change (`h2h/run.py --product doze --section 9`, own instance, nice 0); the macOS
   tests pass with it.
4. **The 6.8 head-to-head** (`cd ~/e0/h2h && sudo H2H_S2=~/e0/s2 python3 run.py --wait-idle --idle-short --product
   doze,kiri,dockerd --out results/linux-old` in `dzlin-old`) and the 7.0 one again with the fixes.
5. Fedora (SELinux, newest nftables): not started.
6. Smaller: ring b's disk-full test on 7.0 (README); `dzc doctor | head` panics on the broken pipe (println!);
   `docker ps` once showed a no-restart container running after a power cut (not reproduced); the memory of the
   engine's processes against Kiri (daemon 6 MB PSS against 4).

**For Windows (WSL 2).** The engine for it is this Linux engine, in a WSL distro of our own (as Kiri does). Already
taken care of: 6.6-class kernels (loop-device layers, found by probing, not by version); the published-port table
in an `ip`-family table, because WSL's kernel lacks `nft_fib_ipv6`, and the relay where the table is refused; WSL
detection in `dzc doctor` (version, distro, interop, systemd); running without systemd (`install.sh --no-systemd`,
the daemon by hand). Still needed: our own distro image, and starting it and the daemon from Windows (`wsl.exe -d`
or a service); `DOCKER_HOST` for Windows clients (a named pipe or TCP relay to the distro's socket, since WSL's
localhost forwarding does not carry Unix sockets); published ports reached from Windows (WSL forwards a listening
TCP port on localhost; a kernel-translated port has no listener of its own and needs checking under mirrored and
NAT networking); bind mounts of `C:` through 9P (slow: warn, as on macOS); WSL's own idle shutdown of the VM
(`vmIdleTimeout`) against the warm window; a run on a real WSL kernel 6.6 of everything in the linux README.

## Linux host, second session (1-2 Dec): kills, power cuts, the start and the pull against Kiri

### Kills and power cuts on kernel 6.8 (`dzlin-old`)

`spikes/e0-containers/linux/killtests.sh [ROUNDS] [OPS] [TARGETS]` (in the VM, as root): SIGKILL of the daemon or
the agent at a random moment during a pull (node:22-alpine, removed first), a burst of runs (4 clients, each
`run -d` with a volume, `run --rm`, `rm -f`), a build (24 MB of random data, 200 files; odd rounds the classic
builder, even ones BuildKit through buildx `--load`) and a volume writer (each record acknowledged only after
`sync FILE`), 20 rounds per operation and target. After each kill: the engine answers again by itself (socket
activation); every listed container and image inspects; a pulled image is listed and runs or is absent; a built
tag is the build's whole result (its last step's file) or absent; every blob written since the round began hashes
to its name; every acknowledged record is in the volume, whole and in order; the operation works again. At the
end `dzc engine stop` must leave nothing (agent, cgroups, mounts, bridges, table, loop devices).
`powercut.sh VM [ROUNDS]` (on the Mac, with `powercut-vm.sh` in the VM): `limactl stop -f` (the VM's process
killed) during a pull, a classic build, a container writing to its own layer and two volume writers (one
acknowledging over ssh, so an ack the Mac holds was durable in the VM), then a boot and the same checks over every
blob in the store.

| | daemon killed | agent killed |
|---|---|---|
| pulls (20 + 20) | 20 pass (image absent each time: the kill stopped the pull) | 20 pass (listed: the agent is not in a pull) |
| runs | 20 pass | 20 pass |
| builds | 20 pass | 19 pass, 1 fail (below) |
| volume writes | 20 pass (up to 1,100 records written after the last ack seen; all acked ones there) | 20 pass |
| power cut (5) | 5 pass: all acked records (up to 8,943) there each time, all 98 blobs hash to their names, the cut pull and build absent (cut at 3 s) or whole (6-8 s), no staged file left | |

Found and fixed on the way:
- **A container still running at `engine stop` left its cgroup on a host** (and any cgroup it made under its own,
  as BuildKit's entrypoint makes `init`): the agent's shutdown killed every container cgroup and waited for them to
  empty but never removed them (in the VM they go with it). Now removed (`linux/runtime.rs` `shutdown`).
  `scenarios.sh` section 6 now stops the engine with two containers running, one with a cgroup of its own; before
  the fix 2 cgroups were left, after it 0.
- **`docker image inspect <id>` said "No such image" for nginx:alpine pulled from two repositories**
  (`public.ecr.aws/nginx/nginx` and `public.ecr.aws/docker/library/nginx`): one config, two manifests, so two
  records, and a prefix of the id matched both. Records of one config are one image id to Docker: it resolves
  (`state::images::find`); `docker rmi <id>` of such an image refuses without `-f` ("image is referenced in multiple
  repositories", Moby's words) and deletes it under each repository with it. Test
  `an_image_id_shared_by_records_of_two_repositories_resolves` (fails before: `None`).
- **systemd's start limit**: the first run killed the daemon 6 times in 9 s (the run rounds were short); systemd
  starts a unit at most 5 times in 10 s (`StartLimitBurst`, `StartLimitIntervalSec` defaults), then fails it and
  its socket (`service-start-limit-hit`), and the engine stays down until `systemctl reset-failed
  doze-containers.socket`. That is systemd's crash-loop guard and Docker's own unit is stricter (3 in 60 s); the
  unit is left as it is and the test kills at least 3 s apart.
- The one build failure: after the agent was killed, BuildKit's container (buildx's docker-container builder) had
  died with it, and the next `docker buildx build --load` failed ("buildkitd.sock: connect: connection refused",
  then "error reading server preface: EOF"). By hand right after, `docker stop` of the builder and a build failed 2
  of 3 times (`failed to receive status ... EOF`), then 0 of 9 (stop or `dzc engine stop` before each); dockerd 0
  of 4 with the same sequence. Not reproduced since; not explained. buildx starts the builder, waits until
  `buildctl debug workers` exits 0 (exec inspect after the stream ends; the engine already holds the end until the
  exit code is known), then dials `buildctl dial-stdio` through an exec.

### The start, per hop, after the `release` fix (6.8, n = 10, `trace-run.sh` + `trace-hops.py`)

The agent now times its own steps of `start` under the same switch (`DOZE_CONTAINERS_TRACE`, inherited from the
daemon; `linux::trace`, one line per start in `agent.log`). `docker run --rm alpine true`, kernel 6.8:

| | warm | after 30 s idle |
|---|---|---|
| wall time of the CLI (its own launch included) | 11.8-17.0 ms (one 22) | 17.7-33.7 ms |
| the engine's span: `create` received -> `wait` answered | **6.4 ms** median | **7.1-13.5 ms** |
| `create` | 0.16 ms | 0.26 ms |
| agent `prepare` (layer mounts kept) | 0.16 ms | 0.26-0.40 ms |
| agent `start` | 2.5-3.6 ms | 3.4-5.9 ms |
| agent `release` | 0.13 ms | 0.12 ms |

Inside the agent's `start` (warm / after idle, µs): cgroup 55 / 140, device program 90 / 190, files and volumes
30 / 45, pipes 22 / 50, `clone3` 200-600 / 500-630, the network (veth into the namespace, addresses, routes, the
bridge's neighbour entry) 400-690 / 630-3000, **the child's own setup to its program's `execve` 1.1-2.5 ms /
1.9-2.9 ms** (the second `execve`, of the agent's own binary, its configuration read, about 25 mounts as runc
makes them, seccomp, then the program's `execve`). After an idle every step is about twice as slow, the kernel's
own calls included (cgroup `mkdir` 55 -> 140 µs): cold caches and vCPUs, not anything of ours that idles (the
daemon's idle reclaim is the VM balloon's and does nothing on a host).

What could still go: the child's `execve` of the agent (about 0.3-0.5 ms): Kiri's agent is single-threaded and
clones without it; ours has threads, and a clone of a threaded process may do almost nothing before an `execve`
(`sys::spawn`). A single-threaded spawner forked early (a zygote) would save it; not built, under the owner's
"a few ms is noise". The head-to-head below is what decides.

### The pull: the largest layer converted while it downloads

**Built** (`engine/convert.rs` `Streams`, doze-oci `LayerTap`/`TapSink`, `read_erofs` + `ReadErofs::finish`). The
largest layer of a pull (at least 16 MiB, `Config::stream_min_bytes`, `--stream-min-mb`) is fetched first and ends
last; its conversion after its last byte was the pull's tail. Now its bytes go, as they arrive, both into the blob
store (hashed and staged as before) and to a thread that reads the layer into an EROFS image. EROFS needs the layers
below for one thing only: the metadata of the directories this layer implies (a parent it does not name takes the
lower layers' owner and mode). The tree now marks those as implied and fills them in at the end
(`Tree::resolve`), so the whole layer is read before the layers below are converted, and the rest (resolve, inodes,
directories, flush) is done when the converter reaches it in layer order.

Safety, as for any layer: the puller says a stream is complete only after the blob matched its digest and size and
is in the store; the converter takes the streamed image only for a layer reported fetched; it is staged under the
`.convert-` name the engine clears at start and renamed into place as any other; a failed or abandoned attempt (a
connection cut and tried again, a digest mismatch, a pull that failed, a layer converted before) removes its file,
and a streamed conversion that failed is done again from the stored blob. At most 16 MiB of a download wait for
the converting thread; past it the download waits. The cost: during the download the largest layer's conversion
memory (its tree and file tails up to doze-oci's budget) is held beside the in-order conversion's.

Tests: doze-oci `a_layer_read_before_its_lower_layers_are_known_comes_out_the_same` (byte for byte, the lower
layer's directory metadata and a whiteout included, and the same index after); doze-containers `tests/stream.rs`:
a two-layer gzip image streamed and not streamed gives the same layer files; a download cut short is tried again
and nothing of the cut one is used or left; bytes that do not match their digest give no image and leave nothing.
On 6.8, `killtests.sh 20 pull daemon` with it: 20 pass (13 absent, 7 listed); the power cuts above ran with it.

**Measured** (6.8, `pullcompare.sh 3 "doze kiri doze-nostream"`, postgres:16 from public.ecr.aws, each pull right
after the link's floor of the same minute, the order turning each round; floor 15.1-17.1 s):

| | pull, median | over the floor, each round | median |
|---|---|---|---|
| Doze, streamed | 15.04 s | -0.34, -0.45, -0.21 s | **-0.34 s** |
| Doze, not streamed | 16.19 s | +0.67, -1.19 (a slow floor), +0.92 s | **+0.67 s** |
| Kiri 0.2.2 | 14.23 s | -0.22, -1.04, -0.86 s | **-0.86 s** |

Streaming takes about 1 s off (material: kept). With it, the tail after the largest layer's last byte is 46 ms (its
finish and flush) plus 8 ms for the small layers above it (`DOZE_CONTAINERS_TRACE`); a flush of 100-300 MB on this
disk is 1-34 ms. Kiri still ends about 0.5 s further under the floor, within the link's spread at n = 3 (its own
rounds span 0.8 s): its download itself is that much faster, not a tail. Kiri converts nothing at pull: it unpacks
at the first run (its first `postgres --version` after a pull with its unpack cache cold: **1,360 ms**, against
Doze's 49-58 ms every time; Kiri's later rounds 47-55 ms because `rmi` leaves its unpacked layers in
`/var/lib/kiri`). Not chased further: the config is fetched by one of the four workers (Kiri fetches it beside
them), the rest is the same order.

**The macOS pull row** (`spikes/e0-containers/engine/pullcompare-mac.sh 3 "doze kiri"`, an engine instance of its
own at nice 0 with the streaming build, Kiri.app with a home, data and socket of its own; Linux VMs stopped):

| round | Doze: floor / pull / over | Kiri: floor / pull / over |
|---|---|---|
| 1 | 16.10 / 15.45 / -0.65 s | 16.05 / 14.76 / -1.29 s |
| 2 | 16.04 / 15.57 / -0.47 s | 15.91 / 14.39 / -1.52 s |
| 3 | (a 429 and a retry: 20.1 s, not counted) | 18.05 / 14.29 / (a slow floor) |

Doze is under the floor on macOS too, by 0.5-0.65 s; Kiri by 1.3-1.5 s, so about 0.9 s ahead of Doze there (0.5 s
on Linux). It is in the download, not a tail, and not the token: public.ecr.aws gives no `expires_in`, so Kiri's
token cache (60 s by the spec's default) has lapsed between pulls 90 s apart. Not found yet; what to look at next:
a trace of when each layer's first and last byte arrive in both, and whether Kiri's client gets more from one
connection (read sizes, TCP buffer) than ureq with our 64 KiB reads. public.ecr.aws's anonymous limit answered 429
twice in this hour; both scripts back off 60 s.

## Linux host, third session (1-2 Dec): the head-to-heads on 6.8 and 7.0 (paused)

Paused by the owner at 12:05 on 2 Dec; to continue tonight. Built from efc9ad67d (`build.sh`, both tarballs) and
installed in both VMs with `reinstall.sh`; the harness copy in each VM's `~/e0` refreshed from the repository (old
partial results moved to `~/e0/aborted/`). Both VMs are stopped, not deleted (11 GB on disk each).

### Done

- **The 6.8 head-to-head, Doze and Kiri complete** (n = 10, `--idle-short`, 00:07-01:40, Mac kept awake):
  `spikes/e0-containers/h2h/results/linux-6.8/REPORT.md` (made with `--report-only`). Against Kiri: **15 WORSE,
  13 better, 36 equal**. dockerd there has section 1 only (below), so its comparison is incomplete.
  - Better: warm `docker run` 14.9 against 31.6 ms (engine part 9.6 against 24.8), after 120 s idle 29.7 against
    41.5, cold from a stopped agent 33.7 against 40.7, cold from a stopped service 54.9 against 149.2, 200 runs
    116 against 183 ms each (72 against 44 runs/s), idle memory and CPU, first byte through a port.
  - WORSE, each with what is known:
    - ports **requests/s 10,720 against 14,360** (on 7.0 Doze led, 15,418 against 13,562). Not explained yet: is
      the kernel translation table in effect on 6.8 or is the relay taking the connections? To check (queued).
    - **disk used 3,560 against 2,349 MB** (7.0: 2,150 against 2,444). Likely, not checked: `dzlin-old`'s store
      still holds what the second session's kill tests, builds and pull comparisons left (node:22-alpine, build
      results, blobs); to check with `du` per subdirectory and `docker images` (queued).
    - first run of postgres after its pull 71 against 24 ms (7.0: 55 against 25). Kiri's row is warm: `rmi` leaves
      its unpacked layers in `/var/lib/kiri`, and with them cold its first run was 1,360 ms (second session). Ours
      mounts each layer through a loop device on 6.8. To trace (queued).
    - battery 26 against 27: the `pull` step failed with public.ecr.aws's `429 TOOMANYREQUESTS: Rate exceeded`
      (the registry's anonymous limit, not the engine).
    - memory of the engine's processes, 8.0 against 4.9-5.2 MB (daemon 6.1 against 3.7-4.0, agent 1.9 against
      1.2), as on 7.0; ping by name 0.14 against 0.11 ms; cold from a stopped service, the engine's part only, 38.5
      against 24.7 ms (the whole row is better: Kiri's daemon start is timed before its connection).
- **The harness's row gate** (`h2h/run.py`): with `--wait-idle` every row waited, silently, until load was low
  **and names resolved**, up to `--idle-timeout` (4 h). Overnight the VM's lookups failed, and each of dockerd's
  "after 120 s idle" runs on 6.8 waited the full 4 h (section 2 took 32,716 s). Now only sections 8 and 9 (the
  ones that reach a registry, `NET_SECTIONS`) wait for names, at the row gate and at the section's start, and the
  gate logs why it waits once a minute and when it gives up. dockerd's spoiled section 2 is kept apart in
  `results/linux-6.8-aborted-dockerd-dnsgate/`.
- The first 6.8 attempt (22:50) was abandoned: the Mac slept 23:16-00:06 in section 2 (on battery); the run was
  started again at 00:07 under `caffeinate -i` (a process assertion, no setting changed).

### Where it stopped

- **7.0 head-to-head** (`dzlin-new`, started 10:52 with the gate fix): Doze complete (sections 1-9, 10:52-11:36),
  Kiri stopped in section 2 at 12:04, dockerd not started. Kept as
  `spikes/e0-containers/h2h/results/linux-7.0-partial/` (REPORT.md made with `--report-only`; Kiri has section 1
  only). Doze's numbers there: warm run 17.8 ms (engine part 8.0), after 30 s idle 26.0, after 120 s idle 37.4,
  ports 15,547 req/s, postgres's first run 48 ms, disk 2,150 MB.

### Queued, in order

1. The 7.0 head-to-head again, whole (`--product doze,kiri,dockerd --out results/linux-7.0-final`; or Kiri and
   dockerd only into the partial directory, as `run.py` merges per product). About 2.5 h; keep the Mac awake.
2. dockerd's sections 2-9 on 6.8 into `results/linux-6.8` (`--product dockerd --section 2,3,4,5,6,7,8,9`), then
   `--report-only`.
3. The 6.8 ports gap: during section 4's row, `nft list tables` / `nft list table ip doze_containers_ports`, the
   agent's log for a relay fallback, and `ports.sh` beside it (6.8 gave 14.8-15.0k req/s on the kernel path in the
   first session).
4. The 6.8 disk gap: `du` by subdirectory of `/var/lib/doze-containers` and the images present at the row; prune
   what earlier sessions left and measure again.
5. The first run after a pull: `trace-run.sh`-style trace of `postgres --version` right after a pull on 6.8 (loop
   devices) and 7.0 (file-backed); Kiri with `/var/lib/kiri` emptied for the cold comparison.
6. Ring b's disk-full test on 7.0: `linux/diskfull-probe.sh` on both kernels (not run yet).
7. Fedora (`dzlin-fedora`, newest release, SELinux enforcing): not started.

## 3 Dec: the test suite's hang (a test whose fake guest served too few connections)

`cargo test -p doze-containers` sat over an hour at 0% CPU (under `nice`, beside the other crates' tests).
Reproduced: the full suite hung 2 times in about 110 runs (1 of 30 at the default threads, 1 of 12 at 2 threads
beside 6 `yes`), and the one test alone 1 in 300 under load. `sample` of both hangs: the test
`framed::tests::a_session_that_ended_whole_gives_its_connection_back_for_the_next` in `Framed::read` (the session's
greeting, no read timeout); its eight fake guests all waiting for a session's line; the fake helper idle.

- Cause (the test, not the engine): the guests were started on the first `LOW` (8) connections the fake helper made
  only. The pool (`handover.rs`) hands out the connection that became idle last, and asks for 8 more as soon as one
  is taken; normally those land before the first session ends, and every later session is on the connection given
  back. When the machine is loaded they land after a session has given its connection back, and the next session
  takes connection 9 or later, which no guest reads: the test waited for its greeting for ever. The real agent
  serves every connection, so the engine is right to take the newest.
- Fix: a guest on every connection the helper makes (`framed.rs` tests). The fake helper can hand over its top-ups
  late (`handover::fake::helper_late`); the new test
  `a_session_on_a_connection_made_after_the_last_was_given_back_is_served` (top-ups 30 ms late, sessions 50 ms
  apart) fails at session 1 on the old guests every time, and passes now.
- Every wait in the tests is bounded: `testkit::{joined, within, waited}` (30 s, then a panic that says what was
  waited for), read timeouts on the test sockets (`framed.rs`, `engine/ports.rs` tests, `tests/net.rs`'s `ask`),
  `engine.wait` with a deadline for `gone`.
- Found on the way: `Config::relay_via_vm` was never read, so with the fake VM every published-port connection in
  the tests first tried a real TCP connection to 192.168.64.2 (the fake uplink's address, which is the range of
  Doze's own VMs on this Mac) for up to 200 ms. The engine now honours it (default `true`: no change outside the
  tests); the suite takes 7.5 s instead of 28.7. And `tests/net.rs`'s `free_port` took a port of the ephemeral
  range, which another test's listener or connection could take before the engine bound it ("address already in
  use", 1 run in 30 at 32 threads); it now picks one in 20000-32000, free on every address.
- And an engine race this uncovered, `docker restart` of a published port (`engine/listen.rs`): with the tests'
  connections no longer taking 200 ms, `a_container_with_a_published_port_restarts_fifty_times` failed at restart
  1 to 9 with "address already in use" in 42 runs of the suite in 60 at 32 threads under load (0 in 60 at 8
  threads; never alone). Measured at the failed bind: no descriptor of this process held the port (a scan of
  `/dev/fd`), and the port bound again 36 us to 40 ms later: the kernel lets go of a listener's address a moment
  after its last descriptor closes. Now an address this engine let go of in the last 5 s (`ports_let_go`) is
  tried again for up to 1 s when it is "in use"; a port another process holds still fails at once. Test
  `a_port_this_engine_let_go_of_a_moment_ago_is_bound_again_when_it_comes_free` (a socket of the test's holds the
  port for 100 ms after the stop; fails at once with no retry). Also,
  `close_ports` now closes its copies of the listeners' sockets before it tells the waiters the ports are let go
  (they were closed after; not shown to matter alone).
- On the coordinator's question (is the retry a symptom fix?), what was checked: SO_REUSEADDR is set on the
  listener (`listen`); the serving thread's `accept` has returned and its listener is closed before
  `close_ports` goes on (`released` is set after `serving` returns; no "not released within 2 s" in the failing
  runs); `shutdown(2)` of a listening socket fails with ENOTCONN on macOS and does not wake a blocked `accept`
  (tested), which is why `close` wakes it with a connection of its own and then waits for the thread: in effect
  the documented "wake, join, close" sequence, already in place. At a failed bind: no descriptor of the port in
  this process (a `/dev/fd` scan), nothing in `lsof` 80-120 ms later, the port free again 36 us to 40 ms after.
  (`netstat` run from inside the test process printed nothing at all: not understood, not pursued.) A standalone
  experiment of the same sequence (a Python script, not kept: listener, accepting thread woken by a connection,
  joined, closed, bound again at once) gave 0 "in use" in 18,000 bare and 6,000 woken rounds run one at a time;
  six at once ran the Mac out of ephemeral ports (each round leaves a TIME_WAIT) and was stopped, without a
  result. So the root cause is not pinned: it looks like the kernel's own release of the closed listener under
  concurrent socket traffic (XNU's bind finds a dead socket still referenced, a guess not verified), with no
  event to wait on. The retry stays, bounded (1 s) and scoped (addresses this engine let go of in the last 5 s).
  SO_REUSEPORT was considered and rejected: it would let two listeners (ours and another process's) share a port
  silently.
- Runs after all fixes (binary of the final tree): 40 at the default threads, 15 at 2, 8 at 1, 15 at 32: all
  pass, no hang; the new rebind test alone 200/200. With the fixes before the last test's own retry: 50 at 32
  threads and 50 at 8 threads under 6 `yes`, all pass; 25 beside the five crates' `cargo test`, all pass; the two
  framed session tests 900 times (600 + 300, under load), all pass.

## Linux host, fourth session (3 Dec): the 6.8 gaps, both head-to-heads, the disk-full test

Built from ffbd92ebb plus the fixes below (`build.sh`, both tarballs, `--target-dir target-linux4`), installed in
both VMs with `reinstall.sh`; the harness copy in each VM's `~/e0` refreshed from the repository
(`linux/out/refresh-e0.sh`, git-ignored: rsync of h2h, engine, s2, idle, linux and lib.py).

### Published ports, requests/s on 6.8: the client, not the path

The 6.8 row (10,720 req/s against Kiri's 14,360) was the kernel's translation, in effect: `nft list table ip
doze_containers_ports` had the port in `dnat_in` and `dnat_out` while the row ran, and nothing was relayed. Measured
beside it in one session (`linux/out/portsab.sh`, the row's own client, 2,000 requests, a connection each):

| path (6.8) | 8 threads (the row) | 1 thread | CPU busy at 8 |
|---|---|---|---|
| Doze, kernel translation (127.0.0.1) | 10.2-11.3k | 11.3k | 48-50% |
| the container's own address, no translation (Doze's or Kiri's) | 10.2-11.4k | 12.6-12.8k | 46-49% |
| Doze's relay (127.0.0.1 of a container with a sleep rule) | 12.5-13.7k | 5.8k | 75% |
| Kiri (its relay on loopback) | 14.3-15.7k | 5.7k | 77% |

One connection at a time the kernel path is twice a relay's rate; with 8 threads it does not move, and the VM's
CPUs are half idle. The row's client is a thread pool in one Python interpreter: a profile of the whole VM (`perf
record -a`) during it shows python3 in the interpreter lock's handoff (`PyEval_SaveThread`, `pthread_cond_signal`,
futex waits) and 69% idle. A relay's longer round trip lets the threads overlap; the kernel path's short one does
not. The same requests from 8 client processes (`linux/out/rpsproc.py`): Doze's kernel path **45-66k req/s**,
Doze's relay 16.7k, Kiri 16.1-16.4k.

- Kept: the kernel's translation (no engine change). It is the fastest path for any client that is not one
  interpreter's threads, and Docker's own design for non-loopback addresses.
- The harness has a second row now, `requests/s (8000 requests, a connection each, 8 client processes)`
  (`h2h/sections.py` `_rps_procs`); the thread row stays as it was. On 7.0: Doze 54.2k, Kiri 14.5k, dockerd 25.9k
  (the thread row there: Doze 15.7k, Kiri 13.0k, dockerd 18.3k, whose loopback goes through `docker-proxy`).
- Seen on the way: requests to the container's own address and to 127.0.0.1:PORT mixed within a minute collapse to
  1-3.5k req/s with 1 s connect stalls: both are the same 4-tuple at the container (the translation's source is
  the bridge's address, as a direct connection's is), whose `TIME_WAIT` holds the other path's timestamps, and the
  SYN is dropped (PAWS). Only with more than ~14k connections a minute through both; one path alone stayed at
  45-66k over 24k connections.

### Disk used on 6.8: what earlier sessions left, and two leaks

`du` of `/var/lib/doze-containers` at the row: 1.5 GB of volumes (`buildx_buildkit_default_state` 1.2 GB from the
kill tests' BuildKit builder, `pc-wvol` 0.3 GB from the power cuts), images the run does not use (BuildKit,
buildpack-deps, node, registry), and **20 writable layers of no container (150 MB)**. Kiri's store had leftovers of
its own (10 images), and its `/var/lib/kiri/layers` keeps 1.7 GB of unpacked layers after every image and
container is removed (`docker system prune -a --volumes`); ours is then 1 MB.

The 20 writable layers were ours:
- **`rm` of a container the agent did not hold** (one prepared by an agent that has since gone: killed on a host,
  or, on macOS, a VM that slept and woke) sent the agent nothing, and the layer stayed on the data disk for good.
  The engine now always asks the agent to release it (`engine/remove.rs`); the agent's release of a container it
  does not hold already cleared the writable layer, and now also the anonymous volumes named
  (`agent.rs`). The volumes named are only those no other container record uses. A container removed while no
  agent runs is kept as garbage with its anonymous volumes now, released at the next wake.
  Tests: `removing_a_container_an_earlier_agent_prepared_clears_what_it_left`,
  `a_container_removed_with_no_agent_up_has_its_volume_released_at_the_next_wake` (`tests/rm_volumes.rs`),
  `releasing_a_container_not_held_removes_the_anonymous_volumes_it_names` (agent); each fails without its fix.
  Checked in the VM: `rm -v` after `kill -9` of the agent removes the layer and the volume (at the next wake).
- **A writable layer with no record** (an agent killed while it released a removed container: on a host the release
  runs after the answer, and the record goes with the answer): a new agent on a host releases every directory of
  `host/containers` whose id has no record (`reconcile.rs` `release_strays`). Test
  `on_a_host_a_new_agent_releases_writable_layers_no_container_owns`. In the VM: 34 directories -> 16 (one per
  container), 149 MB -> 0.5 MB.

### The first run after a pull, and a flush of the host's file system

Traced on 6.8 (`linux/out/trace-first.sh`, `DOZE_CONTAINERS_TRACE`): the agent's `start` of postgres spent
**19-33 ms in its volumes step**, warm runs included. postgres:16's `VOLUME` is an empty directory; the copy-up
made its marker, flushed it, copied nothing, then `syncfs` on the volume: on a VM the agent's own data disk, on a
host **the host's whole file system**, with every pending write of every program (after a pull, hundreds of MB of
layers). And the agent's shutdown (each time the engine idles, on a host) ran `sync()`, every file system of the
host.
- An empty directory of the image now takes no marker and one flush of `_data` (a cut before it leaves an empty
  volume, which is filled again at the next start); a non-empty copy on a host flushes the copied files and
  directories one by one; `syncfs` stays for a VM's data disk. No `sync()` at an agent's shutdown on a host
  (`linux/volume.rs`, `linux/runtime.rs`).
- Test (ring b, `onhost.rs`): `on_a_host_filling_a_volume_flushes_the_copy_and_not_the_hosts_file_system`, the
  agent under `strace -f -e trace=syncfs,sync` (strace added to ring b's container): fails without the volume fix
  (`syncfs` twice) and without the shutdown fix (`sync()`), passes with both. A test by `Dirty:` of
  /proc/meminfo was tried first and dropped: the loop device's own background writeback made it flaky.
- The volumes step: 19-33 ms -> 0.4-3.7 ms; postgres warm runs 43 -> 26 ms (6.8, under load).

The first run after the pull, in one session (`linux/firstrun-ab.sh 3`, Kiri cold = its `/var/lib/kiri/layers`
emptied with the daemon stopped, warm = what `rmi` leaves there):

| | Doze | Kiri cold | Kiri warm |
|---|---|---|---|
| 7.0 (file-backed EROFS) | 42 / 45 / 50 ms | 1,297 / 1,311 / 1,311 ms | 11 / 13 / 13 ms |
| 6.8 (loop devices) | 45 / 46 / 67 ms | 1,169 / 1,194 / 1,268 ms | 12 / 12 / 21 ms |

The head-to-head's row is Kiri warm (it removes and pulls the image in one store). What is left of ours on 7.0
(traced): `prepare` 1.4-15 ms (EROFS mounts of 13 layers, loop devices on 6.8), `volume-create` 2-3 ms (four
flushes: kept, it is what makes a volume whole after a power cut), `start` 7-8 ms, then postgres reading its
binary and libraries for the first time through EROFS. Kiri warm reads plain files already in the page cache.

### The disk-full test on 7.0: the kernel's large folios

Ring b's `a_full_data_disk_is_the_containers_trouble_and_not_the_agents` failed on 7.0 only. `diskfull-probe.sh`
(extended): after `dd bs=1M` is refused, 7.0 still has **10-20 blocks free** to writers without the capability
(6.8: 0), and they take the small writes that follow. By write size on 7.0: 1 MiB and 256 KiB leave 20 blocks,
64 KiB leaves 4, 16 KiB and 4 KiB leave 0, direct writes of 1 MiB leave 19; 6.8 fills to 0 at every size. A write
is reserved in pieces as large as its folio (ext4's large folios, from 6.16) and refused whole when the rest is
smaller. Once the disk is full to the block, every case of the probe is refused on both kernels (ext4 directly
without CAP_SYS_RESOURCE, overlayfs mounted with or without it, and a writer with it through overlayfs: overlayfs
does not pass the capability to the upper file system). Kernel behaviour, nothing of ours: the test's hog now
ends its fill with `dd bs=4k`, and passes on 7.0 and 6.8.

Ring b on 7.0 (all of tests/linux): 59 of 59 after that and one more test fix (`streams.rs` `emptied`: the agent's
shutdown removes the cgroups since 2 Dec, so a cgroup that is gone is empty); the agent's unit tests on Linux 212
of 212. On 6.8 (kernel 6.8.0-151 since the VM's update): 59 of 59.

### Head-to-head, kernel 7.0 (`h2h/results/linux-7.0-final`, all three, n = 10, `--idle-short`, 15:44-18:01)

Against Kiri **15 WORSE, 13 better, 40 equal**; against dockerd **3 WORSE, 41 better, 18 equal**.

Behind Kiri, each with its cause:
- memory of the engine's processes, 8 rows (agent stopped 6.4 against 3.9 MB; engine up 8.3-8.9 against 5.2-7.5):
  our daemon is 6.4-6.9 MB PSS against 3.9-5.8, our agent 1.9-2.0 against 0.7-0.8. Not worked on this session.
- `docker run` warm, the engine's part 9.4 against 6.8 ms (the whole row equal: 20.4 against 17.2); a cold service,
  CLI launch to first connect 18.3 against 6.0 ms and the engine's part 53.4 against 8.7 (the whole row better:
  75.8 against 122.1 ms, since Kiri's daemon start is timed before its connection).
- 1 GiB download through a port 18.1 against 19.8 GB/s: the kernel's translation through the bridge against Kiri's
  splice relay on loopback (bulk; the request rows are ours: thread row 15.7k against 13.0k, processes 54.2k
  against 14.5k, first byte 0.04 against 0.18 ms).
- container to container TCP 6.23 against 6.62 GB/s (6%): new in this run, not traced.
- ping by name 0.14 against 0.11 ms.
- postgres's first run after its pull 46 against 26 ms: Kiri warm (above).

Better than Kiri: warm `docker run` 20.4 (equal) and after 30 s idle 28.1 against 41.3 ms, after 120 s 35.3
against 42.0, a cold service 75.8 against 122.1, 200 runs 95 against 102 ms each (83 against 77 runs/s), idle
memory with 60 s settle and idle CPU, the port's first byte and both request rows, disk 2,150 against 2,445 MB
(Kiri's `/var/lib/kiri` there still held unpacked layers of earlier sessions). Pull 14.5 against 13.8 s: equal.
Behind dockerd: the CLI's own launch to first connect 6.6 against 5.3 ms, the thread request row 15.7k against
18.3k (`docker-proxy` relays loopback; the process row is ours, 54.2k against 25.9k), ping by name.

### Head-to-head, kernel 6.8 (`h2h/results/linux-6.8`)

Doze's and Kiri's sections 4 and 9 measured again (18:25-18:35) with the fixes, dockerd's sections 2-9 added
(18:35-19:14), Doze's section 8 again (its battery's pull had met public.ecr.aws's 429); the rest is the 2 Dec run
(efc9ad67d). Both stores emptied of what earlier sessions left first (`linux/out/cleanall.sh`). Against Kiri
**13 WORSE, 14 better, 38 equal**; against dockerd **1 WORSE, 46 better, 15 equal**.

| row (6.8) | before (2 Dec) | now | Kiri now |
|---|---|---|---|
| requests/s, 8 threads | 10,720 | 11,203 | 14,844 |
| requests/s, 8 processes (new) | | **62,971** | 17,689 |
| disk used, images of the run | 3,560 MB | **1,578 MB** | 1,079 MB (2,349 before) |
| postgres's first run after the pull | 71.2 ms | **53.3 ms** | 23.1 ms (one of three 1,246: cold) |
| battery | 26 of 28 (429) | 27 of 28 | 27 of 28 |

Behind Kiri, each with its cause:
- memory of the engine's processes, 8 rows (daemon 6.1-6.8 MB PSS against 3.7-5.9, agent 1.9-2.0 against 1.2-1.3).
- requests/s with 8 threads: the client's interpreter lock (above); with 8 processes Doze is 3.6 times Kiri.
- disk 1,578 against 1,079 MB: by design, not a leak. Doze converts every layer it pulls into EROFS (1,167 MB for
  the 43 layers of the run's 8 images, beside 412 MB of compressed blobs); Kiri unpacks a layer only when a
  container first runs it (567 MB for 42 layer directories of the images it ran, beside 513 MB of blobs; its agent
  had dropped the 1.7 GB of earlier unpacked layers when it started). The price of Kiri's way is its first run (1.2
  s cold); ours, the disk. Compressed EROFS (lz4) would shrink our copy: not built.
- postgres's first run after its pull 53 against 23 ms: Kiri warm; cold it is 1.2 s.
- a cold service, the engine's part 38.5 against 24.7 ms (the whole row better: 54.9 against 149.2).
- ping by name 0.14 against 0.11 ms.

Behind dockerd only the 8-thread request row (11.2k against 14.6k, `docker-proxy` on loopback; processes 63.0k
against 30.5k).

### Fedora 44 (`dzlin-fedora`: arm64, vz, 4 CPUs, 4 GiB; kernel 6.19.10, btrfs, SELinux enforcing, nftables)

Made from Lima's `template://fedora-44` (the image from download.fedoraproject.org), `moby-engine` 29.9.3 as the
oracle (installed, disabled). `dzc doctor`: every required check ok, EROFS from a file (6.19), layers file-backed.

- **SELinux, found and fixed**: every pull failed "io: Permission denied". `strace` of the daemon: `connect(...,
  443) = -1 EACCES`; the audit log: `avc: denied { name_connect } for comm="client" dest=443
  scontext=system_u:system_r:init_t:s0 tcontext=system_u:object_r:http_port_t:s0 tclass=tcp_socket
  permissive=0`. The binaries in `/usr/local/lib/doze-containers` are `lib_t`, and systemd starts a `lib_t`
  program in its own domain, `init_t`. `install.sh` now labels them `bin_t` (as anything in `/usr/local/bin`), with
  a `semanage fcontext` rule when semanage is installed (so a relabel keeps it; `uninstall.sh` removes the rule),
  else `chcon`. The daemon and agent then run as `unconfined_service_t`, as any service installed by hand; no
  denial of ours after that. SELinux stays enforcing throughout.
- Denials seen during the battery, both expected refusals of what a container tried, not of the engine:
  `avc: denied { mmap_zero } for comm="check" scontext=...unconfined_service_t... tclass=memprotect` (a battery
  step maps page 0 and must be refused) and `avc: denied { signull } for comm="systemd-coredum"
  scontext=system_u:system_r:systemd_coredump_t:s0 tcontext=...unconfined_service_t... tclass=process` (the
  core dump of a container process the battery crashes).
- Not done (a difference from Moby, found by the differential): containers are not SELinux-labelled. Moby with
  container-selinux runs each as `container_t` with an MCS pair and its files as `container_file_t`
  (`ProcessLabel`, `MountLabel` in inspect); ours run unconfined, as the engine does. Confining them needs our own
  policy or container-selinux's types: not built.
- Battery 27 pass, 1 n/a (testcontainers: no venv); differential against moby-engine 52 of 54 (the two known,
  plus `MountLabel` and `ProcessLabel` empty, above); exec/attach stress 0 wrong, 0 hung; ports stress 12.6-14.0k
  req/s over 50,000 connections, daemon 28 fds, 13 threads, flat; `scenarios.sh` 31 pass, 0 fail; `ports.sh` all
  pass, kernel 18.1-19.5k req/s, relay ([::1]) 12.7-12.9k (once 1.6k, right after the ports stress: below).
- The relay's 1.6k once is the `TIME_WAIT` crossing found on 6.8 (above): the relay connects to the container from
  the bridge's address, as the kernel path's masquerade does, and right after 50,000 kernel-path connections
  their tuples are still in the container's `TIME_WAIT` with other timestamps. Not reproduced in two more runs.
  Open: rare (more than about 14k connections a minute through both roads), not fixed.

### Handover (3 Dec, evening)

All three VMs stopped, not deleted (`dzlin-new` 7.0, `dzlin-old` 6.8, now on 6.8.0-151 after the VM's own update,
`dzlin-fedora` 44). Results copied into the repository (`h2h/results/linux-7.0-final`, `linux-6.8`; the 6.8 run
before this session's re-measure is in the VM at `~/e0/aborted/linux-6.8-before-3dec`). The tree passes the five
crates' tests on the Mac and clippy on the host and both musl targets.

Left, for the owner's call: the memory of the engine's processes against Kiri (about 3 MB PSS, every memory row);
disk against Kiri's unpack-at-first-run (compressed EROFS, or converting later); postgres's first run against
Kiri's warm cache; container-to-container TCP 6% behind on 7.0 (not traced); 1 GiB through a port on 7.0 (kernel
path against Kiri's loopback splice); the `TIME_WAIT` crossing of the two port roads; SELinux labels for
containers; a real x86-64 host and WSL itself.

## 7 Dec: a framed-session test that failed once on CI's Mac (the lost half-close wake-up, in the test's guest)

`framed::tests::a_session_that_ended_whole_gives_its_connection_back_for_the_next` failed once on the macOS runner:
after a session wrote its input and its end frame, neither the echo nor the end came back within the 5 s bound.

- Reproduced: three threads running the test's five sessions over and over in one process, beside two threads
  opening and closing socket pairs: a session stalled in every one of 5 runs (2 or 3 of the 3 threads each, between
  rounds 2 and 2,720; about 1 session in 15,000). Alone, or as 12 processes of the tests that ran beside it on
  CI, it passed 3,000 runs and 18,000 runs.
- Traced (`sample`, and a record of what the relay's upward thread did): the engine's side was whole. The agent's
  relay (`doze_guest::session::relay`, which the test's fake guest runs on the Mac) had passed the input to the
  handler's socket pair and half-closed it, `shutdown(SHUT_WR)` returning 0, and the test's handler was still
  asleep in `read_to_end` on the other end. It is the loss `docker::split_hijacked` records: macOS now and then
  does not wake a `read` asleep on a Unix socket when the peer half-closes just as it goes to sleep. A bare socket
  pair shows it with nothing of ours: write, `shutdown(SHUT_WR)`, a reader with a 2 s timeout: 3 ends missed in
  240,000, each there at once on the next read; a full close in place of the half-close, 0 in 240,000.
- Not the engine: the pool handed out the right connection, both end frames were written, and the relay runs in
  the VM, on Linux, which wakes the read. The engine's own reads of a client that may half-close wait in `poll`
  already (`Bounded`).
- Fix (tests only): a test's reader of a direction that a relay or `Framed::unix` ends by a half-close waits in
  `poll` (`testkit::read_to_end`: the framed tests' handler and socket, the fake agent's upload, `tests/framed.rs`);
  doze-guest's own relay tests, which have no `poll` on a Mac, read with a 50 ms bound and read again. With it the
  same churn ran 31,200 rounds (156,000 sessions) in 8 runs with no stall.
- Left: `Framed::unix` (`framed.rs`, the "framed-down" thread) ends its socket pair's direction with a half-close,
  and its one user (`engine/vm.rs`, a container's connection to the engine's socket) reads the other end with
  plain blocking reads (`serve.rs`, `docker/http.rs`) until the connection is taken over. If the end lands as such
  a read goes to sleep, that connection's thread and its hold (the one that keeps the daemon from its idle exit)
  would stay. Not reproduced, not changed here.

## 7 Dec, later: every read of a Unix socket that a half-close can end waits in `poll` (`readable.rs`)

What the entry above left: a container's connection to the engine's socket (`engine/vm.rs`) is served through
`Framed::unix`'s socket pair, whose direction towards the API's server ends with a half-close, and the server read it
with plain blocking reads. macOS can leave such a read asleep (above), and the connection's thread then keeps its
hold: the daemon never takes its idle exit.

- Reproduced in place (`tests/enginesock.rs`, the ignored stress; the test speaks the agent's side of the session
  in frames, the engine's side is the real path: the `socket-connection` event, `Framed`, `Framed::unix`,
  `serve::connection`, the API's server): 6 threads, each connection a ping and the program's end the moment its
  answer is read. With the waits taken away (`DOZE_CONTAINERS_UNBOUNDED_READS=1`): **9 connections of 2,400,000
  never ended, and 9 holds stayed held**. With them: **0 of 2,400,000, no hold held**.
  To run it (about five minutes each; `ROUNDS` is the count per thread, 400,000 by default):
  `cargo test -p doze-containers --lib -- --ignored --nocapture a_program_s_end_never_strands`, and the same
  with `DOZE_CONTAINERS_UNBOUNDED_READS=1` before it.
- Change: one helper, `readable::wait` (`poll(2)` for `POLLIN`, with or without a bound), which says once what the
  kernel does and how often. Through it now: the first read of every accepted connection (`serve.rs`), every read
  of the API's requests and their bodies (`docker/http.rs`, `Conn::fill`, by `Stream::await_readable`; a TCP
  connection of the registry has nothing to wait for there), every read of the control protocol (`control/mod.rs`,
  `Waited`), the read of `Framed::unix`'s pair by its "framed-up" thread, the reads of a connection taken over
  (`docker/mod.rs`, `Bounded`, which had its own `poll`), and the tests' `testkit::read_to_end`.
- The other blocking reads of a Unix socket, and why they stay: the helper's hand-over and admin sockets
  (`handover.rs`, `vmm.rs`: the helper closes, it never half-closes); the agent's control connection and every
  stream of the agent's on macOS (`agent.rs`, `framed.rs`, and their users in `engine/` and `streams.rs`: a
  handed-over vsock connection, ended by frames; on a Linux host they are Unix sockets, and Linux wakes the read);
  `docker::http::peer_gone` (does not block); published ports (`engine/ports*`, TCP and UDP clients). A client of
  ours that reads to the end of a connection the engine took over (`dzc`, the docker CLI) can sleep through the
  engine's `shutdown`, for at most the 1 s of `SAFETY_BOUND`: the reader's descriptor then closes, and a close
  wakes it (0 lost in 240,000).
- Bounded tests: `readable::tests` (an end that came before the wait is seen from the socket's state, with no
  event; one that lands during the wait ends it); `tests::enginesock`: 50 connections from a container each end
  and give back their hold, and a connection whose end came before any read still gives back its hold and the
  daemon may exit. A lost wake-up itself cannot be made to happen on demand: the stress is its proof.

## 2026-12-25: a bound folder taken away and made again

- The fault, on 0.1.10 and 0.1.11 alike (real VM, busybox, `git switch` away from and back to a branch with the
  folder): every start after it, of a container that existed before, had an **empty folder** and no error, as long as
  the VM stayed up. With the old folder moved instead of deleted, the start failed: "its share: operation not
  permitted". Removing the container and making it again hid it (its share went with it), and so did a new VM.
- Who refuses: macOS's file server behind the bind device. It opens a `VZSharedDirectory` once and keeps to that
  folder. In a second mount of the device, in a privileged container, the share's name showed the deleted folder (0
  entries), or the moved one ("Permission denied" for what is in it), while the path on the Mac held the new one.
  The helper's `binds` op keeps the object of a path that stays (it must: a new one cuts running binds), and the
  daemon named a share by its path alone, so nobody saw a difference. Moving the first folder back revived it.
- Not `e8eac2e` (one change of the set at a time): the two versions answered the same in every step.
- A second fault beside it: a file replaced by a rename, or a folder made again inside a shared folder, was bound as
  the dead one by a start within about 0.3 s: 52 of 60 on 0.1.10, 60 of 60 on 0.1.11. The guest
  remembers names, and the file event that makes it look again came later than the start.
- The mend: a share's name holds the folder's device and inode (`engine/binds/folder.rs`), a start shares anew what is
  another folder now, the agent takes the new name for the path and lets a share go that only ended containers bind,
  and it has the host asked again for each name of a source (`linux/tree.rs`, `look_again`). Measured after it: every
  step right, 0 of 60 dead.
- A run that has the old one says so in its log (`engine/binds/replaced.rs`). Not done: giving a running container the
  new folder. That needs a mount made in its namespace by the agent, and a request for it in the protocol.

## 2026-12-25: images pulled side by side

One lock, `engine.pulling`, was held for the whole of a pull, a commit, a build step and the last part of a load, and by
every removal of images. With a registry that took connections and never answered, a healthy image waited 72 s.
What the lock had been protecting, found by reading every place that took it, and what does so now:

- The collector (`rmi`, prune, `disk.reclaim`, `builder prune`) deletes every blob and layer file no image names, and a
  writer's have no name until its image is recorded. Now writers are counted under the engine's lock and the
  collection is owed until the last one ends. Loads had this already while they read their archive
  (`loads_reading`); it is the one mechanism now, for layer files too. The price: a removal during a pull frees its disk at
  the pull's end.
- `diffids.json` was read at a pull's start and written whole after each conversion: two pulls would lose each other's
  entries. Now read and written again for each entry, under a lock of its own.
- One conversion for each layer over the same layers, and one download for each blob: each is claimed now.
- The same image asked for twice: the second found it fresh. Now it joins the first.
- The memory and threads of a pull were those of one. Now bounded by turns.
- The progress events needed nothing: each names its image. There is no check of the disk's room in a pull.

Tests: `tests::pulls`, and the units of `once.rs` and `turns.rs`.

## 2026-12-25: what a review of the two changes above found

Each with a test that failed first (`tests::collected`, `tests::pulls`, `tests::replaced`):

- Two pulls hung for ever, with their turns and the collector held, when a registry refused them two layers they
  share and each had claimed the one the other came to next: a claim was let go only with the bytes or with the pull.
  Now it goes with the refusal (`shared.rs`).
- A folder replaced between a start's look at it and the helper's open of it was shown under the name of the one
  before; a link put there in that moment led out of what the rule of binds had passed. A start now looks again
  until there is nothing to change.
- The builder's pushes were not counted as writes: a collection between a blob and its link took the blob. Older
  than the change, but a pull's end collects now, so it can come at any moment.
- What a build pushed stayed linked for ever when the build was given up or its engine killed, and so did the parts of an
  index beside the image. A build's whole repository goes with its end, and those of a killed engine at the next open.
- After a kill with a collection owed, or a pull that did not end, `disk.reclaim` had no image to remove and so
  collected nothing.
- A container could be made of an image removed while its request was worked out, and never start.
- A collection cut short could leave a converted layer without its directory index, and no image with a layer over it
  could be pulled again. It is converted again. A layer whose conversion the disk stopped at its last step left the
  file until the next start.

Not changed: a pull that failed is said to its client only when its other downloads have ended, and one of those may
be waiting for another pull's layer.

## 2026-12-25: a whole project's wake took ten seconds

A Compose project (nginx, an API run by bun, Postgres 18, Valkey 9, Mailpit; `dev.doze.sleep=25`, one network), used
again after its own sleep: 10.0 s at worst, less the longer it had slept, and 0.2 s from 11 s on. The API never got its
SIGTERM (the first process of a pid namespace without a handler for it: the kernel throws the signal away), so its end
took the whole grace and a SIGKILL; the container reads asleep from the beginning of its end, and its wake waited for
the container's lock. The neighbours were never the wait: each was up in 13 to 28 ms and listened 20 to 45 ms later. Put to
sleep by hand it looked quick only because the sleep's own answer took those ten seconds.

| the same project, a use as soon as all read asleep | before | after |
|---|---|---|
| slept by its rule, median (worst) | 10,019 ms of 10 (10,071) | 442 ms of 12 (576) |
| slept by hand, median (worst) | 203 ms of 10 (240) | 222 ms of 12 (267) |
| `container.sleep` of all five | 10.8 s | 0.65 to 0.8 s |

What is left of the half second is the ends of the others: Mailpit takes 0.35 s over its own.

The first build of this still took ten seconds in 2 wakes of 12: bun, just thawed, starts threads, and the C library blocks
every signal for that moment, so the agent took it for a program that waits for its signals by hand. A blocked signal is
looked at again, for up to 20 ms (then 72 ends of nine such containers by their rule, none slow).

A neighbour that also listens on a port the kernel chose was waited for ten seconds, as that port never came back: 10.03 s,
now 1.1 s.

The API ended with 1 in three ways, each now closed and held by a test:

- a use of the database (`psql` at its published port) woke the API first: "Failed to connect to db:5432", every time;
- Postgres listens before it answers. Of 60 first queries to a Postgres just woken in a busy VM, 44 were refused with
  "the database system is starting up"; the API met it once in some 100 wakes. The neighbour's health check is asked now;
- a freeze in flight when a neighbour was used was not taken back (found by reading, not seen in a run). The database then
  takes connections (the kernel does) and answers none; bun's client gives up after 30 s. With `docker pause` in place of
  the freeze the API ends just so. It would explain first answers of 18 to 20 s seen before (ten for the API's end, ten for
  its port), which no run here showed.

## 26 Dec: a published port beside another program's was never let go

`Bound::close` woke its thread with a connection of its own to 127.0.0.1:PORT. macOS gives a port's wildcard to one
program while another holds it on 127.0.0.1, and the connection then reached the other: the close took 2 s, the listener
stayed, and every later start of the container failed with "address already in use" until the daemon ended. Seen with an
`ssh` tunnel on port 3300. The names' listeners were closed the same way, by their public address, and UDP sockets by a
datagram to themselves; macOS refuses a UDP wildcard beside 127.0.0.1, so no such failure is known there.

Now the thread waits in `poll` for the socket and for a pipe (`engine/closing.rs`), for TCP and UDP, published and
named, on macOS and Linux. That took the place of the shutdown that woke the thread on Linux, the flag beside it and the
second descriptor of the socket; a listener costs one descriptor more (three, for two). The listener does not block, for a
client may leave between the wait and the `accept`; a UDP socket does, for the threads that answer send on copies of it.
Whether a wildcard beside another program's 127.0.0.1 should be refused is not decided here.

**What a review found in it, the same day.** None of it was in a released engine; all are held by tests now.

- A process in `sigwait` was taken for deaf and killed unasked with everything behind it: our own init, `tini`.
  The kernel keeps such a thread's true mask in `real_blocked` and `/proc/PID/status` shows the other. Each
  thread's system call is asked now, three looks in a row must agree, and every doubt gives the whole grace.
  In a real guest, arm64 and amd64, the trap of a program behind `--init` or `tini`, and of one in `sigwait` or in
  `sigtimedwait` over and over, ran in none of the ends before and in all of them after; `dumb-init`, `signalfd`, a
  `sigwait` thread and a handler were heard before too; bun and `sh -c` without a handler still end in 0.1 s. The
  valkey image starts with `tini`, so the project above had it too.
- The thread that wakes what depends on the used container went on after `docker stop` of that one, and booted the VM again
  after the engine's stop.
- A neighbour started again while it was waited for cost each later use ten seconds.
- A younger neighbour without labels was woken after the use was served. Only a label puts one there now.
- A health check at its own time that met the wake's was put on record as a failure.

**And a second review:**

- A use of a database waited ten seconds for the health check of an API without labels, which asked that database. Only a
  neighbour that the used container needs by its labels, or another one woken before it, has the whole wait for its
  check now, any other 1 s.
- A use that was waiting for a neighbour when the engine was stopped went on after it and booted the VM. So did the second
  asking of one connection, a `docker start` and a `docker restart`. They are refused. A start already under way
  was not seen by the stop, which then failed ("the VM is still in use"); it is waited for and stopped with the rest.
- A container put to sleep by hand while a use waited for it forgot which ports it had listened on.
- The used container itself, asleep since before the daemon started, was not waited for before what depends on it.
- A handler installed between the last look and the signal got no grace.
- The engine's stop waited for a container going to sleep before it stopped the others: 10 s and 10 s.
- A UDP socket that failed was read again without a pause.

## 26 Dec: a client that did not read stopped the VM

Reported as "about 90 MB piped into `docker exec -i`, and after that the container's execs hung". `docker exec -i` alone
passed at 1, 20, 90 and 300 MB. Two defects were found beside it:

- `docker run -i IMAGE cat < FILE` hung for ever from 1 MB on. The thread that reads a process's output first wrote all
  that had been typed before the start, and the hub's lock was held during each write of input. The process could not
  write its output, so it did not read its input. What was typed early was also kept without a limit. Now nothing is
  locked during a write, early input goes in from a thread of its own, and past 256 KiB of it the client is held back.
- Any stream the engine did not read stopped every connection of the VM (`crates/doze-session/NOTES.md`). The hang above
  was one way to get there; a client that does not read is another. Sessions now have windows.
