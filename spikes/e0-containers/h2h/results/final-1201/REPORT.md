# Head-to-head: final

Every section ran with the machine idle (load below the threshold at its start and end, nothing else above 20% of a core) and names resolving. Left out of the 20% check by --allow-busy: WindowServer, fseventsd.

Machine: Apple M5 Max, 18 cores, 36 GB, macOS 27.0; Docker version 29.7.1, build e9452d6e78; Compose 5.4.0.

Each cell: median (worst, ± median absolute deviation, n runs). Memory is macOS `footprint` of every process of the product. Podman's start and soak rows use the `podman` CLI; every other row uses the docker CLI on each product's Docker API socket. Start rows through the timestamping proxy (`../idle/tsproxy.py`, about 1-2 ms) are split into the docker CLI's own launch (launch to its first connection: the Mac's cost, the same for every product) and the engine's part (first connection to the last byte back). Every row records the Mac's load and memory (free, compressor, swap) beside it: on a Mac short of memory that dominates after-idle timings.

## Products

| | doze | kiri |
|---|---|---|
| version | older than their sources: none; assets dated: {'doze-vmm': '12-01 13:13', 'Image': '12-01 07:43', 'initramfs.cpio': '12-01 12:56'}; git: 3f175d931; working tree has uncommitted changes in the engine crates: False; daemon built: 2026-12-01 13:12; assets sha256/16: {'doze-vmm': '3c915a6f2451b92b', 'Image': 'f1574419e6f436b9', 'initramfs.cpio': '1e1d530e6adcda9d'}; guest: 4 CPUs, 2048 MiB (--cpus 4 - | version: 0.2.2; source: https://github.com/libracoder/kiri/releases/tag/v0.2.2 via `brew install --cask libracoder/kiri/kiri`; dmg sha256: 0f0ed39fc08f971c33ead60371c9d58768d993a853407e136f63f62a7edc9864; run as: headless `kiri daemon` with its own HOME, KIRI_DATA_DIR and KIRI_SOCKET; KIRI_CPUS=4 KIRI_MEMORY_MIB=2048; idle sleep its default (60 s) |

## Doze against Kiri

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | Kiri | tolerance |
|---|---|---|---|---|
| WORSE | 1. processes, VM up, nothing running (count) | 3 processes | 2 processes | ±0.00 |
| WORSE | 2. after 30 s idle | 38.3 ms (worst 39.8, ±0.46, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 32.9 ms (worst 33.6, ±0.50, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | ±1.65 |
| WORSE | 2. after 30 s idle: engine, first connect -> last byte | 12.5 ms (worst 13.1, ±0.21, n=10) | 6.41 ms (worst 6.62, ±0.11, n=10) | ±0.41 |
| WORSE | 3. footprint, postgres idle after the workload | 1,800.9 MB | 1,609.4 MB | ±160.9 |
| WORSE | 3. footprint 0 s after the container was removed | 1,800.9 MB; VM awake | 1,609.4 MB; VM awake | ±160.9 |
| WORSE | 3. footprint 15 s after the container was removed | 1,800.8 MB; VM awake | 1,608.4 MB; VM awake | ±160.8 |
| WORSE | 3. footprint 30 s after the container was removed | 1,800.8 MB; VM awake | 1,608.4 MB; VM awake | ±160.8 |
| WORSE | 3. footprint 60 s after the container was removed | 1,800.7 MB; VM stopping | 1,608.4 MB; VM awake | ±160.8 |
| WORSE | 5. container layer: stat walk of 20,000 files | 50.4 ms (worst 57.6, ±0.25, n=10) | 44.8 ms (worst 420.7, ±0.56, n=10) | ±2.24 |
| WORSE | 5. container layer: read 20,000 files | 54.3 ms (worst 88.1, ±0.35, n=10) | 50.9 ms (worst 902.3, ±0.39, n=10) | ±2.55 |
| WORSE | 9. pull postgres:16, cold image cache | 15,802.9 ms (worst 15,909.6, ±106.7, n=2); from public.ecr.aws: the registry and the network are in this numbe | 13,619.3 ms (worst 14,919.4, ±93.5, n=3); from public.ecr.aws: the registry and the network are in this number | ±681.0 |
| better | 1. footprint, VM stopped | 6.40 MB; daemon 6.4 | 10.0 MB; daemon 10.0 | ±1.00 |
| better | 1. footprint, VM up, nothing running, 60 s settle | 104.6 MB; VM awake at measurement; daemon 6.5, vmm helper 9.1, VM (Virtualization.framework) 89.0 | 128.0 MB; VM awake at measurement; daemon 10.0, VM (Virtualization.framework) 118.0 | ±12.8 |
| better | 1. CPU, idle 60 s (% of one core) | 0.07 % core; VM awake at the end | 0.15 % core; VM awake at the end | ±0.01 |
| better | 1. energy impact (top POWER, idle, summed) | 0.00 top power; macOS top's unitless energy-impact column | 0.10 top power; macOS top's unitless energy-impact column | ±0.01 |
| better | 2. warm: docker run --rm alpine true | 15.8 ms (worst 23.9, ±0.53, n=10) | 47.6 ms (worst 67.6, ±10.2, n=10) | ±20.4 |
| better | 2. warm: docker run --rm alpine true: engine, first connect -> last byte | 5.92 ms (worst 12.9, ±0.28, n=10) | 35.0 ms (worst 54.6, ±9.35, n=10) | ±18.7 |
| better | 2. after 300 s idle | 38.9 ms (worst 43.1, ±0.98, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 438.7 ms (worst 498.9, ±11.0, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, | ±22.0 |
| better | 2. after 300 s idle: engine, first connect -> last byte | 12.3 ms (worst 20.2, ±0.52, n=10) | 411.7 ms (worst 469.1, ±12.2, n=10) | ±24.4 |
| better | 2. cold: VM stopped -> run exits | 217.9 ms (worst 231.2, ±4.67, n=10); the run wakes the VM itself | 290.8 ms (worst 310.5, ±8.76, n=10); the run wakes the VM itself | ±17.5 |
| better | 2. cold: VM stopped -> run exits: engine, first connect -> last byte | 193.4 ms (worst 204.9, ±3.86, n=10) | 265.4 ms (worst 284.7, ±8.41, n=10) | ±16.8 |
| better | 3. footprint before (VM up, nothing running) | 107.5 MB | 129.1 MB | ±12.9 |
| better | 3. footprint 120 s after the container was removed | 6.50 MB; VM asleep | 1,609.4 MB; VM awake | ±160.9 |
| better | 4. requests/s (2000 requests, a connection each, 8 at once) | 9,785.0 req/s (worst 8,948.0, ±115.7, n=10) | 9,139.7 req/s (worst 2,813.0, ±250.0, n=10) | ±500.0 |
| better | 5. bind mount: stat walk of 20,000 files | 922.8 ms (worst 933.1, ±2.98, n=10) | 1,600.3 ms (worst 1,618.0, ±8.87, n=10) | ±80.0 |
| better | 5. bind mount: read 20,000 files | 2,478.8 ms (worst 2,507.7, ±14.9, n=10) | 3,157.4 ms (worst 3,251.0, ±11.5, n=10) | ±157.9 |
| better | 5. bind mount: 1024 MiB sequential write (fsync) | 2,489.3 MiB/s (worst 1,992.9, ±31.0, n=10) | 2,239.4 MiB/s (worst 2,016.3, ±36.3, n=10) | ±112.0 |
| better | 5. bind mount: 1024 MiB sequential read (just written: may be cached) | 4,413.8 MiB/s (worst 4,173.5, ±62.4, n=10) | 4,005.6 MiB/s (worst 3,886.6, ±25.5, n=10) | ±200.3 |
| better | 5. named volume: stat walk of 20,000 files | 47.9 ms (worst 49.8, ±0.49, n=10) | 310.7 ms (worst 349.9, ±26.0, n=10) | ±52.0 |
| better | 5. named volume: read 20,000 files | 51.7 ms (worst 53.0, ±0.76, n=10) | 836.0 ms (worst 900.7, ±39.4, n=10) | ±78.7 |
| better | 5. container layer: 1024 MiB sequential write (fsync) | 7,328.0 MiB/s (worst 5,877.7, ±1,169.0, n=10) | 4,929.2 MiB/s (worst 1,244.1, ±889.0, n=10) | ±2,338.0 |
| better | 5. container layer: 1024 MiB sequential read (just written: may be cached) | 40,559.4 MiB/s (worst 40,144.7, ±338.5, n=10) | 15,200.0 MiB/s (worst 7,103.9, ±2,766.2, n=10) | ±5,532.3 |
| better | 6. ping round trip by name (average of 20) | 0.09 ms (worst 0.10, ±0.00, n=10) | 0.10 ms (worst 0.12, ±0.00, n=10) | ±0.01 |
| better | 6. TCP throughput, 1024 MiB container to container | 8,656.3 MB/s (worst 8,110.5, ±86.7, n=10) | 7,657.5 MB/s (worst 7,375.9, ±106.9, n=10) | ±382.9 |
| better | 7. 200 runs, 8 at once: time per run | 30.7 ms (worst 44.3, ±2.02, n=200) | 344.7 ms (worst 460.7, ±25.4, n=200) | ±50.8 |
| better | 7. runs per second | 253.7 runs/s | 23.5 runs/s | ±2.35 |
| better | 8. S2 battery: steps passed | 28 steps; of 28 | 27 steps; of 28 | ±0.00 |
| better | 8. battery step pull | pass | FAIL |  |
| better | 9. disk used on the Mac (du, allocated), images of the run present | 2,023.9 MB; /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/h2h/work/doze/data | 26,210.6 MB; /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/h2h/work/kiri | ±2,621.1 |
| equal | 1. processes, VM stopped (count) | 1 processes | 1 processes | ±0.00 |
| equal | 2. warm: docker run --rm alpine true: CLI launch -> first connect | 8.94 ms (worst 9.92, ±0.26, n=10) | 10.4 ms (worst 11.7, ±0.72, n=10) | ±1.45 |
| equal | 2. after 30 s idle: CLI launch -> first connect | 23.8 ms (worst 25.1, ±0.37, n=10) | 24.4 ms (worst 25.1, ±0.44, n=10) | ±1.22 |
| equal | 2. after 300 s idle: CLI launch -> first connect | 24.2 ms (worst 24.6, ±0.40, n=10) | 25.0 ms (worst 27.5, ±1.04, n=10) | ±2.08 |
| equal | 2. cold: VM stopped -> run exits: CLI launch -> first connect | 22.7 ms (worst 24.9, ±1.61, n=10) | 23.2 ms (worst 24.3, ±0.96, n=10) | ±3.21 |
| equal | 3. workload time (1,000,000 rows: create, index, query) | 1,575.7 ms (worst 1,662.7, ±30.5, n=10) | 1,618.4 ms (worst 1,785.9, ±18.7, n=10) | ±80.9 |
| equal | 3. footprint, highest while the workload ran | 1,527.8 MB (worst 1,800.9, ±272.6, n=10) | 1,274.8 MB (worst 1,609.4, ±242.0, n=10) | ±545.2 |
| equal | 4. connect to first byte (100 connections) | 0.32 ms (worst 0.58, ±0.02, n=100) | 0.33 ms (worst 0.61, ±0.03, n=100) | ±0.06 |
| equal | 4. 1024 MiB download through the port | 8,436.2 MB/s (worst 7,892.9, ±195.8, n=10) | 8,166.1 MB/s (worst 7,485.4, ±31.2, n=10) | ±408.3 |
| equal | 5. bind mount: write 5,000 small files | 1,204.1 ms (worst 1,233.9, ±7.10, n=10) | 1,164.7 ms (worst 1,198.7, ±6.62, n=10) | ±58.2 |
| equal | 5. named volume: write 5,000 small files | 25.1 ms (worst 26.7, ±0.46, n=10) | 27.8 ms (worst 34.7, ±2.02, n=10) | ±4.04 |
| equal | 5. named volume: 1024 MiB sequential write (fsync) | 4,998.1 MiB/s (worst 4,115.8, ±639.4, n=10) | 5,654.1 MiB/s (worst 2,318.4, ±1,146.3, n=10) | ±2,292.7 |
| equal | 5. named volume: 1024 MiB sequential read (just written: may be cached) | 40,743.2 MiB/s (worst 40,470.1, ±238.5, n=10) | 40,745.1 MiB/s (worst 5,901.1, ±421.2, n=10) | ±2,037.3 |
| equal | 5. container layer: write 5,000 small files | 30.9 ms (worst 31.5, ±0.18, n=10) | 29.5 ms (worst 32.1, ±0.58, n=10) | ±1.48 |
| equal | 5. bind mount: git status, 15,000 files | 202.4 ms (worst 216.9, ±9.96, n=10); the first run refreshes the index (stat data differ from the Mac's) | 208.0 ms (worst 1,529.0, ±2.97, n=10); the first run refreshes the index (stat data differ from the Mac's) | ±19.9 |
| equal | 5. named volume: git status, 15,000 files | 8.59 ms (worst 44.9, ±0.56, n=10); the first run refreshes the index (stat data differ from the Mac's) | 7.65 ms (worst 467.5, ±0.24, n=10); the first run refreshes the index (stat data differ from the Mac's) | ±1.13 |
| equal | 5. container layer: git status, 15,000 files | 8.14 ms (worst 40.8, ±0.11, n=10); the first run refreshes the index (stat data differ from the Mac's) | 8.45 ms (worst 486.6, ±0.36, n=10); the first run refreshes the index (stat data differ from the Mac's) | ±0.72 |
| equal | 7. footprint before | 2,072.9 MB | 1,907.0 MB | ±190.7 |
| equal | 7. failures | 0 runs | 0 runs | ±0.00 |
| equal | 7. footprint right after | 2,075.3 MB | 1,907.0 MB | ±190.7 |
| equal | 7. footprint after 120 s idle | 10.0 MB; VM asleep | 11.0 MB; VM asleep | ±1.10 |
| equal | 7. containers left over | 0 containers | 0 containers | ±0.00 |
| equal | 9. first run of postgres:16 after the pull (postgres --version) | 39.4 ms (worst 41.0, ±1.61, n=2) | 47.5 ms (worst 60.7, ±10.9, n=3) | ±21.7 |
| Doze only | 4. first byte, container asleep (Doze only) | 25.4 ms (worst 28.9, ±0.54, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep (Doze's dev.doze.sleep label) |  |
| Doze only | 4. first byte, container and VM asleep (Doze only) | 192.4 ms (worst 198.7, ±2.57, n=10); phase after each request: running, running, running, running, running, ru | not supported: no per-container sleep |  |

## 1. Idle

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 3.43 / 2.14 | 1.46 / 1.41 |
| section took | 136 s | 136 s |
| processes, VM stopped (count) | 1 processes | 1 processes |
| footprint, VM stopped | 6.40 MB; daemon 6.4 | 10.0 MB; daemon 10.0 |
| VM state at 'stopped' | asleep | asleep |
| processes, VM up, nothing running (count) | 3 processes | 2 processes |
| footprint, VM up, nothing running, 60 s settle | 104.6 MB; VM awake at measurement; daemon 6.5, vmm helper 9.1, VM (Virtualization.framework) 89.0 | 128.0 MB; VM awake at measurement; daemon 10.0, VM (Virtualization.framework) 118.0 |
| CPU, idle 60 s (% of one core) | 0.07 % core; VM awake at the end | 0.15 % core; VM awake at the end |
| energy impact (top POWER, idle, summed) | 0.00 top power; macOS top's unitless energy-impact column | 0.10 top power; macOS top's unitless energy-impact column |
| energy (powermetrics) | not supported: powermetrics needs root (`powermetrics must be invoked as the superuser`) | not supported: powermetrics needs root (`powermetrics must be invoked as the superuser`) |
| background: default Colima (not ours) footprint | 8,380.7 MB; the user's always-on Colima, running throughout | 8,364.7 MB; the user's always-on Colima, running throughout |
| background: default Colima CPU over 10 s (% core) | 0.60 % core | 0.40 % core |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| processes, VM stopped (count) | load 3.29, free 9692 MB, compr. 7.2 GB, swap 8.1 GB (13:13:41) | load 1.31, free 11775 MB, compr. 7.2 GB, swap 8.1 GB (14:31:10) |
| footprint, VM stopped | load 3.29, free 9692 MB, compr. 7.2 GB, swap 8.1 GB (13:13:41) | load 1.31, free 11775 MB, compr. 7.2 GB, swap 8.1 GB (14:31:10) |
| VM state at 'stopped' | - | - |
| processes, VM up, nothing running (count) | load 2.51, free 9316 MB, compr. 7.2 GB, swap 8.1 GB (13:14:42) | load 1.84, free 11715 MB, compr. 7.2 GB, swap 8.1 GB (14:32:10) |
| footprint, VM up, nothing running, 60 s settle | load 2.51, free 9316 MB, compr. 7.2 GB, swap 8.1 GB (13:14:42) | load 1.84, free 11715 MB, compr. 7.2 GB, swap 8.1 GB (14:32:10) |
| CPU, idle 60 s (% of one core) | load 2.26, free 9496 MB, compr. 7.2 GB, swap 8.1 GB (13:15:42) | load 1.57, free 11708 MB, compr. 7.2 GB, swap 8.1 GB (14:33:10) |
| energy impact (top POWER, idle, summed) | load 2.26, free 9496 MB, compr. 7.2 GB, swap 8.1 GB (13:15:42) | load 1.57, free 11709 MB, compr. 7.2 GB, swap 8.1 GB (14:33:10) |
| energy (powermetrics) | - | - |
| background: default Colima (not ours) footprint | load 2.14, free 9606 MB, compr. 7.2 GB, swap 8.1 GB (13:15:52) | load 1.41, free 11686 MB, compr. 7.2 GB, swap 8.1 GB (14:33:20) |
| background: default Colima CPU over 10 s (% core) | load 2.14, free 9606 MB, compr. 7.2 GB, swap 8.1 GB (13:15:52) | load 1.41, free 11686 MB, compr. 7.2 GB, swap 8.1 GB (14:33:20) |

</details>

## 2. Start

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 2.03 / 1.66 | 1.99 / 2.57 |
| section took | 3327 s | 3330 s |
| warm: docker run --rm alpine true | 15.8 ms (worst 23.9, ±0.53, n=10) | 47.6 ms (worst 67.6, ±10.2, n=10) |
| warm: docker run --rm alpine true: CLI launch -> first connect | 8.94 ms (worst 9.92, ±0.26, n=10) | 10.4 ms (worst 11.7, ±0.72, n=10) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | 5.92 ms (worst 12.9, ±0.28, n=10) | 35.0 ms (worst 54.6, ±9.35, n=10) |
| after 30 s idle | 38.3 ms (worst 39.8, ±0.46, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 32.9 ms (worst 33.6, ±0.50, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw |
| after 30 s idle: CLI launch -> first connect | 23.8 ms (worst 25.1, ±0.37, n=10) | 24.4 ms (worst 25.1, ±0.44, n=10) |
| after 30 s idle: engine, first connect -> last byte | 12.5 ms (worst 13.1, ±0.21, n=10) | 6.41 ms (worst 6.62, ±0.11, n=10) |
| after 300 s idle | 38.9 ms (worst 43.1, ±0.98, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 438.7 ms (worst 498.9, ±11.0, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw |
| after 300 s idle: CLI launch -> first connect | 24.2 ms (worst 24.6, ±0.40, n=10) | 25.0 ms (worst 27.5, ±1.04, n=10) |
| after 300 s idle: engine, first connect -> last byte | 12.3 ms (worst 20.2, ±0.52, n=10) | 411.7 ms (worst 469.1, ±12.2, n=10) |
| cold: VM stopped -> run exits | 217.9 ms (worst 231.2, ±4.67, n=10); the run wakes the VM itself | 290.8 ms (worst 310.5, ±8.76, n=10); the run wakes the VM itself |
| cold: VM stopped -> run exits: CLI launch -> first connect | 22.7 ms (worst 24.9, ±1.61, n=10) | 23.2 ms (worst 24.3, ±0.96, n=10) |
| cold: VM stopped -> run exits: engine, first connect -> last byte | 193.4 ms (worst 204.9, ±3.86, n=10) | 265.4 ms (worst 284.7, ±8.41, n=10) |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| warm: docker run --rm alpine true | load 2.03, free 9512 MB, compr. 7.2 GB, swap 8.1 GB (13:16:29) | load 2.23, free 11614 MB, compr. 7.2 GB, swap 8.1 GB (14:33:57) |
| warm: docker run --rm alpine true: CLI launch -> first connect | load 2.03, free 9493 MB, compr. 7.2 GB, swap 8.1 GB (13:16:29) | load 2.23, free 11604 MB, compr. 7.2 GB, swap 8.1 GB (14:33:57) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | load 2.03, free 9493 MB, compr. 7.2 GB, swap 8.1 GB (13:16:29) | load 2.23, free 11604 MB, compr. 7.2 GB, swap 8.1 GB (14:33:57) |
| after 30 s idle | load 2.03, free 9493 MB, compr. 7.2 GB, swap 8.1 GB (13:16:29) | load 2.23, free 11604 MB, compr. 7.2 GB, swap 8.1 GB (14:33:57) |
| after 30 s idle: CLI launch -> first connect | load 2.39, free 9051 MB, compr. 7.2 GB, swap 8.1 GB (13:21:30) | load 2.06, free 11341 MB, compr. 7.1 GB, swap 8.1 GB (14:38:58) |
| after 30 s idle: engine, first connect -> last byte | load 2.39, free 9051 MB, compr. 7.2 GB, swap 8.1 GB (13:21:30) | load 2.06, free 11341 MB, compr. 7.1 GB, swap 8.1 GB (14:38:58) |
| after 300 s idle | load 2.39, free 9051 MB, compr. 7.2 GB, swap 8.1 GB (13:21:30) | load 2.06, free 11341 MB, compr. 7.1 GB, swap 8.1 GB (14:38:58) |
| after 300 s idle: CLI launch -> first connect | load 1.62, free 7706 MB, compr. 7.0 GB, swap 8.1 GB (14:11:31) | load 2.46, free 9375 MB, compr. 6.8 GB, swap 8.1 GB (15:29:03) |
| after 300 s idle: engine, first connect -> last byte | load 1.62, free 7706 MB, compr. 7.0 GB, swap 8.1 GB (14:11:31) | load 2.46, free 9375 MB, compr. 6.8 GB, swap 8.1 GB (15:29:03) |
| cold: VM stopped -> run exits | load 1.62, free 7706 MB, compr. 7.0 GB, swap 8.1 GB (14:11:31) | load 2.46, free 9374 MB, compr. 6.8 GB, swap 8.1 GB (15:29:03) |
| cold: VM stopped -> run exits: CLI launch -> first connect | load 1.66, free 8005 MB, compr. 7.0 GB, swap 8.1 GB (14:11:55) | load 2.57, free 9283 MB, compr. 6.8 GB, swap 8.1 GB (15:29:27) |
| cold: VM stopped -> run exits: engine, first connect -> last byte | load 1.66, free 8005 MB, compr. 7.0 GB, swap 8.1 GB (14:11:55) | load 2.57, free 9283 MB, compr. 6.8 GB, swap 8.1 GB (15:29:27) |

</details>

## 3. Memory over a workload

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 4.59 / 1.82 | 2.25 / 1.93 |
| section took | 138 s | 138 s |
| footprint before (VM up, nothing running) | 107.5 MB | 129.1 MB |
| workload time (1,000,000 rows: create, index, query) | 1,575.7 ms (worst 1,662.7, ±30.5, n=10) | 1,618.4 ms (worst 1,785.9, ±18.7, n=10) |
| footprint, highest while the workload ran | 1,527.8 MB (worst 1,800.9, ±272.6, n=10) | 1,274.8 MB (worst 1,609.4, ±242.0, n=10) |
| footprint, postgres idle after the workload | 1,800.9 MB | 1,609.4 MB |
| footprint 0 s after the container was removed | 1,800.9 MB; VM awake | 1,609.4 MB; VM awake |
| footprint 15 s after the container was removed | 1,800.8 MB; VM awake | 1,608.4 MB; VM awake |
| footprint 30 s after the container was removed | 1,800.8 MB; VM awake | 1,608.4 MB; VM awake |
| footprint 60 s after the container was removed | 1,800.7 MB; VM stopping | 1,608.4 MB; VM awake |
| footprint 120 s after the container was removed | 6.50 MB; VM asleep | 1,609.4 MB; VM awake |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| footprint before (VM up, nothing running) | load 4.31, free 7969 MB, compr. 7.0 GB, swap 8.1 GB (14:12:32) | load 2.07, free 9313 MB, compr. 6.8 GB, swap 8.1 GB (15:30:04) |
| workload time (1,000,000 rows: create, index, query) | load 4.1, free 4153 MB, compr. 7.0 GB, swap 8.1 GB (14:12:50) | load 1.91, free 5525 MB, compr. 6.8 GB, swap 8.1 GB (15:30:22) |
| footprint, highest while the workload ran | load 4.1, free 4153 MB, compr. 7.0 GB, swap 8.1 GB (14:12:50) | load 1.91, free 5525 MB, compr. 6.8 GB, swap 8.1 GB (15:30:22) |
| footprint, postgres idle after the workload | load 4.1, free 4153 MB, compr. 7.0 GB, swap 8.1 GB (14:12:50) | load 1.91, free 5525 MB, compr. 6.8 GB, swap 8.1 GB (15:30:22) |
| footprint 0 s after the container was removed | load 4.1, free 4136 MB, compr. 7.0 GB, swap 8.1 GB (14:12:50) | load 1.91, free 5540 MB, compr. 6.8 GB, swap 8.1 GB (15:30:22) |
| footprint 15 s after the container was removed | load 3.4, free 5997 MB, compr. 7.0 GB, swap 8.1 GB (14:13:05) | load 1.93, free 5545 MB, compr. 6.8 GB, swap 8.1 GB (15:30:37) |
| footprint 30 s after the container was removed | load 2.87, free 6202 MB, compr. 7.0 GB, swap 8.1 GB (14:13:20) | load 1.81, free 5538 MB, compr. 6.8 GB, swap 8.1 GB (15:30:52) |
| footprint 60 s after the container was removed | load 2.68, free 6136 MB, compr. 7.0 GB, swap 8.1 GB (14:13:50) | load 1.86, free 5396 MB, compr. 6.8 GB, swap 8.1 GB (15:31:22) |
| footprint 120 s after the container was removed | load 1.82, free 7850 MB, compr. 7.0 GB, swap 8.1 GB (14:14:50) | load 1.93, free 5475 MB, compr. 6.8 GB, swap 8.1 GB (15:32:22) |

</details>

Memory after the soak: see section 7 (footprint right after, and after the idle that follows).

## 4. Published ports

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 1.84 / 2.39 | 1.86 / 2.44 |
| section took | 240 s | 5 s |
| connect to first byte (100 connections) | 0.32 ms (worst 0.58, ±0.02, n=100) | 0.33 ms (worst 0.61, ±0.03, n=100) |
| requests/s (2000 requests, a connection each, 8 at once) | 9,785.0 req/s (worst 8,948.0, ±115.7, n=10) | 9,139.7 req/s (worst 2,813.0, ±250.0, n=10) |
| 1024 MiB download through the port | 8,436.2 MB/s (worst 7,892.9, ±195.8, n=10) | 8,166.1 MB/s (worst 7,485.4, ±31.2, n=10) |
| first byte, container asleep (Doze only) | 25.4 ms (worst 28.9, ±0.54, n=10); phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep (Doze's dev.doze.sleep label) |
| first byte, container and VM asleep (Doze only) | 192.4 ms (worst 198.7, ±2.57, n=10); phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| connect to first byte (100 connections) | load 1.84, free 5780 MB, compr. 7.0 GB, swap 8.1 GB (14:15:27) | load 1.87, free 4399 MB, compr. 6.8 GB, swap 8.1 GB (15:32:59) |
| requests/s (2000 requests, a connection each, 8 at once) | load 1.84, free 5778 MB, compr. 7.0 GB, swap 8.1 GB (14:15:27) | load 1.87, free 4395 MB, compr. 6.8 GB, swap 8.1 GB (15:32:59) |
| 1024 MiB download through the port | load 2.98, free 5384 MB, compr. 7.0 GB, swap 8.1 GB (14:15:29) | load 2.44, free 4177 MB, compr. 6.8 GB, swap 8.1 GB (15:33:02) |
| first byte, container asleep (Doze only) | load 2.98, free 5394 MB, compr. 7.0 GB, swap 8.1 GB (14:15:31) | - |
| first byte, container and VM asleep (Doze only) | load 2.45, free 6398 MB, compr. 7.0 GB, swap 8.1 GB (14:17:11) | - |

</details>

## 5. Files

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 1.97 / 1.77 | 2.32 / 2.02 |
| section took | 214 s | 266 s |
| copy 20,000 files bind -> volume (once) | 3,909.2 ms | 5,126.5 ms |
| bind mount: stat walk of 20,000 files | 922.8 ms (worst 933.1, ±2.98, n=10) | 1,600.3 ms (worst 1,618.0, ±8.87, n=10) |
| bind mount: read 20,000 files | 2,478.8 ms (worst 2,507.7, ±14.9, n=10) | 3,157.4 ms (worst 3,251.0, ±11.5, n=10) |
| bind mount: write 5,000 small files | 1,204.1 ms (worst 1,233.9, ±7.10, n=10) | 1,164.7 ms (worst 1,198.7, ±6.62, n=10) |
| bind mount: 1024 MiB sequential write (fsync) | 2,489.3 MiB/s (worst 1,992.9, ±31.0, n=10) | 2,239.4 MiB/s (worst 2,016.3, ±36.3, n=10) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | 4,413.8 MiB/s (worst 4,173.5, ±62.4, n=10) | 4,005.6 MiB/s (worst 3,886.6, ±25.5, n=10) |
| named volume: stat walk of 20,000 files | 47.9 ms (worst 49.8, ±0.49, n=10) | 310.7 ms (worst 349.9, ±26.0, n=10) |
| named volume: read 20,000 files | 51.7 ms (worst 53.0, ±0.76, n=10) | 836.0 ms (worst 900.7, ±39.4, n=10) |
| named volume: write 5,000 small files | 25.1 ms (worst 26.7, ±0.46, n=10) | 27.8 ms (worst 34.7, ±2.02, n=10) |
| named volume: 1024 MiB sequential write (fsync) | 4,998.1 MiB/s (worst 4,115.8, ±639.4, n=10) | 5,654.1 MiB/s (worst 2,318.4, ±1,146.3, n=10) |
| named volume: 1024 MiB sequential read (just written: may be cached) | 40,743.2 MiB/s (worst 40,470.1, ±238.5, n=10) | 40,745.1 MiB/s (worst 5,901.1, ±421.2, n=10) |
| container layer: stat walk of 20,000 files | 50.4 ms (worst 57.6, ±0.25, n=10) | 44.8 ms (worst 420.7, ±0.56, n=10) |
| container layer: read 20,000 files | 54.3 ms (worst 88.1, ±0.35, n=10) | 50.9 ms (worst 902.3, ±0.39, n=10) |
| container layer: write 5,000 small files | 30.9 ms (worst 31.5, ±0.18, n=10) | 29.5 ms (worst 32.1, ±0.58, n=10) |
| container layer: 1024 MiB sequential write (fsync) | 7,328.0 MiB/s (worst 5,877.7, ±1,169.0, n=10) | 4,929.2 MiB/s (worst 1,244.1, ±889.0, n=10) |
| container layer: 1024 MiB sequential read (just written: may be cached) | 40,559.4 MiB/s (worst 40,144.7, ±338.5, n=10) | 15,200.0 MiB/s (worst 7,103.9, ±2,766.2, n=10) |
| bind mount: git status, 15,000 files | 202.4 ms (worst 216.9, ±9.96, n=10); the first run refreshes the index (stat data differ from the Mac's) | 208.0 ms (worst 1,529.0, ±2.97, n=10); the first run refreshes the index (stat data differ from the Mac's) |
| named volume: git status, 15,000 files | 8.59 ms (worst 44.9, ±0.56, n=10); the first run refreshes the index (stat data differ from the Mac's) | 7.65 ms (worst 467.5, ±0.24, n=10); the first run refreshes the index (stat data differ from the Mac's) |
| container layer: git status, 15,000 files | 8.14 ms (worst 40.8, ±0.11, n=10); the first run refreshes the index (stat data differ from the Mac's) | 8.45 ms (worst 486.6, ±0.36, n=10); the first run refreshes the index (stat data differ from the Mac's) |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| copy 20,000 files bind -> volume (once) | load 1.74, free 7143 MB, compr. 7.0 GB, swap 8.1 GB (14:20:07) | load 2.2, free 3534 MB, compr. 6.8 GB, swap 8.1 GB (15:33:45) |
| bind mount: stat walk of 20,000 files | load 1.7, free 6194 MB, compr. 7.0 GB, swap 8.1 GB (14:20:40) | load 2.13, free 3375 MB, compr. 6.8 GB, swap 8.1 GB (15:34:34) |
| bind mount: read 20,000 files | load 1.7, free 6194 MB, compr. 7.0 GB, swap 8.1 GB (14:20:40) | load 2.13, free 3375 MB, compr. 6.8 GB, swap 8.1 GB (15:34:34) |
| bind mount: write 5,000 small files | load 1.7, free 6194 MB, compr. 7.0 GB, swap 8.1 GB (14:20:40) | load 2.13, free 3375 MB, compr. 6.8 GB, swap 8.1 GB (15:34:34) |
| bind mount: 1024 MiB sequential write (fsync) | load 7.9, free 143 MB, compr. 7.0 GB, swap 8.1 GB (14:21:05) | load 8.24, free 142 MB, compr. 7.1 GB, swap 8.1 GB (15:34:59) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | load 7.9, free 143 MB, compr. 7.0 GB, swap 8.1 GB (14:21:05) | load 8.24, free 142 MB, compr. 7.1 GB, swap 8.1 GB (15:34:59) |
| named volume: stat walk of 20,000 files | load 7.74, free 133 MB, compr. 7.0 GB, swap 8.1 GB (14:21:06) | load 7.43, free 227 MB, compr. 7.0 GB, swap 8.1 GB (15:35:09) |
| named volume: read 20,000 files | load 7.74, free 133 MB, compr. 7.0 GB, swap 8.1 GB (14:21:06) | load 7.43, free 227 MB, compr. 7.0 GB, swap 8.1 GB (15:35:09) |
| named volume: write 5,000 small files | load 2.02, free 545 MB, compr. 7.0 GB, swap 8.1 GB (14:23:16) | load 2.46, free 178 MB, compr. 7.1 GB, swap 8.1 GB (15:37:39) |
| named volume: 1024 MiB sequential write (fsync) | load 2.02, free 157 MB, compr. 7.2 GB, swap 8.1 GB (14:23:20) | load 2.42, free 150 MB, compr. 7.1 GB, swap 8.1 GB (15:37:43) |
| named volume: 1024 MiB sequential read (just written: may be cached) | load 2.02, free 157 MB, compr. 7.2 GB, swap 8.1 GB (14:23:20) | load 2.42, free 150 MB, compr. 7.1 GB, swap 8.1 GB (15:37:43) |
| container layer: stat walk of 20,000 files | load 2.1, free 170 MB, compr. 7.2 GB, swap 8.1 GB (14:23:21) | load 2.42, free 177 MB, compr. 7.1 GB, swap 8.1 GB (15:37:46) |
| container layer: read 20,000 files | load 2.1, free 170 MB, compr. 7.2 GB, swap 8.1 GB (14:23:21) | load 2.42, free 177 MB, compr. 7.1 GB, swap 8.1 GB (15:37:46) |
| container layer: write 5,000 small files | load 2.1, free 170 MB, compr. 7.2 GB, swap 8.1 GB (14:23:21) | load 2.42, free 177 MB, compr. 7.1 GB, swap 8.1 GB (15:37:46) |
| container layer: 1024 MiB sequential write (fsync) | load 2.1, free 174 MB, compr. 7.2 GB, swap 8.1 GB (14:23:24) | load 2.31, free 151 MB, compr. 7.1 GB, swap 8.1 GB (15:37:51) |
| container layer: 1024 MiB sequential read (just written: may be cached) | load 2.1, free 174 MB, compr. 7.2 GB, swap 8.1 GB (14:23:24) | load 2.31, free 151 MB, compr. 7.1 GB, swap 8.1 GB (15:37:51) |
| bind mount: git status, 15,000 files | load 1.93, free 10179 MB, compr. 7.2 GB, swap 8.1 GB (14:23:33) | load 2.11, free 200 MB, compr. 7.1 GB, swap 8.1 GB (15:38:01) |
| named volume: git status, 15,000 files | load 1.93, free 10238 MB, compr. 7.2 GB, swap 8.1 GB (14:23:35) | load 2.02, free 171 MB, compr. 7.1 GB, swap 8.1 GB (15:38:05) |
| container layer: git status, 15,000 files | load 1.93, free 10252 MB, compr. 7.2 GB, swap 8.1 GB (14:23:36) | load 2.02, free 213 MB, compr. 7.1 GB, swap 8.1 GB (15:38:05) |

</details>

## 6. Network between containers

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 2.09 / 1.93 | 1.63 / 1.65 |
| section took | 44 s | 43 s |
| ping round trip by name (average of 20) | 0.09 ms (worst 0.10, ±0.00, n=10) | 0.10 ms (worst 0.12, ±0.00, n=10) |
| TCP throughput, 1024 MiB container to container | 8,656.3 MB/s (worst 8,110.5, ±86.7, n=10) | 7,657.5 MB/s (worst 7,375.9, ±106.9, n=10) |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| ping round trip by name (average of 20) | load 2.0, free 10043 MB, compr. 7.2 GB, swap 8.1 GB (14:24:15) | load 1.58, free 385 MB, compr. 7.0 GB, swap 8.1 GB (15:38:44) |
| TCP throughput, 1024 MiB container to container | load 1.93, free 10101 MB, compr. 7.2 GB, swap 8.1 GB (14:24:55) | load 1.65, free 399 MB, compr. 7.0 GB, swap 8.1 GB (15:39:24) |

</details>

## 7. Soak

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 1.93 / 1.49 | 1.29 / 2.0 |
| section took | 121 s | 129 s |
| footprint before | 2,072.9 MB | 1,907.0 MB |
| 200 runs, 8 at once: time per run | 30.7 ms (worst 44.3, ±2.02, n=200) | 344.7 ms (worst 460.7, ±25.4, n=200) |
| failures | 0 runs | 0 runs |
| runs per second | 253.7 runs/s | 23.5 runs/s |
| footprint right after | 2,075.3 MB | 1,907.0 MB |
| footprint after 120 s idle | 10.0 MB; VM asleep | 11.0 MB; VM asleep |
| containers left over | 0 containers | 0 containers |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| footprint before | load 1.86, free 10210 MB, compr. 7.2 GB, swap 8.1 GB (14:25:33) | load 1.29, free 568 MB, compr. 7.0 GB, swap 8.1 GB (15:40:02) |
| 200 runs, 8 at once: time per run | load 1.86, free 10059 MB, compr. 7.2 GB, swap 8.1 GB (14:25:33) | load 1.41, free 508 MB, compr. 7.0 GB, swap 8.1 GB (15:40:11) |
| failures | load 1.86, free 10059 MB, compr. 7.2 GB, swap 8.1 GB (14:25:33) | load 1.41, free 508 MB, compr. 7.0 GB, swap 8.1 GB (15:40:11) |
| runs per second | load 1.86, free 10059 MB, compr. 7.2 GB, swap 8.1 GB (14:25:33) | load 1.41, free 508 MB, compr. 7.0 GB, swap 8.1 GB (15:40:11) |
| footprint right after | load 1.86, free 10059 MB, compr. 7.2 GB, swap 8.1 GB (14:25:34) | load 1.41, free 508 MB, compr. 7.0 GB, swap 8.1 GB (15:40:11) |
| footprint after 120 s idle | load 1.49, free 13163 MB, compr. 7.2 GB, swap 8.1 GB (14:27:34) | load 2.0, free 2333 MB, compr. 7.0 GB, swap 8.1 GB (15:42:11) |
| containers left over | load 1.49, free 13163 MB, compr. 7.2 GB, swap 8.1 GB (14:27:34) | load 2.0, free 2333 MB, compr. 7.0 GB, swap 8.1 GB (15:42:11) |

</details>

## 8. Correctness

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 1.74 / 1.54 | 2.28 / 1.52 |
| section took | 54 s | 53 s |
| S2 battery: steps passed | 28 steps; of 28 | 27 steps; of 28 |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| S2 battery: steps passed | load 1.55, free 11566 MB, compr. 7.2 GB, swap 8.1 GB (14:28:57) | load 1.45, free 877 MB, compr. 7.0 GB, swap 8.1 GB (15:43:33) |

</details>

### The S2 battery, per step

| step | doze | kiri |
|---|---|---|
| basics | pass | pass |
| pull | pass | FAIL:  / docker pull public.ecr.aws/docker/library/redis:7-alpine -> rc 1: ) |
| run-detached-everything | pass | pass |
| run-tty | pass | pass |
| run-stdin | pass | pass |
| run-pty-interactive | pass | pass |
| run-hardened | pass | pass |
| run-privileged | pass | pass |
| networks | pass | pass |
| exec | pass | pass |
| logs | pass | pass |
| attach | pass | pass |
| inspect-and-stats | pass | pass |
| lifecycle | pass | pass |
| cp | pass | pass |
| image-ops | pass | pass |
| image-ops-tag-history | pass | pass |
| volumes | pass | pass |
| events | pass | pass |
| build-legacy | pass | pass |
| build-buildkit-docker-driver | pass | pass |
| build-output-local | pass | pass |
| buildx-container-driver | pass | pass |
| registry-push | pass | pass |
| compose-up | pass | pass |
| compose-run-profile | pass | pass |
| compose-down | pass | pass |
| testcontainers | pass | pass |

### Differential: 20 docker CLI commands, against Colima's Moby

(Colima has not run: no reference yet.)

## 9. Images and disk

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 1.3 / 1.58 | 1.54 / 2.15 |
| section took | 44 s | 347 s |
| pull postgres:16, cold image cache | 15,802.9 ms (worst 15,909.6, ±106.7, n=2); from public.ecr.aws: the registry and the network are in this number | 13,619.3 ms (worst 14,919.4, ±93.5, n=3); from public.ecr.aws: the registry and the network are in this number |
| first run of postgres:16 after the pull (postgres --version) | 39.4 ms (worst 41.0, ±1.61, n=2) | 47.5 ms (worst 60.7, ±10.9, n=3) |
| disk used on the Mac (du, allocated), images of the run present | 2,023.9 MB; /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/h2h/work/doze/data | 26,210.6 MB; /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/h2h/work/kiri |
| install size on the Mac | 16.5 MB | 167.6 MB |
| docker system df | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          12        1         2.006GB   1.651GB (82%) / Containers      1         1         0B | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          10        1         1.779GB   1.272GB (71%) / Containers      2         0         12 |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| pull postgres:16, cold image cache | load 1.58, free 10974 MB, compr. 7.2 GB, swap 8.1 GB (14:30:24) | load 1.44, free 650 MB, compr. 7.0 GB, swap 8.1 GB (15:44:59) |
| first run of postgres:16 after the pull (postgres --version) | load 1.58, free 10974 MB, compr. 7.2 GB, swap 8.1 GB (14:30:24) | load 1.44, free 650 MB, compr. 7.0 GB, swap 8.1 GB (15:44:59) |
| disk used on the Mac (du, allocated), images of the run present | load 1.58, free 10989 MB, compr. 7.2 GB, swap 8.1 GB (14:30:24) | load 2.15, free 532 MB, compr. 6.9 GB, swap 8.1 GB (15:50:03) |
| install size on the Mac | load 1.58, free 10989 MB, compr. 7.2 GB, swap 8.1 GB (14:30:24) | load 2.15, free 528 MB, compr. 6.9 GB, swap 8.1 GB (15:50:03) |
| docker system df | - | - |

</details>

## VM starts and stops caused by this run

Starting and stopping VMs reconfigures the Mac's network. 'requested' = the harness asked; 'observed' = the product's VM process appeared or went (includes a product's own idle sleep and a wake by `docker run`). Times in `vm_events.json`.

| product | requested | observed VM starts | observed VM stops |
|---|---|---|---|
| doze | VM stop 21, VM wake 3, engine+VM start 1, engine+VM stop 2 | 10 | 10 |
| kiri | VM stop 11, VM wake 2, engine+VM start 1, engine+VM stop 1 | 8 | 8 |

First event 2026-12-01 13:12:37, last 2026-12-01 15:50:08.
