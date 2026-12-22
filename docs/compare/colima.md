# doze-containers beside Colima, on one Mac

Measured 9 December 2026 by running both engines at the same time on the same machine, with the same images and the
same workload, and reading each engine's processes by exact PID. This page is what the website's comparative claims
may rest on: every number here has its raw samples beside it (see "Raw data"), and the claims at the end say which
ones the numbers do not support.

## Results

Medians, with the two passes side by side where they differ: **pass D** ran doze at its defaults, **pass M** ran
doze at Colima's size (2 CPUs, 2 GiB). Colima ran at its own defaults (2 CPUs, 2 GiB) in both passes, alongside.
"doze (sleep)" is the workload with doze's sleep label, "doze (awake)" the same with sleep off. Memory is
`phys_footprint`, CPU is % of one core, wakeups are interrupt wakeups per second, energy is the kernel's counter in
milliwatts.

| Scenario | Measure | Colima (D / M) | doze (sleep) (D / M) | doze (awake) (D / M) |
|---|---|---|---|---|
| Engine started, nothing asked yet | memory | 1,644 / 988 MB (the VM is up) | 8 / 23 MB (the daemon; no VM until a request needs one) | same |
| | CPU, wakeups, energy | 0.23 / 0.31 %, 43 / 41 /s, 5.5 / 2.5 mW | 0 %, 0 /s, 0 mW | same |
| **1. VM up, no containers, 5 min** | memory | **1,644 / 997 MB** | **114 / 110 MB** | 113 / 112 MB |
| | CPU | 0.21 / 0.29 % | 0.03 / 0.04 % | 0.03 / 0.03 % |
| | wakeups | 43 / 41 /s | 8.9 / 8.9 /s | 8.9 / 8.8 /s |
| | energy | 5.4 / 3.4 mW | 0.49 / 0.33 mW | 0.53 / 0.25 mW |
| **2. Postgres, Redis, nginx idle, minutes 0-5** | memory | **1,677 / 1,177 MB** | 283 / 250 MB, then 165 / 14 MB once they slept (minute 2.5) | **289 / 244 MB** |
| | CPU | 0.80 / 0.63 % | (mixed: they fall asleep in this window) | 0.60 / 0.39 % |
| | wakeups | 56 / 59 /s | | 57 / 34 /s |
| | energy | 8.4 / 12.2 mW | | 5.8 / 7.8 mW |
| **3. The same, minutes 10-15** | memory | **1,685 / 1,185 MB** | **145 / 14 MB** (D: containers asleep, VM warm; M: the VM slept too) | **293 / 245 MB** |
| | CPU | 0.66 / 0.57 % | 0.03 / 0 % | 0.48 / 0.31 % |
| | wakeups | 55 / 55 /s | 6.1 / 0 /s | 58 / 31 /s |
| | energy | 8.7 / 12.7 mW | 0.22 / 0 mW | 6.3 / 8.0 mW |
| **4. Cold start to `hello-world`**, 5 runs | seconds | **10.2 / 12.3 s** (8.8 to 39.9; 10.6 to 16.9) | **0.31 / 0.35 s** (0.30 to 0.36) | |
| **5. First request to nginx after idle**, 5 runs | ms | 1.2 / 1.7 ms (1.0 to 2.0) | **28 / 23 ms** with the container asleep and the VM up (21.7 to 48.6; nine runs); **241 ms** in M's first run, when the VM had slept too (below) | 1.0 / 1.3 ms (0.9 to 1.8) |
| **6. Everything stopped** | processes left | none of the profile's (Lima's shared `usernet` stays while any profile runs) | none | none |
| | disk | **1,798 / 2,200 MB** in the profile, plus Colima's 317 MB base-image cache | **608 MB** | 608 / 619 MB |

**A sleeping VM, woken by a request** (`bench.sh vm-asleep`: one more doze engine, default size, with a 30 s warm
window instead of the default 30 minutes so that five runs fit in a quarter of an hour; the workload with the sleep
label; each run waits until the containers slept and the VM stopped, then times one request to nginx): **224 ms**
median, 220 to 253 ms over five runs (222, 253, 224, 220, 233). That is the VM booting, the container starting and
the request answered, all inside one curl.

Ranges for every row (each 10-second interval, both passes) are in the JSON; the spread is small for memory (within 5 %
in a window, apart from the moment doze's containers or VM go to sleep) and wide for energy (a single 10-second
interval with a burst of work can be ten times the median, for either engine), which is why the claims use medians.

