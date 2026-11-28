# Spike E0: container-engine experiments

Stage E0 of [`docs/port/containers/PLAN.md`](../../docs/port/containers/PLAN.md). These are the experiments behind
[`EXPERIMENTS.md`](../../docs/port/containers/EXPERIMENTS.md): how fast a stopped service answers on a container engine, what a VM costs
when it idles, and where a container is slower than a native Doze module. They ran on **one macOS machine (Apple M5 Max, macOS 27.0)**
in November 2026. Nothing has been run on Linux or on Windows yet, and that is what this folder is for next (see "Windows" below).

The scripts are standard-library Python 3 (3.9 is enough) with no installs. They talk to any Docker-compatible engine over its API, so
the Docker CLI's own start-up time is not in the numbers.

## Layout

| File | What it measures |
|---|---|
| `lib.py` | the harness: Docker API over a unix socket, readiness probes (`probe_valkey`, `probe_pg`, `probe_http`, `probe_tcp`), summaries, and macOS memory helpers (`footprint_mb`, `engine_vms`) |
| `x1_lifecycle.py` | engine lifecycle: cold VM, warm container, idle sleep and wake |
| `x2_wake.py`, `x2_wake_cases.py` | a stopped service restarted with the engine awake: Valkey, nginx, Postgres, Node |
| `x2b_asleep.py` | the same after the VM slept, and after a light sleep (`FIXED_WAIT` sets the gap) |
| `x2c_cache.py` to `x2n_cpu_vs_start.py` | the hunt for the post-idle penalty: page cache, idle-gap knee, native control, host vs guest timing, layers, variants, timeline across the host/guest boundary, `strace`, file reads, kernel knobs, guest CPU speed. See `EXPERIMENTS.md` finding 3 |
| `native_wake.py`, `x2e_native_gaps.py` | the baseline: the same services as native processes (a Doze module), no VM |
| `x3_mounts.py` | a 21,000-file start-up storm on a bind mount, a volume and the container layer |
| `x4_memory.py` | memory over time as physical footprint |
| `x5_ports.py` | published-port latency and throughput |
| `guest_probe.py`, `guest_mem.py`, `run_gm.py` | probes run inside the guest: CPU speed, sleep latency, fresh and re-touched memory after idle |
| `idle_gaps.py`, `balance_sim.py` | the real sleep-to-wake gaps from Doze's own journals, and the waiting-versus-memory simulation of the sleep policy |
| `vz/vzharness.swift`, `vz/run_srv*.sh` | **macOS only.** A Virtualization.framework harness that boots a kernel and an initramfs with no container runtime: boot time, pause and resume, balloon, save and restore, idle, memory allocation, a real server start (`srv`), a fresh boot plus first start (`fresh`) |
| `kernel/` | the experiment guest kernels: `mini.config` (boot and run a server), `mem.config` (mini plus Kiri's memory-reclaim options), `build.sh` (builds both from kernel.org 6.18.58 in a Debian container; about three minutes each) |
| `kiri-nat-experiment.patch` | the one-line experiment patch for Kiri 0.2.2 that skips its NAT connect (`DOZE_XP_NAT=off`); historical, it showed that was not the cause |
| `results/`, `logs/` | the raw output of every run behind `EXPERIMENTS.md`, from the macOS machine above |

## Running

Every script takes the engine's socket as its first argument and a label that names its result file:

```
python3 x2_wake.py /path/to/docker.sock mylabel 15 6 valkey,nginx
python3 x2d_knee.py /path/to/docker.sock mylabel 2 valkey      # the idle-gap knee
```

Each container it makes is named `doze-xp-*` and labelled `dev.doze.xp=1`, so cleanup never touches anything else. Results go to
`results/<script>_<label>.json`.

Environment variables for the machine-specific pieces: `DOZE_XP_SOCK` (default `~/.kx/docker.sock`, used by `run_gm.py`),
`DOZE_XP_VALKEY` (a `valkey-server` binary, for the native baselines), `DOZE_XP_PG_BIN` (a directory with `postgres`, `initdb` and
`pg_ctl`), `DOZE_JOURNALS` (a glob of Doze journals, default `~/.doze/projects/*/run/journal.jsonl`).

### The macOS VM harness and kernels

```
cd vz
xcrun swiftc -O -swift-version 5 vzharness.swift -o vzharness
codesign --force --sign - --entitlements ent.plist vzharness
# a kernel Image and an initramfs: build kernels with ../kernel/build.sh; the initramfs is an Alpine minirootfs with init.sh as /init
# (see its header, which also says what to add for the `srv` and `fresh` scenarios)
./vzharness ./Image-mini ./initramfs-valkey-quiet.cpio 2048 srv 0.2,25 5
```

The built kernels, initramfs files and the harness binary are not checked in (see `.gitignore`); they are reproducible from the sources
here.

## Lessons that cost time, so they are not paid twice

- **Measure memory as physical footprint** (macOS `footprint`), never `ps` resident size: `ps` showed a VM at about 40 MB when it held 2.4 GB.
- **A measuring client that idles can fake a penalty.** The native baselines time a process after the same gaps with the same probe loop.
- **A guest console echoes what you type.** The harness once matched its own marker text; `send()` now rewrites markers so the echo cannot match.
- **zsh lowers the priority of background jobs** (`BG_NICE`, nice 5). Start a daemon you are timing with `unsetopt BG_NICE`, or from `sh`.
- **A guest that ticks every 100 ms is not idle.** The first harness init had a `TICK` loop; the quiet initramfs has none.
- **Check a hypothesis by removing it**, not by reading the code: a patched build that skipped the suspected NAT timeout showed it was not the cause.

**Step-by-step guides for the other two platforms:** [WINDOWS.md](WINDOWS.md) (written for a friend to run on a Windows desktop with WSL 2) and
[LINUX.md](LINUX.md) (baselines, rootless feasibility, and what test machine to get). macOS results were taken on the owner's Mac.

## Windows: what to do first, and what does not port

The Windows track starts here (PLAN 11.1). The question list is in the plan; this is the practical side.

- **Runs unchanged inside WSL 2:** every Python script, because `lib.py` uses a unix socket. Run them inside a WSL 2 distribution against an
  engine whose socket is in that distribution (a plain `dockerd` is the stand-in that Colima was on macOS).
- **Needs work for a Windows-native engine:** `lib.py` opens `AF_UNIX`. A Windows engine would expose a named pipe, so add a small
  connection class for `\\.\pipe\...` (the rest of the harness only calls `api()`).
- **macOS-only, to be replaced, not ported:** `footprint_mb` and `engine_vms` in `lib.py` (use the real memory of the WSL 2 VM, for example the
  `vmmem` process, and say how it was read), and everything in `vz/`.
- **Portable as is:** `kernel/build.sh` (it runs in a Linux container) if a custom kernel is wanted for WSL 2 or a Hyper-V VM.
- **First measurements:** a real server's start after 0.2 s, 25 s, 5 min and 30 min idle (`x2d_knee.py`, `x2b_asleep.py`); cold start;
  memory over time (`x4_memory.py`); published ports (`x5_ports.py`); bind-mount speed from `C:\` and from `\\wsl$` (`x3_mounts.py`). Write
  the results into `docs/port/containers/EXPERIMENTS.md` and replace "numbers not yet measured" in PLAN 4.3.

Not verified: everything in the Windows list above is from memory and needs the Windows machine.
