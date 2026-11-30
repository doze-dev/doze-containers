# Head-to-head: NOT FINAL

This report is not final because: colima s4: load 3.23 at the end

Machine: Apple M5 Max, 18 cores, 36 GB, macOS 27.0; Docker version 29.7.1, build e9452d6e78; Compose 5.4.0.

Each cell: median (worst, ± median absolute deviation, n runs). Memory is macOS `footprint` of every process of the product. Podman's start and soak rows use the `podman` CLI; every other row uses the docker CLI on each product's Docker API socket. Start rows through the timestamping proxy (`../idle/tsproxy.py`, about 1-2 ms) are split into the docker CLI's own launch (launch to its first connection: the Mac's cost, the same for every product) and the engine's part (first connection to the last byte back). Every row records the Mac's load and memory (free, compressor, swap) beside it: on a Mac short of memory that dominates after-idle timings.

## Products

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| version | older than their sources: none; assets dated: {'doze-vmm': '11-30 22:10', 'Image': '11-29 12:22', 'initramfs.cpio': '11-30 15:07'}; git: ab1b89a10; working tree has uncommitted changes in the engine crates: False; daemon built: 2026-11-30 17:06; assets sha256/16: {'doze-vmm': 'c1b1b9344debff84', 'Image': '0c7c666119a11345', 'initramfs.cpio': 'eeb6c3ebfd66047e'}; guest: 4 CPUs, 2048 MiB (--cpus 4 - | version: 0.2.2; source: https://github.com/libracoder/kiri/releases/tag/v0.2.2 via `brew install --cask libracoder/kiri/kiri`; dmg sha256: 0f0ed39fc08f971c33ead60371c9d58768d993a853407e136f63f62a7edc9864; run as: headless `kiri daemon` with its own HOME, KIRI_DATA_DIR and KIRI_SOCKET; KIRI_CPUS=4 KIRI_MEMORY_MIB=2048; idle sleep its default (60 s) | version: colima version 0.10.3; lima: limactl version 2.2.0; docker engine: 29.5.2; source: Homebrew (already installed); profile: doze-h2h: --cpu 4 --memory 2 --vm-type vz --runtime docker, default mounts (virtiofs) | version: podman version 6.2.1; provider: libkrun (krunkit), Podman 6's default on macOS; deps: krunkit 1.3.2, libkrun 1.19.8; source: Homebrew `brew install podman` (bottle 6.2.1); machine: doze-h2h: --cpus 4 --memory 2048, rootless (default) |

## Doze against Kiri

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | Kiri | tolerance |
|---|---|---|---|---|
| WORSE | 1. processes, VM up, nothing running (count) | 3 processes | 2 processes | ±0.00 |
| WORSE | 2. after 30 s idle | 37.8 ms (worst 45.0, ±0.76, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 31.7 ms (worst 34.8, ±0.92, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | ±1.84 |
| WORSE | 2. after 30 s idle: engine, first connect -> last byte | 12.3 ms (worst 15.9, ±0.19, n=10) | 6.14 ms (worst 8.51, ±0.23, n=10) | ±0.46 |
| WORSE | 4. requests/s (2000 requests, a connection each, 8 at once) | 2,796.5 req/s (worst 105.3, ±2,667.1, n=10); 1 failed: 1 of 2000 requests failed or stalled 10 s | 9,146.6 req/s (worst 4,070.6, ±138.1, n=10) | ±5,334.3 |
| WORSE | 4. 1024 MiB download through the port | 6,756.0 MB/s (worst 6,186.8, ±37.3, n=10) | 8,067.7 MB/s (worst 1,109.1, ±86.1, n=10) | ±403.4 |
| WORSE | 5. named volume: 1024 MiB sequential write (fsync) | 3,257.9 MiB/s (worst 2,400.8, ±58.3, n=10) | 4,694.8 MiB/s (worst 1,675.1, ±529.8, n=10) | ±1,059.7 |
| WORSE | 5. named volume: 1024 MiB sequential read (just written: may be cached) | 27,801.8 MiB/s (worst 15,385.0, ±426.5, n=10) | 40,729.8 MiB/s (worst 10,973.7, ±335.9, n=10) | ±2,036.5 |
| WORSE | 5. container layer: stat walk of 20,000 files | 51.3 ms (worst 74.1, ±2.23, n=10) | 44.7 ms (worst 317.6, ±0.40, n=10) | ±4.46 |
| WORSE | 5. container layer: read 20,000 files | 54.6 ms (worst 852.1, ±0.81, n=10) | 50.8 ms (worst 655.6, ±0.44, n=10) | ±2.54 |
| WORSE | 5. container layer: write 5,000 small files | 31.5 ms (worst 36.3, ±0.26, n=10) | 28.9 ms (worst 35.6, ±0.33, n=10) | ±1.45 |
| WORSE | 7. footprint before | 2,033.3 MB | 1,651.0 MB | ±165.1 |
| WORSE | 7. footprint right after | 2,033.8 MB | 1,646.0 MB | ±164.6 |
| WORSE | 7. footprint after 120 s idle | 2,031.6 MB; VM awake | 11.0 MB; VM asleep | ±1.10 |
| WORSE | 8. S2 battery: steps passed | 25 steps; of 28 | 28 steps; of 28 | ±0.00 |
| WORSE | 8. battery step pull | FAIL | pass |  |
| WORSE | 8. battery step lifecycle | FAIL | pass |  |
| WORSE | 8. battery step build-legacy | FAIL | pass |  |
| WORSE | 9. pull postgres:16, cold image cache | 15,775.8 ms (worst 16,392.9, ±319.5, n=3); from public.ecr.aws: the registry and the network are in this numbe | 14,641.1 ms (worst 14,967.0, ±325.9, n=3); from public.ecr.aws: the registry and the network are in this numbe | ±732.1 |
| WORSE | 9. first run of postgres:16 after the pull (postgres --version) | 68.2 ms (worst 68.9, ±0.72, n=3) | 45.0 ms (worst 63.2, ±4.76, n=3) | ±9.53 |
| better | 1. footprint, VM stopped | 4.70 MB; daemon 4.7 | 10.0 MB; daemon 10.0 | ±1.00 |
| better | 1. footprint, VM up, nothing running, 60 s settle | 102.8 MB; VM awake at measurement; daemon 4.8, vmm helper 9.0, VM (Virtualization.framework) 89.0 | 128.0 MB; VM awake at measurement; daemon 10.0, VM (Virtualization.framework) 118.0 | ±12.8 |
| better | 1. CPU, idle 60 s (% of one core) | 0.07 % core; VM awake at the end | 0.13 % core; VM awake at the end | ±0.01 |
| better | 1. energy impact (top POWER, idle, summed) | 0.00 top power; macOS top's unitless energy-impact column | 0.10 top power; macOS top's unitless energy-impact column | ±0.01 |
| better | 2. after 300 s idle | 37.4 ms (worst 51.7, ±1.38, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 439.9 ms (worst 513.7, ±12.0, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, | ±23.9 |
| better | 2. after 300 s idle: engine, first connect -> last byte | 11.8 ms (worst 14.7, ±0.69, n=10) | 414.1 ms (worst 484.6, ±7.73, n=10) | ±20.7 |
| better | 2. cold: VM stopped -> run exits | 221.7 ms (worst 234.5, ±3.42, n=10); the run wakes the VM itself | 282.8 ms (worst 300.2, ±11.2, n=10); the run wakes the VM itself | ±22.4 |
| better | 2. cold: VM stopped -> run exits: engine, first connect -> last byte | 197.1 ms (worst 209.6, ±2.68, n=10) | 261.9 ms (worst 274.9, ±7.46, n=10) | ±14.9 |
| better | 3. footprint before (VM up, nothing running) | 104.6 MB | 129.0 MB | ±12.9 |
| better | 5. bind mount: stat walk of 20,000 files | 913.9 ms (worst 937.6, ±10.3, n=10) | 1,356.6 ms (worst 1,664.7, ±199.8, n=10) | ±399.6 |
| better | 5. bind mount: read 20,000 files | 2,467.9 ms (worst 2,540.6, ±15.2, n=10) | 2,868.9 ms (worst 3,259.9, ±195.4, n=10) | ±390.9 |
| better | 5. bind mount: 1024 MiB sequential read (just written: may be cached) | 4,575.5 MiB/s (worst 4,300.5, ±29.5, n=10) | 4,004.7 MiB/s (worst 3,406.1, ±140.2, n=10) | ±280.4 |
| better | 5. named volume: stat walk of 20,000 files | 45.5 ms (worst 82.0, ±0.51, n=10) | 265.1 ms (worst 389.1, ±46.3, n=10) | ±92.6 |
| better | 5. named volume: read 20,000 files | 49.1 ms (worst 74.0, ±1.41, n=10) | 798.0 ms (worst 851.6, ±44.4, n=10) | ±88.7 |
| better | 5. container layer: 1024 MiB sequential read (just written: may be cached) | 28,706.6 MiB/s (worst 25,777.4, ±453.1, n=10) | 17,550.1 MiB/s (worst 11,829.6, ±1,002.1, n=10) | ±2,004.3 |
| better | 6. ping round trip by name (average of 20) | 0.10 ms (worst 0.10, ±0.00, n=10) | 0.10 ms (worst 0.12, ±0.00, n=10) | ±0.01 |
| better | 6. TCP throughput, 1024 MiB container to container | 8,344.2 MB/s (worst 8,267.9, ±75.0, n=10) | 7,530.2 MB/s (worst 7,341.7, ±38.6, n=10) | ±376.5 |
| better | 7. 200 runs, 8 at once: time per run | 31.1 ms (worst 49.8, ±2.12, n=200) | 335.8 ms (worst 464.6, ±34.0, n=200) | ±68.0 |
| better | 7. runs per second | 246.8 runs/s | 23.9 runs/s | ±2.39 |
| better | 9. disk used on the Mac (du, allocated), images of the run present | 2,030.0 MB; /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/h2h/work/doze/data | 16,191.4 MB; /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/h2h/work/kiri | ±1,619.1 |
| equal | 1. processes, VM stopped (count) | 1 processes | 1 processes | ±0.00 |
| equal | 2. warm: docker run --rm alpine true | 15.5 ms (worst 27.1, ±0.37, n=9); 1 failed: Cannot connect to the Docker daemon at unix:///tmp/h2h-501/f | 38.2 ms (worst 55.8, ±17.5, n=9); 1 failed: Cannot connect to the Docker daemon at unix:///tmp/h2h-501/f | ±35.1 |
| equal | 2. warm: docker run --rm alpine true: CLI launch -> first connect | 8.85 ms (worst 9.09, ±0.24, n=9) | 9.49 ms (worst 10.5, ±0.56, n=9) | ±1.12 |
| equal | 2. warm: docker run --rm alpine true: engine, first connect -> last byte | 5.89 ms (worst 16.9, ±0.18, n=9) | 27.9 ms (worst 44.3, ±16.4, n=9) | ±32.8 |
| equal | 2. after 30 s idle: CLI launch -> first connect | 23.6 ms (worst 28.0, ±0.62, n=10) | 23.7 ms (worst 24.6, ±0.48, n=10) | ±1.24 |
| equal | 2. after 300 s idle: CLI launch -> first connect | 23.6 ms (worst 39.8, ±0.61, n=10) | 23.3 ms (worst 26.8, ±2.31, n=10) | ±4.62 |
| equal | 2. cold: VM stopped -> run exits: CLI launch -> first connect | 23.6 ms (worst 26.3, ±0.47, n=10) | 20.7 ms (worst 24.0, ±3.02, n=10) | ±6.04 |
| equal | 3. workload time (1,000,000 rows: create, index, query) | 1,688.7 ms (worst 1,747.2, ±42.0, n=10) | 1,704.7 ms (worst 1,870.4, ±21.6, n=10) | ±85.2 |
| equal | 3. footprint, highest while the workload ran | 1,586.4 MB (worst 1,883.9, ±297.5, n=10) | 1,537.3 MB (worst 1,838.3, ±188.5, n=10) | ±595.0 |
| equal | 3. footprint, postgres idle after the workload | 1,883.9 MB | 1,838.3 MB | ±183.8 |
| equal | 3. footprint 0 s after the container was removed | 1,883.9 MB; VM awake | 1,838.3 MB; VM awake | ±183.8 |
| equal | 3. footprint 15 s after the container was removed | 1,885.9 MB; VM awake | 1,838.3 MB; VM awake | ±183.8 |
| equal | 3. footprint 30 s after the container was removed | 1,885.9 MB; VM awake | 1,838.3 MB; VM awake | ±183.8 |
| equal | 3. footprint 60 s after the container was removed | 1,885.3 MB; VM awake | 1,838.3 MB; VM awake | ±183.8 |
| equal | 3. footprint 120 s after the container was removed | 1,885.3 MB; VM awake | 1,838.3 MB; VM awake | ±183.8 |
| equal | 4. connect to first byte (100 connections) | 0.32 ms (worst 0.49, ±0.02, n=100) | 0.33 ms (worst 0.85, ±0.02, n=100) | ±0.03 |
| equal | 5. bind mount: write 5,000 small files | 1,169.4 ms (worst 1,213.6, ±24.3, n=10) | 1,195.7 ms (worst 1,238.2, ±19.1, n=10) | ±59.8 |
| equal | 5. bind mount: 1024 MiB sequential write (fsync) | 2,413.2 MiB/s (worst 1,751.3, ±25.1, n=10) | 2,361.4 MiB/s (worst 2,149.1, ±73.4, n=10) | ±146.9 |
| equal | 5. named volume: write 5,000 small files | 26.8 ms (worst 39.9, ±2.06, n=10) | 26.1 ms (worst 28.8, ±1.04, n=10) | ±4.11 |
| equal | 5. container layer: 1024 MiB sequential write (fsync) | 3,532.1 MiB/s (worst 3,318.8, ±56.2, n=10) | 7,754.4 MiB/s (worst 4,132.0, ±3,555.4, n=10) | ±7,110.8 |
| equal | 5. bind mount: git status, 15,000 files | 200.9 ms (worst 1,324.6, ±4.95, n=10); the first run refreshes the index (stat data differ from the Mac's) | 200.6 ms (worst 2,165.7, ±2.75, n=10); the first run refreshes the index (stat data differ from the Mac's) | ±10.0 |
| equal | 5. named volume: git status, 15,000 files | 8.32 ms (worst 38.3, ±0.40, n=10); the first run refreshes the index (stat data differ from the Mac's) | 8.14 ms (worst 458.1, ±0.42, n=10); the first run refreshes the index (stat data differ from the Mac's) | ±0.84 |
| equal | 5. container layer: git status, 15,000 files | 9.26 ms (worst 41.7, ±0.60, n=10); the first run refreshes the index (stat data differ from the Mac's) | 8.50 ms (worst 554.5, ±0.49, n=10); the first run refreshes the index (stat data differ from the Mac's) | ±1.19 |
| equal | 7. failures | 0 runs | 0 runs | ±0.00 |
| equal | 7. containers left over | 0 containers | 0 containers | ±0.00 |
| equal | 8. differential: cases the same as Moby | 20 | 20 | exact |
| Doze only | 4. first byte, container asleep (Doze only) | 25.9 ms (worst 32.1, ±2.56, n=9); 1 failed: timeout: timed out; phase after each request: running, running, ru | not supported: no per-container sleep (Doze's dev.doze.sleep label) |  |
| Doze only | 4. first byte, container and VM asleep (Doze only) | 188.8 ms (worst 199.6, ±1.93, n=10); phase after each request: running, running, running, running, running, ru | not supported: no per-container sleep |  |

## 1. Idle

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| load at start / end (1 min) | 2.23 / 1.21 | 1.44 / 1.79 | 1.68 / 1.99 | 1.53 / 1.75 |
| section took | 136 s | 136 s | 147 s | 145 s |
| processes, VM stopped (count) | 1 processes | 1 processes | 0 processes | 0 processes |
| footprint, VM stopped | 4.70 MB; daemon 4.7 | 10.0 MB; daemon 10.0 | 0 MB; no process | 0 MB; no process |
| VM state at 'stopped' | asleep | asleep | stopped | stopped |
| processes, VM up, nothing running (count) | 3 processes | 2 processes | 3 processes | 2 processes |
| footprint, VM up, nothing running, 60 s settle | 102.8 MB; VM awake at measurement; daemon 4.8, vmm helper 9.0, VM (Virtualization.framework) 89.0 | 128.0 MB; VM awake at measurement; daemon 10.0, VM (Virtualization.framework) 118.0 | 1,020.0 MB; VM awake at measurement; lima hostagent 60.0, VM (Virtualization.framework) 958.0, ssh mux | 364.0 MB; VM awake at measurement; gvproxy 19.0, krunkit (VM) 345.0 |
| CPU, idle 60 s (% of one core) | 0.07 % core; VM awake at the end | 0.13 % core; VM awake at the end | 0.43 % core; VM awake at the end | 1.96 % core; VM awake at the end |
| energy impact (top POWER, idle, summed) | 0.00 top power; macOS top's unitless energy-impact column | 0.10 top power; macOS top's unitless energy-impact column | 0.40 top power; macOS top's unitless energy-impact column | 1.90 top power; macOS top's unitless energy-impact column |
| energy (powermetrics) | not supported: powermetrics needs root (`powermetrics must be invoked as the superuser`) | not supported: powermetrics needs root (`powermetrics must be invoked as the superuser`) | not supported: powermetrics needs root (`powermetrics must be invoked as the superuser`) | not supported: powermetrics needs root (`powermetrics must be invoked as the superuser`) |
| background: default Colima (not ours) footprint | 8,363.6 MB; the user's always-on Colima, running throughout | 8,355.6 MB; the user's always-on Colima, running throughout | 8,374.6 MB; the user's always-on Colima, running throughout | 8,369.6 MB; the user's always-on Colima, running throughout |
| background: default Colima CPU over 10 s (% core) | 0.30 % core | 0.50 % core | 0.50 % core | 0.60 % core |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri | colima | podman |
|---|---|---|---|---|
| processes, VM stopped (count) | load 1.89, free 6773 MB, compr. 4.9 GB, swap 12.4 GB (22:12:06) | load 1.57, free 11088 MB, compr. 5.7 GB, swap 8.9 GB (23:33:35) | load 1.58, free 1595 MB, compr. 5.7 GB, swap 8.8 GB (00:51:17) | load 1.59, free 1707 MB, compr. 6.0 GB, swap 8.7 GB (02:07:25) |
| footprint, VM stopped | load 1.89, free 6776 MB, compr. 4.9 GB, swap 12.4 GB (22:12:06) | load 1.57, free 11089 MB, compr. 5.7 GB, swap 8.9 GB (23:33:35) | load 1.58, free 1595 MB, compr. 5.7 GB, swap 8.8 GB (00:51:17) | load 1.59, free 1707 MB, compr. 6.0 GB, swap 8.7 GB (02:07:25) |
| VM state at 'stopped' | - | - | - | - |
| processes, VM up, nothing running (count) | load 1.4, free 6500 MB, compr. 4.9 GB, swap 12.3 GB (22:13:07) | load 1.77, free 11019 MB, compr. 5.7 GB, swap 8.9 GB (23:34:36) | load 2.02, free 508 MB, compr. 5.7 GB, swap 8.8 GB (00:52:26) | load 1.52, free 753 MB, compr. 6.0 GB, swap 8.7 GB (02:08:34) |
| footprint, VM up, nothing running, 60 s settle | load 1.4, free 6500 MB, compr. 4.9 GB, swap 12.3 GB (22:13:07) | load 1.77, free 11019 MB, compr. 5.7 GB, swap 8.9 GB (23:34:36) | load 2.02, free 508 MB, compr. 5.7 GB, swap 8.8 GB (00:52:26) | load 1.52, free 753 MB, compr. 6.0 GB, swap 8.7 GB (02:08:34) |
| CPU, idle 60 s (% of one core) | load 1.26, free 5692 MB, compr. 4.9 GB, swap 12.3 GB (22:14:07) | load 1.55, free 10907 MB, compr. 5.7 GB, swap 8.9 GB (23:35:36) | load 2.16, free 482 MB, compr. 5.7 GB, swap 8.8 GB (00:53:27) | load 1.69, free 711 MB, compr. 6.0 GB, swap 8.7 GB (02:09:34) |
| energy impact (top POWER, idle, summed) | load 1.26, free 5692 MB, compr. 4.9 GB, swap 12.3 GB (22:14:07) | load 1.55, free 10907 MB, compr. 5.7 GB, swap 8.9 GB (23:35:36) | load 2.16, free 481 MB, compr. 5.7 GB, swap 8.8 GB (00:53:27) | load 1.69, free 711 MB, compr. 6.0 GB, swap 8.7 GB (02:09:34) |
| energy (powermetrics) | - | - | - | - |
| background: default Colima (not ours) footprint | load 1.21, free 5785 MB, compr. 4.9 GB, swap 12.3 GB (22:14:17) | load 1.79, free 10706 MB, compr. 5.7 GB, swap 8.9 GB (23:35:46) | load 1.99, free 469 MB, compr. 5.7 GB, swap 8.8 GB (00:53:37) | load 1.75, free 539 MB, compr. 6.0 GB, swap 8.7 GB (02:09:44) |
| background: default Colima CPU over 10 s (% core) | load 1.21, free 5785 MB, compr. 4.9 GB, swap 12.3 GB (22:14:17) | load 1.79, free 10706 MB, compr. 5.7 GB, swap 8.9 GB (23:35:46) | load 1.99, free 473 MB, compr. 5.7 GB, swap 8.8 GB (00:53:37) | load 1.75, free 539 MB, compr. 6.0 GB, swap 8.7 GB (02:09:44) |

</details>

## 2. Start

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| load at start / end (1 min) | 1.53 / 1.79 | 1.9 / 2.33 | 1.73 / 1.59 | 1.85 / 1.65 |
| section took | 3327 s | 3330 s | 3433 s | 3730 s |
| warm: docker run --rm alpine true | 15.5 ms (worst 27.1, ±0.37, n=9); 1 failed: Cannot connect to the Docker daemon at unix:///tmp/h2h-501/f | 38.2 ms (worst 55.8, ±17.5, n=9); 1 failed: Cannot connect to the Docker daemon at unix:///tmp/h2h-501/f | 125.5 ms (worst 143.9, ±8.15, n=9); 1 failed: Cannot connect to the Docker daemon at unix:///tmp/h2h-501/f | (not measured) |
| warm: docker run --rm alpine true: CLI launch -> first connect | 8.85 ms (worst 9.09, ±0.24, n=9) | 9.49 ms (worst 10.5, ±0.56, n=9) | 9.97 ms (worst 10.4, ±0.05, n=9) | (not measured) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | 5.89 ms (worst 16.9, ±0.18, n=9) | 27.9 ms (worst 44.3, ±16.4, n=9) | 114.3 ms (worst 132.7, ±7.98, n=9) | (not measured) |
| after 30 s idle | 37.8 ms (worst 45.0, ±0.76, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 31.7 ms (worst 34.8, ±0.92, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 150.8 ms (worst 173.5, ±7.88, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 198.6 ms (worst 220.9, ±6.54, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw |
| after 30 s idle: CLI launch -> first connect | 23.6 ms (worst 28.0, ±0.62, n=10) | 23.7 ms (worst 24.6, ±0.48, n=10) | 25.3 ms (worst 39.1, ±1.93, n=10) | (not measured) |
| after 30 s idle: engine, first connect -> last byte | 12.3 ms (worst 15.9, ±0.19, n=10) | 6.14 ms (worst 8.51, ±0.23, n=10) | 124.8 ms (worst 139.0, ±8.19, n=10) | (not measured) |
| after 300 s idle | 37.4 ms (worst 51.7, ±1.38, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 439.9 ms (worst 513.7, ±12.0, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 165.0 ms (worst 170.7, ±3.65, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 199.4 ms (worst 223.9, ±8.35, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw |
| after 300 s idle: CLI launch -> first connect | 23.6 ms (worst 39.8, ±0.61, n=10) | 23.3 ms (worst 26.8, ±2.31, n=10) | 40.5 ms (worst 41.8, ±0.44, n=10) | (not measured) |
| after 300 s idle: engine, first connect -> last byte | 11.8 ms (worst 14.7, ±0.69, n=10) | 414.1 ms (worst 484.6, ±7.73, n=10) | 123.2 ms (worst 128.8, ±1.36, n=10) | (not measured) |
| cold: VM stopped -> run exits | 221.7 ms (worst 234.5, ±3.42, n=10); the run wakes the VM itself | 282.8 ms (worst 300.2, ±11.2, n=10); the run wakes the VM itself | 8,328.8 ms (worst 8,477.3, ±45.3, n=10); `colima start --profile` then the run (the split is of the run alone) | 8,548.0 ms (worst 9,210.7, ±65.6, n=10); `podman machine start` then the run (the split is of the run alone) |
| cold: VM stopped -> run exits: CLI launch -> first connect | 23.6 ms (worst 26.3, ±0.47, n=10) | 20.7 ms (worst 24.0, ±3.02, n=10) | 9.32 ms (worst 9.72, ±0.08, n=10) | (not measured) |
| cold: VM stopped -> run exits: engine, first connect -> last byte | 197.1 ms (worst 209.6, ±2.68, n=10) | 261.9 ms (worst 274.9, ±7.46, n=10) | 129.6 ms (worst 145.7, ±6.28, n=10) | (not measured) |
| warm: podman run --rm alpine true | (not measured) | (not measured) | (not measured) | 142.2 ms (worst 156.7, ±4.42, n=10) |
| warm: docker CLI on the compatible socket | (not measured) | (not measured) | (not measured) | 118.0 ms (worst 130.6, ±4.44, n=10) |
| warm: docker CLI on the compatible socket: CLI launch -> first connect | (not measured) | (not measured) | (not measured) | 10.0 ms (worst 10.4, ±0.08, n=10) |
| warm: docker CLI on the compatible socket: engine, first connect -> last byte | (not measured) | (not measured) | (not measured) | 106.6 ms (worst 119.3, ±4.29, n=10) |
| after 30 s idle, docker CLI on the compatible socket | (not measured) | (not measured) | (not measured) | 189.8 ms (worst 197.7, ±5.64, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw |
| after 30 s idle, docker CLI on the compatible socket: CLI launch -> first connect | (not measured) | (not measured) | (not measured) | 24.9 ms (worst 40.6, ±1.32, n=10) |
| after 30 s idle, docker CLI on the compatible socket: engine, first connect -> last byte | (not measured) | (not measured) | (not measured) | 157.1 ms (worst 172.8, ±6.56, n=10) |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri | colima | podman |
|---|---|---|---|---|
| warm: docker run --rm alpine true | load 1.53, free 5411 MB, compr. 4.9 GB, swap 12.3 GB (22:14:54) | load 2.07, free 11013 MB, compr. 5.7 GB, swap 8.9 GB (23:36:23) | load 1.67, free 462 MB, compr. 5.7 GB, swap 8.8 GB (00:54:14) | - |
| warm: docker run --rm alpine true: CLI launch -> first connect | load 1.53, free 5401 MB, compr. 4.9 GB, swap 12.3 GB (22:14:54) | load 2.07, free 10904 MB, compr. 5.7 GB, swap 8.9 GB (23:36:23) | load 1.67, free 468 MB, compr. 5.7 GB, swap 8.8 GB (00:54:15) | - |
| warm: docker run --rm alpine true: engine, first connect -> last byte | load 1.53, free 5401 MB, compr. 4.9 GB, swap 12.3 GB (22:14:54) | load 2.07, free 10903 MB, compr. 5.7 GB, swap 8.9 GB (23:36:23) | load 1.67, free 468 MB, compr. 5.7 GB, swap 8.8 GB (00:54:15) | - |
| after 30 s idle | load 1.53, free 5401 MB, compr. 4.9 GB, swap 12.3 GB (22:14:54) | load 2.07, free 10904 MB, compr. 5.7 GB, swap 8.9 GB (23:36:23) | load 1.67, free 468 MB, compr. 5.7 GB, swap 8.8 GB (00:54:15) | load 2.02, free 333 MB, compr. 6.0 GB, swap 8.7 GB (02:10:24) |
| after 30 s idle: CLI launch -> first connect | load 1.55, free 5059 MB, compr. 4.8 GB, swap 10.0 GB (22:19:54) | load 1.49, free 10874 MB, compr. 5.7 GB, swap 8.9 GB (23:41:24) | load 1.52, free 559 MB, compr. 5.7 GB, swap 8.8 GB (00:59:20) | - |
| after 30 s idle: engine, first connect -> last byte | load 1.55, free 5057 MB, compr. 4.8 GB, swap 10.0 GB (22:19:54) | load 1.49, free 10873 MB, compr. 5.7 GB, swap 8.9 GB (23:41:24) | load 1.52, free 559 MB, compr. 5.7 GB, swap 8.8 GB (00:59:20) | - |
| after 300 s idle | load 1.55, free 5046 MB, compr. 4.8 GB, swap 10.0 GB (22:19:54) | load 1.49, free 10873 MB, compr. 5.7 GB, swap 8.9 GB (23:41:24) | load 1.52, free 559 MB, compr. 5.7 GB, swap 8.8 GB (00:59:20) | load 2.4, free 390 MB, compr. 6.0 GB, swap 8.7 GB (02:15:26) |
| after 300 s idle: CLI launch -> first connect | load 2.2, free 575 MB, compr. 4.1 GB, swap 9.0 GB (23:09:55) | load 2.18, free 8477 MB, compr. 5.6 GB, swap 8.8 GB (00:31:28) | load 1.24, free 491 MB, compr. 5.7 GB, swap 8.7 GB (01:49:25) | - |
| after 300 s idle: engine, first connect -> last byte | load 2.2, free 575 MB, compr. 4.1 GB, swap 9.0 GB (23:09:55) | load 2.18, free 8477 MB, compr. 5.6 GB, swap 8.8 GB (00:31:28) | load 1.24, free 491 MB, compr. 5.7 GB, swap 8.7 GB (01:49:25) | - |
| cold: VM stopped -> run exits | load 2.2, free 575 MB, compr. 4.1 GB, swap 9.0 GB (23:09:55) | load 2.18, free 8474 MB, compr. 5.6 GB, swap 8.8 GB (00:31:29) | load 1.24, free 491 MB, compr. 5.7 GB, swap 8.7 GB (01:49:26) | load 1.06, free 249 MB, compr. 5.9 GB, swap 8.7 GB (03:10:31) |
| cold: VM stopped -> run exits: CLI launch -> first connect | load 1.79, free 516 MB, compr. 4.1 GB, swap 9.0 GB (23:10:20) | load 2.33, free 8325 MB, compr. 5.6 GB, swap 8.8 GB (00:31:52) | load 1.59, free 491 MB, compr. 5.7 GB, swap 8.7 GB (01:51:25) | - |
| cold: VM stopped -> run exits: engine, first connect -> last byte | load 1.79, free 516 MB, compr. 4.1 GB, swap 9.0 GB (23:10:20) | load 2.33, free 8339 MB, compr. 5.6 GB, swap 8.8 GB (00:31:52) | load 1.59, free 491 MB, compr. 5.7 GB, swap 8.7 GB (01:51:25) | - |
| warm: podman run --rm alpine true | - | - | - | load 1.85, free 648 MB, compr. 6.0 GB, swap 8.7 GB (02:10:22) |
| warm: docker CLI on the compatible socket | - | - | - | load 2.02, free 234 MB, compr. 6.0 GB, swap 8.7 GB (02:10:23) |
| warm: docker CLI on the compatible socket: CLI launch -> first connect | - | - | - | load 2.02, free 333 MB, compr. 6.0 GB, swap 8.7 GB (02:10:24) |
| warm: docker CLI on the compatible socket: engine, first connect -> last byte | - | - | - | load 2.02, free 333 MB, compr. 6.0 GB, swap 8.7 GB (02:10:24) |
| after 30 s idle, docker CLI on the compatible socket | - | - | - | load 1.11, free 507 MB, compr. 5.9 GB, swap 8.7 GB (03:05:29) |
| after 30 s idle, docker CLI on the compatible socket: CLI launch -> first connect | - | - | - | load 1.06, free 249 MB, compr. 5.9 GB, swap 8.7 GB (03:10:31) |
| after 30 s idle, docker CLI on the compatible socket: engine, first connect -> last byte | - | - | - | load 1.06, free 249 MB, compr. 5.9 GB, swap 8.7 GB (03:10:31) |

</details>

## 3. Memory over a workload

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| load at start / end (1 min) | 1.8 / 1.31 | 2.32 / 1.73 | 1.02 / 1.72 | 1.53 / 1.64 |
| section took | 139 s | 139 s | 140 s | 140 s |
| footprint before (VM up, nothing running) | 104.6 MB | 129.0 MB | 1,024.1 MB | 387.0 MB |
| workload time (1,000,000 rows: create, index, query) | 1,688.7 ms (worst 1,747.2, ±42.0, n=10) | 1,704.7 ms (worst 1,870.4, ±21.6, n=10) | 1,655.8 ms (worst 1,756.9, ±27.2, n=10) | 1,734.4 ms (worst 1,881.4, ±26.8, n=10) |
| footprint, highest while the workload ran | 1,586.4 MB (worst 1,883.9, ±297.5, n=10) | 1,537.3 MB (worst 1,838.3, ±188.5, n=10) | 2,102.2 MB (worst 2,112.2, ±10.0, n=10) | 1,433.5 MB (worst 1,445.0, ±11.0, n=10) |
| footprint, postgres idle after the workload | 1,883.9 MB | 1,838.3 MB | 2,112.2 MB | 1,445.0 MB |
| footprint 0 s after the container was removed | 1,883.9 MB; VM awake | 1,838.3 MB; VM awake | 2,112.2 MB; VM awake | 1,446.0 MB; VM awake |
| footprint 15 s after the container was removed | 1,885.9 MB; VM awake | 1,838.3 MB; VM awake | 2,112.2 MB; VM awake | 1,446.0 MB; VM awake |
| footprint 30 s after the container was removed | 1,885.9 MB; VM awake | 1,838.3 MB; VM awake | 2,112.2 MB; VM awake | 1,446.0 MB; VM awake |
| footprint 60 s after the container was removed | 1,885.3 MB; VM awake | 1,838.3 MB; VM awake | 2,112.2 MB; VM awake | 1,446.0 MB; VM awake |
| footprint 120 s after the container was removed | 1,885.3 MB; VM awake | 1,838.3 MB; VM awake | 2,120.2 MB; VM awake | 1,447.0 MB; VM awake |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri | colima | podman |
|---|---|---|---|---|
| footprint before (VM up, nothing running) | load 1.8, free 502 MB, compr. 4.1 GB, swap 9.0 GB (23:10:57) | load 2.21, free 6206 MB, compr. 5.6 GB, swap 8.8 GB (00:32:29) | load 1.02, free 477 MB, compr. 5.7 GB, swap 8.7 GB (01:52:03) | load 1.53, free 473 MB, compr. 5.9 GB, swap 8.7 GB (03:13:07) |
| workload time (1,000,000 rows: create, index, query) | load 1.93, free 129 MB, compr. 4.1 GB, swap 9.0 GB (23:11:15) | load 2.3, free 148 MB, compr. 5.4 GB, swap 8.8 GB (00:32:48) | load 1.09, free 209 MB, compr. 5.7 GB, swap 8.7 GB (01:52:21) | load 1.47, free 142 MB, compr. 5.9 GB, swap 8.7 GB (03:13:26) |
| footprint, highest while the workload ran | load 1.93, free 129 MB, compr. 4.1 GB, swap 9.0 GB (23:11:15) | load 2.3, free 147 MB, compr. 5.4 GB, swap 8.8 GB (00:32:48) | load 1.09, free 209 MB, compr. 5.7 GB, swap 8.7 GB (01:52:21) | load 1.47, free 142 MB, compr. 5.9 GB, swap 8.7 GB (03:13:26) |
| footprint, postgres idle after the workload | load 1.93, free 136 MB, compr. 4.1 GB, swap 9.0 GB (23:11:16) | load 2.3, free 142 MB, compr. 5.4 GB, swap 8.8 GB (00:32:48) | load 1.09, free 208 MB, compr. 5.7 GB, swap 8.7 GB (01:52:21) | load 1.47, free 158 MB, compr. 5.9 GB, swap 8.7 GB (03:13:26) |
| footprint 0 s after the container was removed | load 1.93, free 147 MB, compr. 4.1 GB, swap 9.0 GB (23:11:16) | load 2.3, free 134 MB, compr. 5.4 GB, swap 8.8 GB (00:32:49) | load 1.16, free 200 MB, compr. 5.7 GB, swap 8.7 GB (01:52:22) | load 1.47, free 158 MB, compr. 5.9 GB, swap 8.7 GB (03:13:27) |
| footprint 15 s after the container was removed | load 1.65, free 356 MB, compr. 4.1 GB, swap 9.0 GB (23:11:31) | load 2.01, free 135 MB, compr. 5.4 GB, swap 8.8 GB (00:33:04) | load 0.98, free 265 MB, compr. 5.7 GB, swap 8.7 GB (01:52:37) | load 1.38, free 544 MB, compr. 5.9 GB, swap 8.7 GB (03:13:42) |
| footprint 30 s after the container was removed | load 1.28, free 497 MB, compr. 4.1 GB, swap 9.0 GB (23:11:46) | load 1.79, free 140 MB, compr. 5.4 GB, swap 8.8 GB (00:33:19) | load 1.48, free 265 MB, compr. 5.7 GB, swap 8.7 GB (01:52:52) | load 1.84, free 581 MB, compr. 5.9 GB, swap 8.7 GB (03:13:57) |
| footprint 60 s after the container was removed | load 1.83, free 529 MB, compr. 4.1 GB, swap 9.0 GB (23:12:16) | load 1.83, free 130 MB, compr. 5.4 GB, swap 8.8 GB (00:33:49) | load 1.47, free 593 MB, compr. 5.7 GB, swap 8.7 GB (01:53:22) | load 1.82, free 539 MB, compr. 5.9 GB, swap 8.7 GB (03:14:27) |
| footprint 120 s after the container was removed | load 1.31, free 489 MB, compr. 4.1 GB, swap 9.0 GB (23:13:16) | load 1.73, free 576 MB, compr. 5.4 GB, swap 8.8 GB (00:34:49) | load 1.72, free 522 MB, compr. 5.7 GB, swap 8.7 GB (01:54:22) | load 1.64, free 555 MB, compr. 5.9 GB, swap 8.7 GB (03:15:27) |

</details>

Memory after the soak: see section 7 (footprint right after, and after the idle that follows).

## 4. Published ports

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| load at start / end (1 min) | 1.78 / 2.41 | 1.79 / 2.61 | 1.93 / 3.23 | 1.6 / 1.91 |
| section took | 310 s | 6 s | 21 s | 7 s |
| connect to first byte (100 connections) | 0.32 ms (worst 0.49, ±0.02, n=100) | 0.33 ms (worst 0.85, ±0.02, n=100) | 0.47 ms (worst 0.71, ±0.05, n=100) | 0.58 ms (worst 1.02, ±0.03, n=100) |
| requests/s (2000 requests, a connection each, 8 at once) | 2,796.5 req/s (worst 105.3, ±2,667.1, n=10); 1 failed: 1 of 2000 requests failed or stalled 10 s | 9,146.6 req/s (worst 4,070.6, ±138.1, n=10) | 8,670.3 req/s (worst 8,233.0, ±71.3, n=10) | 6,429.6 req/s (worst 5,875.2, ±140.7, n=10) |
| 1024 MiB download through the port | 6,756.0 MB/s (worst 6,186.8, ±37.3, n=10) | 8,067.7 MB/s (worst 1,109.1, ±86.1, n=10) | 596.9 MB/s (worst 593.6, ±3.18, n=10) | 3,217.7 MB/s (worst 2,977.8, ±19.7, n=10) |
| first byte, container asleep (Doze only) | 25.9 ms (worst 32.1, ±2.56, n=9); 1 failed: timeout: timed out; phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep (Doze's dev.doze.sleep label) | not supported: no per-container sleep (Doze's dev.doze.sleep label) | not supported: no per-container sleep (Doze's dev.doze.sleep label) |
| first byte, container and VM asleep (Doze only) | 188.8 ms (worst 199.6, ±1.93, n=10); phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep | not supported: no per-container sleep | not supported: no per-container sleep |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri | colima | podman |
|---|---|---|---|---|
| connect to first byte (100 connections) | load 1.78, free 129 MB, compr. 4.1 GB, swap 9.0 GB (23:13:53) | load 1.97, free 136 MB, compr. 5.4 GB, swap 8.8 GB (00:35:26) | load 2.02, free 139 MB, compr. 5.7 GB, swap 8.7 GB (01:54:59) | load 1.47, free 135 MB, compr. 5.9 GB, swap 8.7 GB (03:16:04) |
| requests/s (2000 requests, a connection each, 8 at once) | load 1.78, free 133 MB, compr. 4.1 GB, swap 9.0 GB (23:13:53) | load 1.97, free 132 MB, compr. 5.4 GB, swap 8.8 GB (00:35:26) | load 2.02, free 139 MB, compr. 5.7 GB, swap 8.7 GB (01:54:59) | load 1.47, free 133 MB, compr. 5.9 GB, swap 8.7 GB (03:16:04) |
| 1024 MiB download through the port | load 1.93, free 429 MB, compr. 4.1 GB, swap 9.0 GB (23:14:34) | load 1.97, free 123 MB, compr. 5.4 GB, swap 8.8 GB (00:35:28) | load 2.02, free 113 MB, compr. 5.7 GB, swap 8.7 GB (01:55:02) | load 1.47, free 134 MB, compr. 5.9 GB, swap 8.7 GB (03:16:07) |
| first byte, container asleep (Doze only) | load 1.93, free 371 MB, compr. 4.1 GB, swap 9.0 GB (23:14:36) | - | - | - |
| first byte, container and VM asleep (Doze only) | load 2.19, free 441 MB, compr. 4.1 GB, swap 9.0 GB (23:17:17) | - | - | - |

</details>

## 5. Files

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| load at start / end (1 min) | 1.87 / 1.98 | 1.92 / 2.32 | 2.2 / 2.51 | 2.0 / 1.94 |
| section took | 307 s | 120 s | 145 s | 702 s |
| copy 20,000 files bind -> volume (once) | 3,860.0 ms | 5,058.6 ms | 4,719.1 ms | 25,865.8 ms |
| bind mount: stat walk of 20,000 files | 913.9 ms (worst 937.6, ±10.3, n=10) | 1,356.6 ms (worst 1,664.7, ±199.8, n=10) | 893.2 ms (worst 1,274.2, ±12.7, n=10) | 9,697.2 ms (worst 9,730.5, ±15.7, n=10) |
| bind mount: read 20,000 files | 2,467.9 ms (worst 2,540.6, ±15.2, n=10) | 2,868.9 ms (worst 3,259.9, ±195.4, n=10) | 2,257.1 ms (worst 2,303.2, ±25.4, n=10) | 14,044.7 ms (worst 14,080.8, ±28.9, n=10) |
| bind mount: write 5,000 small files | 1,169.4 ms (worst 1,213.6, ±24.3, n=10) | 1,195.7 ms (worst 1,238.2, ±19.1, n=10) | 1,050.0 ms (worst 1,115.9, ±54.0, n=10) | 3,862.5 ms (worst 3,940.9, ±42.7, n=10) |
| bind mount: 1024 MiB sequential write (fsync) | 2,413.2 MiB/s (worst 1,751.3, ±25.1, n=10) | 2,361.4 MiB/s (worst 2,149.1, ±73.4, n=10) | 2,482.5 MiB/s (worst 2,136.3, ±146.7, n=10) | 2,464.1 MiB/s (worst 2,034.0, ±32.6, n=10) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | 4,575.5 MiB/s (worst 4,300.5, ±29.5, n=10) | 4,004.7 MiB/s (worst 3,406.1, ±140.2, n=10) | 4,275.1 MiB/s (worst 4,153.2, ±77.7, n=10) | 2,608.9 MiB/s (worst 2,459.9, ±16.4, n=10) |
| named volume: stat walk of 20,000 files | 45.5 ms (worst 82.0, ±0.51, n=10) | 265.1 ms (worst 389.1, ±46.3, n=10) | 61.3 ms (worst 81.2, ±1.52, n=10) | 55.4 ms (worst 84.3, ±0.64, n=10) |
| named volume: read 20,000 files | 49.1 ms (worst 74.0, ±1.41, n=10) | 798.0 ms (worst 851.6, ±44.4, n=10) | 66.4 ms (worst 645.9, ±1.16, n=10) | 71.9 ms (worst 1,184.0, ±1.40, n=10) |
| named volume: write 5,000 small files | 26.8 ms (worst 39.9, ±2.06, n=10) | 26.1 ms (worst 28.8, ±1.04, n=10) | 33.6 ms (worst 35.5, ±0.60, n=10) | 43.9 ms (worst 45.0, ±0.39, n=10) |
| named volume: 1024 MiB sequential write (fsync) | 3,257.9 MiB/s (worst 2,400.8, ±58.3, n=10) | 4,694.8 MiB/s (worst 1,675.1, ±529.8, n=10) | 2,878.4 MiB/s (worst 2,718.6, ±79.7, n=10) | 5,485.1 MiB/s (worst 4,344.9, ±543.7, n=10) |
| named volume: 1024 MiB sequential read (just written: may be cached) | 27,801.8 MiB/s (worst 15,385.0, ±426.5, n=10) | 40,729.8 MiB/s (worst 10,973.7, ±335.9, n=10) | 8,481.3 MiB/s (worst 8,156.9, ±121.4, n=10) | 17,493.5 MiB/s (worst 13,772.3, ±461.7, n=10) |
| container layer: stat walk of 20,000 files | 51.3 ms (worst 74.1, ±2.23, n=10) | 44.7 ms (worst 317.6, ±0.40, n=10) | 65.6 ms (worst 102.9, ±0.90, n=10) | 61.2 ms (worst 118.8, ±0.32, n=10) |
| container layer: read 20,000 files | 54.6 ms (worst 852.1, ±0.81, n=10) | 50.8 ms (worst 655.6, ±0.44, n=10) | 73.7 ms (worst 950.3, ±1.10, n=10) | 81.0 ms (worst 1,259.4, ±0.49, n=10) |
| container layer: write 5,000 small files | 31.5 ms (worst 36.3, ±0.26, n=10) | 28.9 ms (worst 35.6, ±0.33, n=10) | 43.3 ms (worst 45.6, ±0.54, n=10) | 52.8 ms (worst 56.5, ±1.12, n=10) |
| container layer: 1024 MiB sequential write (fsync) | 3,532.1 MiB/s (worst 3,318.8, ±56.2, n=10) | 7,754.4 MiB/s (worst 4,132.0, ±3,555.4, n=10) | 2,716.8 MiB/s (worst 2,567.9, ±57.2, n=10) | 8,648.2 MiB/s (worst 3,601.3, ±1,609.0, n=10) |
| container layer: 1024 MiB sequential read (just written: may be cached) | 28,706.6 MiB/s (worst 25,777.4, ±453.1, n=10) | 17,550.1 MiB/s (worst 11,829.6, ±1,002.1, n=10) | 8,580.7 MiB/s (worst 8,014.3, ±153.8, n=10) | 16,751.3 MiB/s (worst 13,465.9, ±458.1, n=10) |
| bind mount: git status, 15,000 files | 200.9 ms (worst 1,324.6, ±4.95, n=10); the first run refreshes the index (stat data differ from the Mac's) | 200.6 ms (worst 2,165.7, ±2.75, n=10); the first run refreshes the index (stat data differ from the Mac's) | 194.6 ms (worst 1,652.9, ±3.93, n=10); the first run refreshes the index (stat data differ from the Mac's) | 1,079.7 ms (worst 12,729.7, ±6.09, n=10); the first run refreshes the index (stat data differ from the Mac's) |
| named volume: git status, 15,000 files | 8.32 ms (worst 38.3, ±0.40, n=10); the first run refreshes the index (stat data differ from the Mac's) | 8.14 ms (worst 458.1, ±0.42, n=10); the first run refreshes the index (stat data differ from the Mac's) | 12.9 ms (worst 55.0, ±0.37, n=10); the first run refreshes the index (stat data differ from the Mac's) | 10.2 ms (worst 53.9, ±0.62, n=10); the first run refreshes the index (stat data differ from the Mac's) |
| container layer: git status, 15,000 files | 9.26 ms (worst 41.7, ±0.60, n=10); the first run refreshes the index (stat data differ from the Mac's) | 8.50 ms (worst 554.5, ±0.49, n=10); the first run refreshes the index (stat data differ from the Mac's) | 14.4 ms (worst 61.5, ±0.40, n=10); the first run refreshes the index (stat data differ from the Mac's) | 11.7 ms (worst 61.0, ±0.43, n=10); the first run refreshes the index (stat data differ from the Mac's) |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri | colima | podman |
|---|---|---|---|---|
| copy 20,000 files bind -> volume (once) | load 1.89, free 1214 MB, compr. 4.0 GB, swap 9.0 GB (23:19:42) | load 2.09, free 146 MB, compr. 5.4 GB, swap 8.8 GB (00:36:12) | load 1.94, free 170 MB, compr. 5.7 GB, swap 8.7 GB (01:56:31) | load 1.66, free 132 MB, compr. 5.9 GB, swap 8.7 GB (03:17:13) |
| bind mount: stat walk of 20,000 files | load 2.3, free 549 MB, compr. 4.0 GB, swap 9.0 GB (23:20:15) | load 1.76, free 330 MB, compr. 5.4 GB, swap 8.8 GB (00:36:56) | load 1.97, free 398 MB, compr. 5.7 GB, swap 8.7 GB (01:57:03) | load 1.09, free 519 MB, compr. 5.9 GB, swap 8.7 GB (03:21:12) |
| bind mount: read 20,000 files | load 2.3, free 549 MB, compr. 4.0 GB, swap 9.0 GB (23:20:15) | load 1.76, free 333 MB, compr. 5.4 GB, swap 8.8 GB (00:36:56) | load 1.97, free 398 MB, compr. 5.7 GB, swap 8.7 GB (01:57:03) | load 1.09, free 519 MB, compr. 5.9 GB, swap 8.7 GB (03:21:12) |
| bind mount: write 5,000 small files | load 2.3, free 549 MB, compr. 4.0 GB, swap 9.0 GB (23:20:15) | load 1.76, free 333 MB, compr. 5.4 GB, swap 8.8 GB (00:36:56) | load 1.97, free 398 MB, compr. 5.7 GB, swap 8.7 GB (01:57:03) | load 1.09, free 518 MB, compr. 5.9 GB, swap 8.7 GB (03:21:12) |
| bind mount: 1024 MiB sequential write (fsync) | load 10.59, free 146 MB, compr. 5.8 GB, swap 9.0 GB (23:20:39) | load 3.68, free 162 MB, compr. 5.8 GB, swap 8.8 GB (00:37:21) | load 4.77, free 149 MB, compr. 5.9 GB, swap 8.7 GB (01:57:27) | load 11.53, free 1400 MB, compr. 5.9 GB, swap 8.7 GB (03:22:34) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | load 10.59, free 146 MB, compr. 5.8 GB, swap 9.0 GB (23:20:39) | load 3.68, free 162 MB, compr. 5.8 GB, swap 8.8 GB (00:37:21) | load 4.77, free 149 MB, compr. 5.9 GB, swap 8.7 GB (01:57:27) | load 11.53, free 1400 MB, compr. 5.9 GB, swap 8.7 GB (03:22:34) |
| named volume: stat walk of 20,000 files | load 10.59, free 157 MB, compr. 5.8 GB, swap 9.0 GB (23:20:40) | load 3.34, free 10283 MB, compr. 5.8 GB, swap 8.8 GB (00:37:31) | load 4.71, free 162 MB, compr. 6.0 GB, swap 8.7 GB (01:57:29) | load 11.53, free 1101 MB, compr. 5.9 GB, swap 8.7 GB (03:22:37) |
| named volume: read 20,000 files | load 10.59, free 157 MB, compr. 5.8 GB, swap 9.0 GB (23:20:40) | load 3.34, free 10283 MB, compr. 5.8 GB, swap 8.8 GB (00:37:31) | load 4.71, free 162 MB, compr. 6.0 GB, swap 8.7 GB (01:57:29) | load 11.53, free 1115 MB, compr. 5.9 GB, swap 8.7 GB (03:22:37) |
| named volume: write 5,000 small files | load 2.05, free 587 MB, compr. 5.8 GB, swap 9.0 GB (23:24:20) | load 2.9, free 10300 MB, compr. 5.7 GB, swap 8.8 GB (00:37:41) | load 2.67, free 556 MB, compr. 5.9 GB, swap 8.7 GB (01:58:19) | load 1.67, free 1863 MB, compr. 5.9 GB, swap 8.7 GB (03:26:47) |
| named volume: 1024 MiB sequential write (fsync) | load 1.97, free 139 MB, compr. 5.9 GB, swap 9.0 GB (23:24:26) | load 2.83, free 149 MB, compr. 5.7 GB, swap 8.8 GB (00:37:46) | load 2.53, free 152 MB, compr. 6.0 GB, swap 8.7 GB (01:58:26) | load 1.69, free 806 MB, compr. 5.9 GB, swap 8.7 GB (03:26:52) |
| named volume: 1024 MiB sequential read (just written: may be cached) | load 1.97, free 139 MB, compr. 5.9 GB, swap 9.0 GB (23:24:26) | load 2.83, free 149 MB, compr. 5.7 GB, swap 8.8 GB (00:37:46) | load 2.53, free 152 MB, compr. 6.0 GB, swap 8.7 GB (01:58:26) | load 1.69, free 806 MB, compr. 5.9 GB, swap 8.7 GB (03:26:52) |
| container layer: stat walk of 20,000 files | load 1.97, free 188 MB, compr. 5.9 GB, swap 9.0 GB (23:24:28) | load 2.83, free 194 MB, compr. 5.7 GB, swap 8.8 GB (00:37:48) | load 2.41, free 226 MB, compr. 6.0 GB, swap 8.7 GB (01:58:29) | load 1.64, free 771 MB, compr. 5.9 GB, swap 8.7 GB (03:26:56) |
| container layer: read 20,000 files | load 1.97, free 188 MB, compr. 5.9 GB, swap 9.0 GB (23:24:28) | load 2.83, free 194 MB, compr. 5.7 GB, swap 8.8 GB (00:37:48) | load 2.41, free 226 MB, compr. 6.0 GB, swap 8.7 GB (01:58:29) | load 1.64, free 774 MB, compr. 5.9 GB, swap 8.7 GB (03:26:56) |
| container layer: write 5,000 small files | load 1.97, free 188 MB, compr. 5.9 GB, swap 9.0 GB (23:24:28) | load 2.83, free 194 MB, compr. 5.7 GB, swap 8.8 GB (00:37:48) | load 2.41, free 226 MB, compr. 6.0 GB, swap 8.7 GB (01:58:29) | load 1.64, free 774 MB, compr. 5.9 GB, swap 8.7 GB (03:26:56) |
| container layer: 1024 MiB sequential write (fsync) | load 1.97, free 150 MB, compr. 5.9 GB, swap 9.0 GB (23:24:33) | load 2.68, free 196 MB, compr. 5.7 GB, swap 8.8 GB (00:37:52) | load 2.46, free 143 MB, compr. 6.0 GB, swap 8.7 GB (01:58:36) | load 1.64, free 187 MB, compr. 5.9 GB, swap 8.7 GB (03:27:00) |
| container layer: 1024 MiB sequential read (just written: may be cached) | load 1.97, free 150 MB, compr. 5.9 GB, swap 9.0 GB (23:24:33) | load 2.68, free 196 MB, compr. 5.7 GB, swap 8.8 GB (00:37:52) | load 2.46, free 143 MB, compr. 6.0 GB, swap 8.7 GB (01:58:36) | load 1.64, free 187 MB, compr. 5.9 GB, swap 8.7 GB (03:27:00) |
| bind mount: git status, 15,000 files | load 1.89, free 195 MB, compr. 5.9 GB, swap 9.0 GB (23:24:41) | load 2.35, free 262 MB, compr. 5.7 GB, swap 8.8 GB (00:38:01) | load 2.39, free 166 MB, compr. 6.0 GB, swap 8.7 GB (01:58:46) | load 1.55, free 158 MB, compr. 5.9 GB, swap 8.7 GB (03:27:54) |
| named volume: git status, 15,000 files | load 1.98, free 187 MB, compr. 5.9 GB, swap 9.0 GB (23:24:44) | load 2.32, free 274 MB, compr. 5.7 GB, swap 8.8 GB (00:38:06) | load 2.51, free 207 MB, compr. 6.0 GB, swap 8.7 GB (01:58:49) | load 1.64, free 513 MB, compr. 5.9 GB, swap 8.7 GB (03:28:17) |
| container layer: git status, 15,000 files | load 1.98, free 209 MB, compr. 5.9 GB, swap 9.0 GB (23:24:44) | load 2.32, free 276 MB, compr. 5.7 GB, swap 8.8 GB (00:38:07) | load 2.51, free 205 MB, compr. 6.0 GB, swap 8.7 GB (01:58:50) | load 1.64, free 413 MB, compr. 5.9 GB, swap 8.7 GB (03:28:17) |

</details>

## 6. Network between containers

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| load at start / end (1 min) | 1.9 / 1.8 | 1.85 / 1.7 | 2.97 / 2.28 | 1.53 / 1.19 |
| section took | 44 s | 43 s | 45 s | 15 s |
| ping round trip by name (average of 20) | 0.10 ms (worst 0.10, ±0.00, n=10) | 0.10 ms (worst 0.12, ±0.00, n=10) | 0.13 ms (worst 0.14, ±0.01, n=10) | no value: PING h2h-srv (10.89.0.2): 56 data bytes
ping: permission denied (are you root?); PING h2h-srv (10.89.0.2): 56 data bytes |
| TCP throughput, 1024 MiB container to container | 8,344.2 MB/s (worst 8,267.9, ±75.0, n=10) | 7,530.2 MB/s (worst 7,341.7, ±38.6, n=10) | 7,722.3 MB/s (worst 7,472.6, ±154.9, n=10) | 6,074.6 MB/s (worst 5,805.3, ±122.0, n=10) |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri | colima | podman |
|---|---|---|---|---|
| ping round trip by name (average of 20) | load 1.99, free 498 MB, compr. 5.9 GB, swap 9.0 GB (23:25:23) | load 1.7, free 392 MB, compr. 5.7 GB, swap 8.8 GB (00:38:46) | load 2.97, free 415 MB, compr. 6.0 GB, swap 8.7 GB (01:59:30) | load 1.41, free 546 MB, compr. 5.9 GB, swap 8.7 GB (03:29:07) |
| TCP throughput, 1024 MiB container to container | load 1.79, free 409 MB, compr. 5.9 GB, swap 8.9 GB (23:26:03) | load 1.7, free 336 MB, compr. 5.7 GB, swap 8.8 GB (00:39:25) | load 2.28, free 492 MB, compr. 6.0 GB, swap 8.7 GB (02:00:09) | load 1.41, free 562 MB, compr. 5.9 GB, swap 8.7 GB (03:29:08) |

</details>

## 7. Soak

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| load at start / end (1 min) | 1.9 / 1.34 | 1.68 / 1.54 | 2.06 / 1.57 | 1.05 / 1.91 |
| section took | 121 s | 129 s | 128 s | 128 s |
| footprint before | 2,033.3 MB | 1,651.0 MB | 2,155.4 MB | 1,622.0 MB |
| 200 runs, 8 at once: time per run | 31.1 ms (worst 49.8, ±2.12, n=200) | 335.8 ms (worst 464.6, ±34.0, n=200) | 264.2 ms (worst 420.8, ±24.5, n=200) | 274.6 ms (worst 485.7, ±39.2, n=200) |
| failures | 0 runs | 0 runs | 0 runs | 0 runs |
| runs per second | 246.8 runs/s | 23.9 runs/s | 29.5 runs/s | 27.9 runs/s |
| footprint right after | 2,033.8 MB | 1,646.0 MB | 2,155.9 MB | 1,623.0 MB |
| footprint after 120 s idle | 2,031.6 MB; VM awake | 11.0 MB; VM asleep | 2,171.9 MB; VM awake | 1,623.0 MB; VM awake |
| containers left over | 0 containers | 0 containers | 0 containers | 0 containers |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri | colima | podman |
|---|---|---|---|---|
| footprint before | load 1.75, free 230 MB, compr. 5.9 GB, swap 8.9 GB (23:26:41) | load 1.68, free 576 MB, compr. 5.7 GB, swap 8.8 GB (00:40:04) | load 2.06, free 432 MB, compr. 6.0 GB, swap 8.7 GB (02:00:48) | load 1.05, free 433 MB, compr. 5.9 GB, swap 8.7 GB (03:29:57) |
| 200 runs, 8 at once: time per run | load 1.75, free 185 MB, compr. 5.9 GB, swap 8.9 GB (23:26:42) | load 1.57, free 336 MB, compr. 5.7 GB, swap 8.8 GB (00:40:12) | load 2.29, free 285 MB, compr. 6.0 GB, swap 8.7 GB (02:00:55) | load 1.2, free 505 MB, compr. 5.9 GB, swap 8.7 GB (03:30:04) |
| failures | load 1.75, free 185 MB, compr. 5.9 GB, swap 8.9 GB (23:26:42) | load 1.57, free 336 MB, compr. 5.7 GB, swap 8.8 GB (00:40:12) | load 2.29, free 285 MB, compr. 6.0 GB, swap 8.7 GB (02:00:55) | load 1.2, free 504 MB, compr. 5.9 GB, swap 8.7 GB (03:30:04) |
| runs per second | load 1.75, free 185 MB, compr. 5.9 GB, swap 8.9 GB (23:26:42) | load 1.57, free 332 MB, compr. 5.7 GB, swap 8.8 GB (00:40:12) | load 2.29, free 285 MB, compr. 6.0 GB, swap 8.7 GB (02:00:55) | load 1.2, free 504 MB, compr. 5.9 GB, swap 8.7 GB (03:30:04) |
| footprint right after | load 1.75, free 185 MB, compr. 5.9 GB, swap 8.9 GB (23:26:42) | load 1.57, free 328 MB, compr. 5.7 GB, swap 8.8 GB (00:40:12) | load 2.29, free 285 MB, compr. 6.0 GB, swap 8.7 GB (02:00:55) | load 1.2, free 504 MB, compr. 5.9 GB, swap 8.7 GB (03:30:04) |
| footprint after 120 s idle | load 1.34, free 427 MB, compr. 5.8 GB, swap 8.9 GB (23:28:42) | load 1.54, free 1964 MB, compr. 5.7 GB, swap 8.8 GB (00:42:12) | load 1.57, free 294 MB, compr. 6.0 GB, swap 8.7 GB (02:02:56) | load 1.91, free 507 MB, compr. 5.9 GB, swap 8.7 GB (03:32:04) |
| containers left over | load 1.34, free 408 MB, compr. 5.8 GB, swap 8.9 GB (23:28:42) | load 1.54, free 1946 MB, compr. 5.7 GB, swap 8.8 GB (00:42:12) | load 1.57, free 276 MB, compr. 6.0 GB, swap 8.7 GB (02:02:56) | load 1.91, free 503 MB, compr. 5.9 GB, swap 8.7 GB (03:32:04) |

</details>

## 8. Correctness

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| load at start / end (1 min) | 1.82 / 1.52 | 1.75 / 1.74 | 1.78 / 1.79 | 1.36 / 2.27 |
| section took | 126 s | 71 s | 82 s | 100 s |
| S2 battery: steps passed | 25 steps; of 28 | 28 steps; of 28 | 27 steps; of 28 | 25 steps; of 28 |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri | colima | podman |
|---|---|---|---|---|
| S2 battery: steps passed | load 1.61, free 9626 MB, compr. 5.7 GB, swap 8.9 GB (23:31:18) | load 1.55, free 243 MB, compr. 5.7 GB, swap 8.8 GB (00:43:52) | load 1.95, free 271 MB, compr. 6.1 GB, swap 8.7 GB (02:04:46) | load 1.69, free 273 MB, compr. 5.9 GB, swap 8.7 GB (03:33:52) |

</details>

### The S2 battery, per step

| step | doze | kiri | colima | podman |
|---|---|---|---|---|
| basics | pass | pass | pass | pass |
| pull | FAIL:  / docker pull public.ecr.aws/docker/library/nginx:alpine -> rc 1: the registry answered 4 | pass | pass | pass |
| run-detached-everything | pass | pass | pass | pass |
| run-tty | pass | pass | pass | pass |
| run-stdin | pass | pass | pass | pass |
| run-pty-interactive | pass | pass | pass | pass |
| run-hardened | pass | pass | pass | pass |
| run-privileged | pass | pass | pass | pass |
| networks | pass | pass | pass | FAIL:  / docker run --rm --label dev.doze.h2h=1 --network h2h-s2-net public.ecr -> rc 1: ping: p |
| exec | pass | pass | pass | pass |
| logs | pass | pass | pass | pass |
| attach | pass | pass | pass | pass |
| inspect-and-stats | pass | pass | pass | pass |
| lifecycle | FAIL:  / docker restart -t 2 h2h-s2-web -> rc 1: Error response from daemon: failed to set up co | pass | pass | pass |
| cp | pass | pass | pass | pass |
| image-ops | pass | pass | pass | pass |
| image-ops-tag-history | pass | pass | pass | pass |
| volumes | pass | pass | pass | pass |
| events | pass | pass | pass | FAIL:  / docker events: no 'destroy' event |
| build-legacy | FAIL:  / docker build --label dev.doze.h2h=1 -t h2h-s2/legacy:1 /Users/srini/Co -> rc 1: Error r | pass | FAIL:  / docker build --label dev.doze.h2h=1 -t h2h-s2/legacy:1 /Users/srini/Co -> rc 1: the --m | pass |
| build-buildkit-docker-driver | pass | pass | pass | pass |
| build-output-local | pass | pass | pass | pass |
| buildx-container-driver | pass | pass | pass | pass |
| registry-push | pass | pass | pass | FAIL:  / docker push localhost:15100/h2h-s2/alpine:1 -> rc 1: Error response from daemon: trying |
| compose-up | pass | pass | pass | pass |
| compose-run-profile | pass | pass | pass | pass |
| compose-down | pass | pass | pass | pass |
| testcontainers | pass | pass | pass | pass |

### Differential: 20 docker CLI commands, against Colima's Moby

| case | doze | kiri | colima | podman |
|---|---|---|---|---|
| run --rm echo | same | same | same | same |
| exit code 3 with out and err | same | same | same | same |
| exit 127 no such program | same | same | same | DIFF(rc): rc 1; unable to upgrade to tcp, received 500 |
| exit 126 not executable | same | same | same | DIFF(rc): rc 1; unable to upgrade to tcp, received 500 |
| exit 125 refused (--memory 1k) | same | same | same | DIFF(rc): rc 1; unable to upgrade to tcp, received 500 |
| exit 137 killed | same | same | same | same |
| stop without init: 137 | same | same | same | same |
| --name conflict | same | same | same | same |
| -e -w -u --entrypoint | same | same | same | same |
| --read-only | same | same | same | same |
| --tmpfs | same | same | same | same |
| -v named volume kept | same | same | same | same |
| --memory --cpus in the cgroup | same | same | same | same |
| --restart on-failure:2 | same | same | same | same |
| stdin piping | same | same | same | same |
| 1 MB through stdin | same | same | same | same |
| interleaved out/err | same | same | same | same |
| exec env, dir, user, exit, stdin | same | same | same | same |
| logs of a stopped container | same | same | same | same |
| what is not there | same | same | same | same |
| **same as Moby** | 20 of 20 | 20 of 20 | 20 of 20 | 17 of 20 |

## 9. Images and disk

| | doze | kiri | colima | podman |
|---|---|---|---|---|
| load at start / end (1 min) | 1.74 / 1.4 | 2.04 / 2.1 | 1.57 / 1.64 | 1.71 / 2.44 |
| section took | 48 s | 344 s | 59 s | 52 s |
| pull postgres:16, cold image cache | 15,775.8 ms (worst 16,392.9, ±319.5, n=3); from public.ecr.aws: the registry and the network are in this number | 14,641.1 ms (worst 14,967.0, ±325.9, n=3); from public.ecr.aws: the registry and the network are in this number | 19,021.3 ms (worst 19,162.2, ±89.2, n=3); from public.ecr.aws: the registry and the network are in this number | 16,986.1 ms (worst 17,063.1, ±77.0, n=3); from public.ecr.aws: the registry and the network are in this number |
| first run of postgres:16 after the pull (postgres --version) | 68.2 ms (worst 68.9, ±0.72, n=3) | 45.0 ms (worst 63.2, ±4.76, n=3) | 174.2 ms (worst 175.4, ±1.13, n=3) | 150.2 ms (worst 160.4, ±0.59, n=3) |
| disk used on the Mac (du, allocated), images of the run present | 2,030.0 MB; /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/h2h/work/doze/data | 16,191.4 MB; /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/h2h/work/kiri | 1,538.9 MB; /Users/srini/.colima/_lima/colima-doze-h2h, /Users/srini/.colima/doze-h2h | 18,983.3 MB; /Users/srini/.local/share/containers/podman/machine/libkrun/doze-h2h-arm64.raw, /Users/sri |
| install size on the Mac | 15.9 MB | 167.6 MB | 87.7 MB | 131.5 MB |
| docker system df | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          10        1         1.994GB   1.691GB (84%) / Containers      1         1         0B | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          10        1         1.779GB   1.272GB (71%) / Containers      2         0         12 | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          10        0         2.089GB   2.055GB (98%) / Containers      0         0         0B | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          10        1         1.467GB   1.211GB (82%) / Containers      1         1         32 |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri | colima | podman |
|---|---|---|---|---|
| pull postgres:16, cold image cache | load 1.4, free 7824 MB, compr. 5.7 GB, swap 8.9 GB (23:32:50) | load 1.98, free 439 MB, compr. 5.7 GB, swap 8.8 GB (00:45:19) | load 1.64, free 148 MB, compr. 6.0 GB, swap 8.7 GB (02:06:29) | load 2.44, free 278 MB, compr. 5.9 GB, swap 8.7 GB (03:35:49) |
| first run of postgres:16 after the pull (postgres --version) | load 1.4, free 7824 MB, compr. 5.7 GB, swap 8.9 GB (23:32:50) | load 1.98, free 439 MB, compr. 5.7 GB, swap 8.8 GB (00:45:19) | load 1.64, free 148 MB, compr. 6.0 GB, swap 8.7 GB (02:06:29) | load 2.44, free 278 MB, compr. 5.9 GB, swap 8.7 GB (03:35:49) |
| disk used on the Mac (du, allocated), images of the run present | load 1.4, free 7824 MB, compr. 5.7 GB, swap 8.9 GB (23:32:50) | load 2.1, free 444 MB, compr. 5.7 GB, swap 8.8 GB (00:50:19) | load 1.64, free 148 MB, compr. 6.0 GB, swap 8.7 GB (02:06:29) | load 2.44, free 269 MB, compr. 5.9 GB, swap 8.7 GB (03:35:49) |
| install size on the Mac | load 1.4, free 7824 MB, compr. 5.7 GB, swap 8.9 GB (23:32:50) | load 2.1, free 444 MB, compr. 5.7 GB, swap 8.8 GB (00:50:19) | load 1.64, free 148 MB, compr. 6.0 GB, swap 8.7 GB (02:06:29) | load 2.44, free 269 MB, compr. 5.9 GB, swap 8.7 GB (03:35:49) |
| docker system df | - | - | - | - |

</details>

## VM starts and stops caused by this run

Starting and stopping VMs reconfigures the Mac's network. 'requested' = the harness asked; 'observed' = the product's VM process appeared or went (includes a product's own idle sleep and a wake by `docker run`). Times in `vm_events.json`.

| product | requested | observed VM starts | observed VM stops |
|---|---|---|---|
| doze | VM stop 21, VM wake 1, engine+VM start 1, engine+VM stop 2 | 5 | 5 |
| kiri | VM stop 11, VM wake 2, engine+VM start 1, engine+VM stop 1 | 7 | 7 |
| colima | VM stop 12, engine+VM start 12 | 12 | 12 |
| podman | VM stop 12, engine+VM start 12 | 12 | 12 |

First event 2026-11-30 22:11:26, last 2026-12-01 03:35:54.
