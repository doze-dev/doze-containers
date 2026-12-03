# Doze Containers on a Linux host: build, install, test

The engine on Linux has no VM: `doze-containersd` starts the agent (`doze-guest --host`) on the host's kernel as a
root child, and containers run on the host. The design and how each piece of the VM maps is in
`crates/doze-containers/ARCHITECTURE.md` and `crates/doze-containers/notes/HISTORY.md` ("Linux host"); the results are below and in `docs/port/containers/STATUS.md`.

## Build (on the Mac, or any machine with rustup)

```sh
rustup target add aarch64-unknown-linux-musl x86_64-unknown-linux-musl
LLVM_AR=$(command -v llvm-ar) cargo xtask containers-assets --only kernel,agent,helper --linux   # both arches
# -> target/containers-assets/<version>-<commit>/doze-containers-linux-{aarch64,x86_64}.tar.gz (with the VM's set)
```

Static binaries (musl, linked by rust-lld): `doze-containersd`, `dzc`, `doze-guest`, about 4.6 MB (aarch64) and
5.0 MB (x86_64) per tarball. The one C dependency (ring, under rustls) is compiled by clang as freestanding code
(`RING_CORE_NOSTDLIBINC`), so no musl C toolchain is needed; an LLVM `ar` is (`llvm-ar`, e.g. from a Swift or LLVM
toolchain). `-j N` sets cargo's jobs; the builds go to `target/containers-assets/cargo-linux`. Each tarball holds a
`manifest.json` (commit, guest protocol, each binary's size and sha256) that `install.sh` installs beside the
binaries and the daemon checks at start. The install files are in `crates/doze-containers/assets/linux/`.

## Install, use, uninstall (on the Linux host, as root)

```sh
tar -xzf doze-containers-linux-$(uname -m).tar.gz && sudo doze-containers/install.sh
export DOCKER_HOST=unix:///run/doze-containers/docker.sock      # no `docker context` needed
docker run --rm alpine echo hi
dzc doctor                                                       # what the host has; root not needed
sudo doze-containers/uninstall.sh [--purge]                      # --purge also removes /var/lib/doze-containers
```

`install.sh [--prefix /usr/local] [--group doze-containers] [--no-systemd]` puts the binaries in
`PREFIX/lib/doze-containers` (and `dzc` in `PREFIX/bin`), makes the group whose members may use the socket, and with
systemd enables `doze-containers.socket`: the socket (`/run/doze-containers/docker.sock`, mode 660, the group's)
speaks both the Docker API and the engine's own protocol, and the first connection starts the daemon, which exits
after 30 s with nothing running and nobody connected (containers that run keep it). Without systemd (WSL without
it, a container): `PREFIX/lib/doze-containers/doze-containersd --socket-group doze-containers --idle-exit-secs never &`
(without `--idle-exit-secs never` it exits after 30 s idle and nothing starts it again; stop it with
`pkill -f doze-containersd`). On WSL or any Ubuntu, `../windows/wsl-setup.sh` does the packages, the native build and
the install in one go, and `../windows/run-checks.sh` runs the doctor, a smoke test and `suite.sh` into one folder
(`docs/port/containers/WINDOWS-HANDOFF.md`).

Where things are: data `/var/lib/doze-containers` (images, EROFS layers, state, logs; `host/` holds the containers'
writable layers and the volumes, on the host's own file system), run directory `/run/doze-containers` (sockets,
`daemon.lock`, `agent/` with the agent's sockets, lock and mount state, `agent.log`, `host.json`), containers'
cgroups `/sys/fs/cgroup/doze-containers/<id>`, bridges `dzc0` (default network, 10.208.0.0/16 unless the host routes
it) and `dz-<12 of the id>`, nftables table `inet doze_containers`.

The daemon refuses to start, naming what is missing, without root, cgroup v2 (memory, pids, the freezer),
overlayfs, EROFS, nftables (with NAT, masquerade, conntrack), veth, bridge, the namespaces, seccomp or cgroup BPF.
At start it finds how the kernel mounts a layer file by mounting a tiny EROFS image on the data directory's file
system: as a file (`EROFS_FS_BACKED_BY_FILE`, Linux 6.12+) or, when the kernel answers `ENOTBLK`, through loop
devices; the log and `dzc doctor` say which.

## Test (Lima VMs on the Mac)

The VMs used (ours only; arm64, vz, 4 CPUs, 4 GiB, Rosetta for x86-64 binaries):

```sh
limactl create --name dzlin-new --vm-type vz --cpus 4 --memory 4 --disk 40 --rosetta \
  --set '.containerd.user=false | .containerd.system=false' template://ubuntu-26.04    # kernel 7.0
limactl create --name dzlin-old ... template://ubuntu-24.04                            # kernel 6.8, WSL's stand-in
# in each: apt install docker.io docker-compose-v2 docker-buildx python3 nftables iptables socat jq
#          (dockerd is the oracle; disabled while ours runs: systemctl disable --now docker.service docker.socket containerd)
```

The home directory is mounted read-only in the VM at the same path; the harness is copied to `~/e0` (h2h, engine,
s2, idle). `reinstall.sh` installs a new build in a VM (as root). Everything below runs as root in the VM.

| What | Command (in the VM) |
|---|---|
| battery (28 steps) | `cd ~/e0/h2h && bash battery.sh unix:///run/doze-containers/docker.sock /tmp/b.tsv` |
| differential against dockerd (running at the same time) | `cd ~/e0/engine && . ./env.sh && python3 differential.py` |
| exec/attach stress | `python3 exec_stress.py 2000 200` (env.sh sourced, DOCKER_HOST set) |
| published ports stress | `python3 portstress.py 25` |
| the engine's life on a host | `bash .../linux/scenarios.sh` |
| the engine's crate tests | the `doze_containers-*` test binary cross-built on the Mac, run in the VM |
| the agent's Linux tests (ring b) | `DOZE_GUEST_TESTS=... DOZE_GUEST_MKDISK=... sh .../guest-boot/test-linux.sh` (privileged container on the VM's dockerd) |
| head-to-head | `cd ~/e0/h2h && H2H_S2=~/e0/s2 python3 run.py --product doze,dockerd,kiri --out results/linux-<kernel>` |

## The test VMs (kept, stopped; reuse them)

`dzlin-new` (Ubuntu 26.04, kernel 7.0.0-28, 11 GB on disk) and `dzlin-old` (Ubuntu 24.04, kernel 6.8.0-134,
4.8 GB): `~/.lima/dzlin-*`, arm64, vz, 4 CPUs, 4 GiB, Rosetta on, containerd off. In each: `docker.io`,
`docker-compose-v2`, `docker-buildx` (29.1.3 / 2.40.3 / 0.30.1), `python3`, `nftables`, `iptables`, `socat`, `jq`,
`strace`. The distro's dockerd is installed and disabled (`systemctl start docker.socket docker.service` for the
oracle; stop it again afterwards). Doze is installed from the newest tarball under `target/containers-assets/` (`reinstall.sh`). Kiri 0.2.2's Linux engine is in
`/opt/kiri-h2h` (built from the v0.2.2 tag by `target-kiri-linux/build.sh`; the official `kiri-lite` debs, checked
against the release's SHA256SUMS, are in `target-kiri-linux/release-v0.2.2/`). The harness copy is in
`~/e0` (h2h, engine, s2, idle). Start a VM with `limactl start dzlin-new`; run only one at a time, at most one
start per 10 s.

Scripts here, all run as root in a VM: `reinstall.sh [TARBALL] [install options]` (install a new build),
`suite.sh OUT` (needs systemd; the harness is the clone's `spikes/e0-containers` unless `E0=~/e0` names a copy; battery,
differential, both stress tests, `ports.sh`, `scenarios.sh`, one after another), `ports.sh` (published-port
paths and their numbers), `scenarios.sh` (binds, volumes, sleep, daemon stop/kill with containers kept, agent kill,
engine stop leaves nothing, idle exit), `trace-run.sh [N] [IDLE]` (a run's hops: `DOZE_CONTAINERS_TRACE=1`),
`pgmem.sh` (postgres memory by kind), `firstrun.sh` (postgres's first run after a pull), `pullfloor.py` /
`pullrow.sh` (the pull beside the link's floor), `pullcompare.sh [N] [PRODUCTS]` (Doze, Doze without streaming
conversion and Kiri pulling postgres:16 cold, alternating, each beside the floor of the same minute),
`killtests.sh [ROUNDS] [OPS] [TARGETS]` (SIGKILL of the daemon or the agent during pulls, runs, builds and volume
writes, with the consistency checks after each), `powercut.sh VM [ROUNDS]` (on the Mac; `powercut-vm.sh` is its
side in the VM: `limactl stop -f` during writes, then the checks after the boot), `trace-hops.py` (the trace of
`trace-run.sh` split per run and hop; the agent's own steps of `start` are in `agent.log` under the same switch),
`diskfull-probe.sh` (ext4's reserve under overlayfs, without the engine, and what a fill leaves by write size),
`firstrun-ab.sh [N]` (postgres's first run after its pull: Doze, Kiri cold and Kiri warm, alternating). The macOS
pull row:
`../engine/pullcompare-mac.sh`.

## Results (1 Dec)

| | kernel 7.0 (`dzlin-new`) | kernel 6.8 (`dzlin-old`) |
|---|---|---|
| layer mounts | file-backed EROFS | EROFS through loop devices |
| `dzc doctor` | every required check ok; EROFS from a file: yes | every required check ok; EROFS from a file: no (`CONFIG_EROFS_FS_BACKED_BY_FILE` absent) |
| battery (28 steps) | **27 pass**, 1 n/a (testcontainers: no venv in the VM) | **27 pass**, 1 n/a |
| differential against dockerd 29.1.3 (both running) | **52 of 54** the same | **52 of 54** the same |
| exec/attach stress (2,000 execs + 200 runs, 8 at once) | 0 wrong, 0 hung; exec median 19 ms | 0 wrong, 0 hung |
| ports stress (50,000 connections) | 10,736-11,633 req/s, flat | 10,505-11,690 req/s, flat; daemon 21 fds, 11 threads throughout |
| `ports.sh` | all pass; kernel path 16.5-17.7 GB/s and 21.5-22.6k req/s, splice relay ([::1]) 18.2-18.4 GB/s and 13.2-13.3k req/s | all pass; kernel 16.7 GB/s, 14.8-15.0k req/s; relay 16.2 GB/s, 12.8-15.3k req/s (one run gave 1.5k, not reproduced) |
| `scenarios.sh` (36 checks) | all pass | all pass after the fix of the takeover race (it failed there: "taken over: exec works") |
| engine crate tests on Linux | 144 passed, 3 ignored | not run (the same binary as 7.0) |
| agent ring b (privileged container on the VM's dockerd) | unit 211 passed; tests/linux 57 of 58, the 4 new host-mode ones included; fails: `a_full_data_disk_is_the_containers_trouble_and_not_the_agents` (see below) | not run |
| power cut (`limactl stop -f`) | state consistent after boot: a container without restart policy exited 255, `restart=always` came back at the first use; a volume's postgres data intact (10,000 rows). Once, an earlier cut showed a no-restart container running after the boot: not reproduced | not run |
| x86_64 build under Rosetta (on 7.0) | daemon, pulls (arm64 images, the kernel's arch), networks, volumes, `docker info` work; **containers cannot start: Rosetta does not implement `clone3`** (ENOSYS); battery 6 pass, 21 fail for that reason. A real x86-64 host is untested | not run |

Ring b's one failure on 7.0: the container that fills a 96 MiB data disk never prints `layer-refused` (its write
to its own writable layer on a full disk is not refused), and the test times out waiting for that line. It passed
on Colima's 6.8 before; it is the VM-mode test (no `--host`), so it is about the kernel and not the host mode.
Not investigated; a guess to check first: overlayfs on 7.0 no longer drops `CAP_SYS_RESOURCE` from its mounter, so
the reserve takes the write.

The two differential differences are known from the Mac (`docker logs --tail 1` when stdout and stderr are written
within microseconds: the agent reads its two pipes and cannot know their order; network inspect lacks
`IPAM.Config[].IPRange` and Moby's `Status.IPAM` counts).

**The head-to-head on kernel 7.0** (`h2h/results/linux-7.0/REPORT.md`, ignored by git with the other results; n = 10,
`--idle-short`: the long idle gap 120 s, not 300; run before the release, resume and zlib fixes below): against Kiri
**20 WORSE, 12 better, 35 equal**; against dockerd **2 WORSE, 40 better, 19 equal**.

- Against dockerd, WORSE only on the port rows: Docker's DNAT reached 19.4k req/s and 19.8 GB/s, Doze 15.4k and
  18.3 GB/s. Better: memory 7.7 MB against 178 MB idle, `docker run` 22 against 105 ms warm, a cold service 73
  against 449 ms, 200 runs 105 against 326 ms each, pull 16.3 against 18.9 s, postgres's first run 55 against 194 ms.
- Against Kiri, WORSE: memory of the engine's processes (daemon 6.0-6.6 MB PSS against Kiri's 3.9-5.8; agent 1.6-2.0
  against 0.7-0.8; rows of 1-3 MB); the start rows (warm 22.3 against 16.3 ms; after 30 s and 120 s idle 45.7 and 46.6
  against 32.7 and 33.3; their engine parts 14.3 / 27 against 6.5 / 13); the engine part of "cold: service stopped"
  (55 against 8.9 ms, but the whole row is better: 73 against 121 ms, since Kiri's daemon start is timed before its
  connection); ports download 18.3 against 19.8 GB/s (Kiri relays loopback with splice); ping by name 0.13 against
  0.11 ms; pull 16.3 against 14.4 s; postgres's first run after a pull 54.5 against 24.5 ms. Better: ports req/s 15.4k
  against 13.6k, first byte 0.04 against 0.18 ms, a cold service in all, idle CPU, battery 27 against 24, disk
  2.15 against 2.44 GB, postgres memory after its workload.
- Fixed after that run, not yet re-measured at n = 10: the per-run `release` (overlayfs unmount, 3.8-4.1 ms -> 0.2 ms;
  warm runs 16-18 -> 10-12.6 ms wall on 6.8), the requests during a takeover, the gzip backend (the pull's tail
  0.8 -> 0.66 s). The pull against the link's floor (`pullrow.sh`, 6.8): the engine is the floor ± the link's own
  ±0.5 s plus ~0.65 s of the last layer's conversion; Kiri was not measured beside the floor.

Not run: the head-to-head on 6.8 (stopped at its start when the session ended), the macOS pull row after the gzip
change, Fedora, a real x86-64 Linux host, WSL itself.

## Results (3 Dec): fourth session

Built from ffbd92ebb plus the fourth session's fixes (`crates/doze-containers/notes/HISTORY.md`, "Linux host, fourth
session"). Both kernels' head-to-heads are in `h2h/results/linux-7.0-final` (all three products, n = 10,
`--idle-short`) and `h2h/results/linux-6.8` (Doze's and Kiri's sections 4 and 9 and Doze's 8 measured again,
dockerd's 2-9 added). The harness has a second request row, from 8 client processes: the 8-thread row is held by
the client's interpreter lock (notes/HISTORY.md).

| | kernel 7.0 | kernel 6.8 |
|---|---|---|
| against Kiri | 15 WORSE, 13 better, 40 equal | 13 WORSE, 14 better, 38 equal |
| against dockerd | 3 WORSE, 41 better, 18 equal | 1 WORSE, 46 better, 15 equal |
| requests/s through a port, 8 threads / 8 processes (Doze, Kiri, dockerd) | 15.7k / 54.2k; 13.0k / 14.5k; 18.3k / 25.9k | 11.2k / 63.0k; 14.8k / 17.7k; 14.6k / 30.5k |
| disk, images of the run (Doze, Kiri) | 2,150 / 2,445 MB | 1,578 / 1,079 MB (3,560 / 2,349 before: earlier tests' leftovers, and our writable-layer leak) |
| postgres's first run after its pull: Doze, Kiri cold, Kiri warm (`firstrun-ab.sh 3`) | 45, 1,311, 13 ms | 46, 1,194, 12 ms |
| ring b (tests/linux) | 59 of 59; unit tests on Linux 212 of 212 | 59 of 59 |
| `diskfull-probe.sh` | a buffered fill leaves 4-20 blocks (large folios) | fills to 0 |

Fedora 44 (`dzlin-fedora`, kernel 6.19, btrfs, SELinux enforcing): doctor all ok, layers file-backed; battery 27
pass, 1 n/a; differential against moby-engine 52 of 54 (plus SELinux labels: Moby's containers are `container_t`,
ours unlabelled); exec stress 0 wrong, 0 hung; ports stress 12.6-14.0k req/s flat; scenarios 31 pass; ports.sh all
pass. Every pull failed until `install.sh` labelled the binaries `bin_t` (systemd ran the daemon as `init_t`,
denied `name_connect` to port 443); details in `crates/doze-containers/notes/HISTORY.md`.

Rows behind Kiri, both kernels: memory of the engine's processes (daemon about 6.4 MB PSS against 3.9, agent 2.0
against 0.7-1.3), ping by name (0.14 against 0.11 ms), postgres's first run after a pull against Kiri warm, the
engine's part of a cold service start (the whole row ours); on 7.0 also the warm start's engine part (the whole row
equal), 1 GiB through a port (18.1 against 19.8 GB/s) and container-to-container TCP (6.2 against 6.6 GB/s); on 6.8
the 8-thread request row and disk (convert at pull against Kiri's unpack at first run). Causes in `crates/doze-containers/notes/HISTORY.md`.