**Resident memory**, for anyone who reads `ps` rather than Activity Monitor: Colima's VM was resident at 213 to 744
MB while its footprint was 1.0 to 1.7 GB (the rest is memory the guest touched once that macOS has compressed or
swapped, still charged to the VM); doze (awake) was resident at 83 to 314 MB, doze (sleep) at 12 to 40 MB in
scenario 3. A VM's file-backed pages count as resident but not in its footprint, which is why doze's resident figure
is sometimes the larger of its two.

## What the numbers support

- **An idle engine costs about a tenth.** With its VM up and nothing running, doze's engine is 110 to 114 MB against
  Colima's 1.0 to 1.6 GB, at 0.03 % CPU against 0.2 to 0.3 %, about 9 wakeups a second against 41 to 43, and about
  0.3 to 0.5 mW against 3.4 to 5.4 mW. Before anything asks for a container, doze runs no VM at all (8 to 23 MB, no
  measurable CPU, wakeups or energy); a started Colima profile is always a running VM.
- **The same three dev containers take 4 to 6 times less memory** with both engines awake: 244 to 293 MB against
  1.18 to 1.69 GB.
- **Idle dev services cost almost nothing once doze has slept them**: after ten minutes, 145 MB at 0.03 % CPU and
  0.2 mW with the VM kept warm, or 14 MB and no measurable CPU, wakeups or energy once the VM slept too; Colima holds
  1.2 to 1.7 GB at 0.6 % CPU and 9 to 13 mW for the same idle containers. This is the label doze stacks use by
  default (two minutes); a bare `docker run` does not sleep unless it asks.
- **Cold start is about 30 times faster**: 0.31 to 0.35 s from a stopped engine to a container's output against 10
  to 12 s for `colima start` (one Colima run took 40 s).
- **Less disk for the same images**: 608 to 619 MB against 1.8 to 2.2 GB in the profile plus a 317 MB image cache.
  Most of Colima's difference is the Ubuntu root disk (1.4 GB); for the images and containers alone it is about 690
  MB against about 600 MB, which is close.

## What they do not support

- **Colima wins the first request after idle when doze has slept the container.** A slept nginx answered in 22 to
  49 ms on doze (the container is started again), and 220 to 253 ms when the VM had slept too (a VM boot); Colima
  answered in 1 to 2 ms because its containers never sleep. With sleep off, doze answers as fast as Colima (0.9 to
  1.8 ms). Do not claim "instant" for a sleeping service; claim "about 25 ms with the VM warm, a quarter of a second
  from a sleeping VM".
- **With both engines awake, the CPU and energy gap is modest, not tenfold.** doze (awake) used 0.31 to 0.60 % CPU
  and 5.8 to 8.0 mW against Colima's 0.57 to 0.80 % and 8.4 to 12.7 mW, roughly a third less; at its defaults
  doze's wakeups (57 a second) matched Colima's (55). A battery claim may say an awake engine costs somewhat less and
  a sleeping one next to nothing, not that doze is ten times lighter on battery while containers run.
- **Nothing here is about throughput, compatibility or features.** Colima runs the real Docker Engine (and
  containerd, Kubernetes, Incus, x86 emulation); doze-containers is its own Docker-compatible engine. These runs say
  nothing about request throughput, build speed, bind-mount speed or how much of the Docker API each covers.
- **One Mac, one afternoon, Apple silicon only.** No Intel Mac, no other macOS version, no battery-powered run (the
  energy figures are the kernel's estimate on mains power, not a battery drain measurement).
- **Colima's memory varies with its boot.** The same profile's idle footprint was 1.64 GB in one pass and 0.99 GB in
  the next (after five `colima stop`/`start` cycles in between). Quote the range, not one figure.

## What was compared

| | Colima | doze-containers |
|---|---|---|
| Version | Colima 0.10.3, Lima 2.2.0 (Homebrew) | engine 0.1.2 (commit `743e53ed`), the set Doze Preview.app ships |
| VM | Virtualization.framework (`vz`), virtiofs, Docker 29.5.2 in Ubuntu 24.04.4 (kernel 6.8.0-117) | Virtualization.framework through `doze-vmm`, doze's own agent as PID 1 (kernel 6.18.58) |
| Size, defaults | 2 CPUs, 2 GiB, 100 GiB disk (Colima's defaults: a profile made with no flags) | a ceiling of four fifths of the cores (14 of 18; every core at the time of this comparison) and most of the Mac's memory (27 GiB); it boots with 4 CPUs and 2 GiB and grows on demand |
| Size, matched | the same | `--cpus 2 --memory 2048`: Colima's size |
| Docker client | 29.7.1, the same binary for both | |

The machine: Mac17,7 (Apple M5 Max, 18 cores, 36 GiB), macOS 27.0 (26A428), on mains power.

Colima was a throwaway profile, `dozebench`, started with `--activate=false` so that the active Docker context never
moved; every `docker` command named its engine (`--context colima-dozebench`, or `DOCKER_HOST` for doze). doze ran as
throwaway engines under `/tmp/dzb-*` with `--no-names` (so nothing was written to `~/.doze`) and
`--idle-exit-secs never` (below, "Caveats").

## Method

**The workload.** (1) The engine started, a `docker run --rm hello-world` so that its VM is up, then nothing for five
minutes. (2) `postgres:16-alpine`, `redis:7-alpine` and `nginx:alpine` with a published port (`127.0.0.1:PORT:80`),
started and checked ready (`pg_isready`, one request to nginx), then left idle: minutes 0 to 5 are the "three
containers idle" row. (3) Minutes 10 to 15 of the same idle stretch. (4) Cold start: the engine stopped (Colima:
`colima stop -p dozebench`; doze: the daemon and its VM helper ended), then the wall time of starting it and getting a
`docker run --rm hello-world` answered, the image already on the engine's disk; five runs each. (5) The first request
to nginx after the idle stretch (curl's `time_total`), then four more, each taken once the sleeping doze engine's
nginx was asleep again. (6) Every container removed and every engine stopped: what is left running and on disk.

doze ran twice side by side in every pass: **doze (sleep)** gave the three containers the label
`dev.doze.sleep=120`, the idle time a doze stack gives its services by default; **doze (awake)** ran them with no
label, which is what a bare `docker run` gets (an ad-hoc container never sleeps). Colima has no equivalent of either:
its containers stay up. Two passes were run, about 45 minutes each: doze at its defaults, then doze at Colima's size
(`--cpus 2 --memory 2048`); Colima ran at its defaults in both, so each Colima figure has two independent windows.

**The measures.** `spikes/e0-containers/compare/sample.ts` reads every process of each engine every 10 seconds:

- Colima: `limactl hostagent` of the profile, its ssh port-forwarding master, and the
  `com.apple.Virtualization.VirtualMachine` process that holds the profile's disk. Lima's `usernet` process is one for
  every Colima profile on the Mac (the Mac's everyday profile was running throughout), so it is recorded apart and
  **not** counted in Colima's figures: a Colima user pays another 40 to 45 MB for it.
- doze: the daemon (`doze-containersd`), the VM helper (`doze-vmm`) and the
  `com.apple.Virtualization.VirtualMachine` process that holds the engine's files.

A Virtualization.framework VM's memory and vCPUs live in that XPC process, a child of launchd, not of the engine;
it is matched to its engine by the files it holds open (`lsof`). Per process, from the kernel's own counters
(`proc_pid_rusage`, `RUSAGE_INFO_V6`, read without root; `rusage.ts`):

| Measure | What it is |
|---|---|
| Memory | `phys_footprint`, summed: what Activity Monitor calls Memory (compressed pages included). Resident size is in the raw data too |
| CPU | user + system time over the window, as a percentage of one core |
| Wakeups | interrupt wakeups per second (timer and device interrupts that woke a thread of the engine). The package-idle wakeups that `top` shows as IDLEW read 0 for every engine process throughout, so they say nothing here |
| Energy | the kernel's energy counter for the process (`ri_energy_nj`), as average milliwatts: the figure Activity Monitor's Energy Impact is built on. `top`'s POWER column was sampled alongside it and agrees in order (raw data) |
| Disk | `du` of the engine's own folders: allocated blocks, so a sparse disk image counts what it uses |

Each window gives a value per 10-second interval; the tables show the median, with the range of the intervals.
No `sudo` and no `powermetrics`.

## Caveats

- **The machine was not quiet.** The Mac's everyday Colima profile (4 CPUs, 8 GiB), a Doze app with its engine and
  stacks, and other throwaway engines ran throughout; the load average was 5 to 12. That raises every
  latency a little for both engines alike (the three engines of a pass were sampled in the same windows), and it is
  why one figure per engine and window is a median of 30 intervals, not one reading.
- **doze ran with `--idle-exit-secs never`.** Installed, doze's daemon is started by launchd on the first connection
  and exits 30 s after its VM stops; run by hand it would take its socket with it, so these engines stayed up. The
  "nothing asked yet" row (8 to 23 MB, idle) is therefore an upper bound for a doze whose VM is asleep; installed, it
  would be nothing at all until a connection.
- **doze's VM sleeps on its own in two ways, and the passes hit different ones.** Containers asleep, a VM stays warm
  for 30 minutes, unless it holds much more memory than a fresh VM, in which case it sleeps after a minute (the
  engine's log: "the VM sleeps early: idle and holding 235 MB of the Mac's memory (a fresh VM 102 MB)"). In pass M it
  did (14 MB at minute 10); in pass D the balloon had brought it to 145 MB and it stayed warm. Both are doze's
  defaults; both are shown.
- **Colima's usernet is not counted.** Lima's `usernet` process (40 to 45 MB, idle) serves every Colima profile and
  the everyday profile was running, so it cannot be charged to the benchmark's. A Colima user with one profile pays it.
- **The doze (sleep) engine was asked for its containers' state every 5 s for its first 3 minutes in pass D**, to
  confirm the label works (`docker inspect`, which does not wake a container). That is in its scenario 2 numbers.
- **Cold start counts different work.** Colima's is `colima start` (the VM, cloud-init's checks, Docker in the
  guest, the ssh port forwarder) then the container; doze's is the daemon's start, then the first request boots the
  VM (kernel and agent ready in 180 to 190 ms, the engine's log) and runs the container. Both are what a person
  waits for from a stopped engine.
- **The energy counter is an estimate.** `ri_energy_nj` is the kernel's model of a process's energy, not a power
  meter; it is the input to Activity Monitor's Energy Impact, so it ranks fairly, but milliwatts here are not battery
  drain. `top`'s POWER column agrees in order (Colima 0.1 to 0.7, doze 0 to 0.5).

## Raw data

In [`spikes/e0-containers/compare/results/`](../../spikes/e0-containers/compare/results/):

- `colima-site.json`: the table and the claims, short, for the site. `colima-vs-doze.json`: everything summarised. Every window of both passes (median, range and the whole-window mean
  of each measure, the processes counted), every first request and cold start, disk, the load average at each pass's
  start and end, and the machine and versions.
- `def-*.jsonl` (pass D), `m2-*.jsonl` (pass M): one line per engine per 10-second tick, every process with its PID, role and counters
  (`def-first.jsonl`, `def-cold.jsonl`, `def-disk.jsonl` and the same for m2: the timed runs); `vmsleep-first.jsonl`; `env.jsonl`.

## How to run it again

Needs Colima (`brew install colima docker`), bun, and a doze-containers engine set (a release tarball's
`libexec/doze-containers`, or Doze.app's `Contents/Resources/containers`). Nothing needs root. It makes one Colima
profile, `dozebench`, and doze engines under `/tmp/dzb-*`; it never changes the active Docker context or another
profile.

```sh
cd spikes/e0-containers/compare
./bench.sh owner-state > /tmp/before.txt          # your Colima profiles, Docker contexts, running containers
./pass.sh OUT SET def                             # doze at its defaults, Colima at its defaults (~45 min)
./pass.sh OUT SET m2 --cpus 2 --memory 2048        # doze at Colima's size
./bench.sh vm-asleep vmsleep SET 18084 5          # the first request once the VM slept too (warm window 30 s)
bun summary.ts OUT def m2 > colima-vs-doze.json
colima delete -p dozebench -f --data; rm -rf /tmp/dzb-*   # --data: the profile's data disk too
./bench.sh restore-check /tmp/before.txt          # says "unchanged", or shows the difference
```

| File | What it does |
|---|---|
| `bench.sh` | each step on its own: start and stop either engine, pull, the workload, cold starts, first requests, disk |
| `pass.sh` | one pass: three engines side by side, every scenario in order |
| `sample.ts` | finds each engine's processes and samples them every 10 s (with `top`'s POWER alongside) |
| `rusage.ts` | the kernel's counters for one PID (`proc_pid_rusage`, through bun's FFI) |
| `report.ts`, `summary.ts` | the medians and ranges per window, and the whole run as one JSON document |
