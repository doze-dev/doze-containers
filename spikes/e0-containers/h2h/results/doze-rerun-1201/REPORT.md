# Head-to-head: final

Every section ran with the machine idle (load below the threshold at its start and end, nothing else above 20% of a core) and names resolving. Left out of the 20% check by --allow-busy: WindowServer, fseventsd.

Machine: Apple M5 Max, 18 cores, 36 GB, macOS 27.0; Docker version 29.7.1, build e9452d6e78; Compose 5.4.0.

Each cell: median (worst, ± median absolute deviation, n runs). Memory is macOS `footprint` of every process of the product. Podman's start and soak rows use the `podman` CLI; every other row uses the docker CLI on each product's Docker API socket. Start rows through the timestamping proxy (`../idle/tsproxy.py`, about 1-2 ms) are split into the docker CLI's own launch (launch to its first connection: the Mac's cost, the same for every product) and the engine's part (first connection to the last byte back). Every row records the Mac's load and memory (free, compressor, swap) beside it: on a Mac short of memory that dominates after-idle timings.

## Products

| | doze |
|---|---|
| version | older than their sources: none; assets dated: {'doze-vmm': '12-01 07:43', 'Image': '12-01 07:43', 'initramfs.cpio': '12-01 10:44'}; git: 5e07bb998; working tree has uncommitted changes in the engine crates: False; daemon built: 2026-12-01 10:48; assets sha256/16: {'doze-vmm': '78892b43666e2eed', 'Image': 'f1574419e6f436b9', 'initramfs.cpio': '37b8320edad36b35'}; guest: 4 CPUs, 2048 MiB (--cpus 4 - |

## Doze against Kiri

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | Kiri | tolerance |
|---|---|---|---|---|


## 1. Idle

| | doze |
|---|---|
| load at start / end (1 min) | 2.17 / 1.53 |
| section took | 136 s |
| processes, VM stopped (count) | 1 processes |
| footprint, VM stopped | 5.80 MB; daemon 5.8 |
| VM state at 'stopped' | asleep |
| processes, VM up, nothing running (count) | 3 processes |
| footprint, VM up, nothing running, 60 s settle | 104.1 MB; VM awake at measurement; daemon 5.9, vmm helper 9.2, VM (Virtualization.framework) 89.0 |
| CPU, idle 60 s (% of one core) | 0.08 % core; VM awake at the end |
| energy impact (top POWER, idle, summed) | 0.00 top power; macOS top's unitless energy-impact column |
| energy (powermetrics) | not supported: powermetrics needs root (`powermetrics must be invoked as the superuser`) |
| background: default Colima (not ours) footprint | 8,371.7 MB; the user's always-on Colima, running throughout |
| background: default Colima CPU over 10 s (% core) | 0.60 % core |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| processes, VM stopped (count) | load 2.08, free 1500 MB, compr. 6.3 GB, swap 8.2 GB (10:49:06) |
| footprint, VM stopped | load 2.08, free 1500 MB, compr. 6.3 GB, swap 8.2 GB (10:49:06) |
| VM state at 'stopped' | - |
| processes, VM up, nothing running (count) | load 2.1, free 1605 MB, compr. 6.3 GB, swap 8.2 GB (10:50:06) |
| footprint, VM up, nothing running, 60 s settle | load 2.1, free 1605 MB, compr. 6.3 GB, swap 8.2 GB (10:50:06) |
| CPU, idle 60 s (% of one core) | load 1.63, free 1556 MB, compr. 6.3 GB, swap 8.2 GB (10:51:07) |
| energy impact (top POWER, idle, summed) | load 1.63, free 1556 MB, compr. 6.3 GB, swap 8.2 GB (10:51:07) |
| energy (powermetrics) | - |
| background: default Colima (not ours) footprint | load 1.53, free 1541 MB, compr. 6.3 GB, swap 8.2 GB (10:51:17) |
| background: default Colima CPU over 10 s (% core) | load 1.53, free 1541 MB, compr. 6.3 GB, swap 8.2 GB (10:51:17) |

</details>

## 2. Start

| | doze |
|---|---|
| load at start / end (1 min) | 1.33 / 1.59 |
| section took | 3337 s |
| warm: docker run --rm alpine true | 15.7 ms (worst 22.4, ±0.44, n=10) |
| warm: docker run --rm alpine true: CLI launch -> first connect | 8.73 ms (worst 9.35, ±0.10, n=10) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | 5.77 ms (worst 12.8, ±0.30, n=10) |
| after 30 s idle | 37.1 ms (worst 49.0, ±1.78, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw |
| after 30 s idle: CLI launch -> first connect | 23.5 ms (worst 37.5, ±1.44, n=10) |
| after 30 s idle: engine, first connect -> last byte | 11.9 ms (worst 13.5, ±0.16, n=10) |
| after 300 s idle | 39.3 ms (worst 74.8, ±1.71, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw |
| after 300 s idle: CLI launch -> first connect | 25.3 ms (worst 64.7, ±1.73, n=10) |
| after 300 s idle: engine, first connect -> last byte | 11.2 ms (worst 12.4, ±1.17, n=10) |
| cold: VM stopped -> run exits | 230.3 ms (worst 240.5, ±3.05, n=10); the run wakes the VM itself |
| cold: VM stopped -> run exits: CLI launch -> first connect | 24.5 ms (worst 28.8, ±1.95, n=10) |
| cold: VM stopped -> run exits: engine, first connect -> last byte | 203.9 ms (worst 210.4, ±1.75, n=10) |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| warm: docker run --rm alpine true | load 1.33, free 1644 MB, compr. 6.3 GB, swap 8.2 GB (10:51:53) |
| warm: docker run --rm alpine true: CLI launch -> first connect | load 1.33, free 1618 MB, compr. 6.3 GB, swap 8.2 GB (10:51:54) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | load 1.33, free 1618 MB, compr. 6.3 GB, swap 8.2 GB (10:51:54) |
| after 30 s idle | load 1.33, free 1618 MB, compr. 6.3 GB, swap 8.2 GB (10:51:54) |
| after 30 s idle: CLI launch -> first connect | load 1.5, free 659 MB, compr. 6.3 GB, swap 8.1 GB (10:56:54) |
| after 30 s idle: engine, first connect -> last byte | load 1.5, free 659 MB, compr. 6.3 GB, swap 8.1 GB (10:56:54) |
| after 300 s idle | load 1.5, free 659 MB, compr. 6.3 GB, swap 8.1 GB (10:56:54) |
| after 300 s idle: CLI launch -> first connect | load 2.02, free 763 MB, compr. 6.2 GB, swap 8.1 GB (11:47:05) |
| after 300 s idle: engine, first connect -> last byte | load 2.02, free 763 MB, compr. 6.2 GB, swap 8.1 GB (11:47:05) |
| cold: VM stopped -> run exits | load 2.02, free 763 MB, compr. 6.2 GB, swap 8.1 GB (11:47:05) |
| cold: VM stopped -> run exits: CLI launch -> first connect | load 1.59, free 595 MB, compr. 6.2 GB, swap 8.1 GB (11:47:30) |
| cold: VM stopped -> run exits: engine, first connect -> last byte | load 1.59, free 595 MB, compr. 6.2 GB, swap 8.1 GB (11:47:30) |

</details>

## 3. Memory over a workload

| | doze |
|---|---|
| load at start / end (1 min) | 1.36 / 1.55 |
| section took | 139 s |
| footprint before (VM up, nothing running) | 107.5 MB |
| workload time (1,000,000 rows: create, index, query) | 1,633.4 ms (worst 1,719.4, ±59.2, n=10) |
| footprint, highest while the workload ran | 1,524.7 MB (worst 1,766.7, ±228.5, n=10) |
| footprint, postgres idle after the workload | 1,766.7 MB |
| footprint 0 s after the container was removed | 1,766.7 MB; VM awake |
| footprint 15 s after the container was removed | 1,766.7 MB; VM awake |
| footprint 30 s after the container was removed | 1,765.4 MB; VM awake |
| footprint 60 s after the container was removed | 1,766.4 MB; VM awake |
| footprint 120 s after the container was removed | 1,766.4 MB; VM awake |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| footprint before (VM up, nothing running) | load 1.49, free 643 MB, compr. 6.2 GB, swap 8.1 GB (11:48:07) |
| workload time (1,000,000 rows: create, index, query) | load 1.38, free 184 MB, compr. 6.4 GB, swap 8.1 GB (11:48:25) |
| footprint, highest while the workload ran | load 1.38, free 184 MB, compr. 6.4 GB, swap 8.1 GB (11:48:25) |
| footprint, postgres idle after the workload | load 1.38, free 184 MB, compr. 6.4 GB, swap 8.1 GB (11:48:25) |
| footprint 0 s after the container was removed | load 1.38, free 161 MB, compr. 6.4 GB, swap 8.1 GB (11:48:26) |
| footprint 15 s after the container was removed | load 1.67, free 223 MB, compr. 6.4 GB, swap 8.1 GB (11:48:41) |
| footprint 30 s after the container was removed | load 1.87, free 349 MB, compr. 6.4 GB, swap 8.1 GB (11:48:56) |
| footprint 60 s after the container was removed | load 1.71, free 520 MB, compr. 6.4 GB, swap 8.1 GB (11:49:26) |
| footprint 120 s after the container was removed | load 1.55, free 313 MB, compr. 6.4 GB, swap 8.1 GB (11:50:26) |

</details>

Memory after the soak: see section 7 (footprint right after, and after the idle that follows).

## 4. Published ports

| | doze |
|---|---|
| load at start / end (1 min) | 1.64 / 1.86 |
| section took | 210 s |
| connect to first byte (100 connections) | 0.32 ms (worst 0.48, ±0.02, n=100) |
| requests/s (2000 requests, a connection each, 8 at once) | 9,702.5 req/s (worst 9,077.6, ±191.3, n=10) |
| 1024 MiB download through the port | 8,793.6 MB/s (worst 7,799.0, ±80.4, n=10) |
| first byte, container asleep (Doze only) | 26.5 ms (worst 31.0, ±1.58, n=10); phase after each request: running, running, running, running, running, running, running, r |
| first byte, container and VM asleep (Doze only) | 201.2 ms (worst 203.8, ±1.30, n=10); phase after each request: running, running, running, running, running, running, running, r |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| connect to first byte (100 connections) | load 1.64, free 131 MB, compr. 6.4 GB, swap 8.1 GB (11:51:02) |
| requests/s (2000 requests, a connection each, 8 at once) | load 1.64, free 126 MB, compr. 6.4 GB, swap 8.1 GB (11:51:02) |
| 1024 MiB download through the port | load 2.71, free 130 MB, compr. 6.4 GB, swap 8.1 GB (11:51:05) |
| first byte, container asleep (Doze only) | load 2.71, free 144 MB, compr. 6.4 GB, swap 8.1 GB (11:51:06) |
| first byte, container and VM asleep (Doze only) | load 1.96, free 418 MB, compr. 6.5 GB, swap 8.1 GB (11:52:47) |

</details>

## 5. Files

| | doze |
|---|---|
| load at start / end (1 min) | 1.96 / 2.41 |
| section took | 138 s |
| copy 20,000 files bind -> volume (once) | 5,130.2 ms |
| bind mount: stat walk of 20,000 files | 924.2 ms (worst 929.4, ±3.83, n=10) |
| bind mount: read 20,000 files | 2,489.2 ms (worst 2,511.7, ±7.12, n=10) |
| bind mount: write 5,000 small files | 1,201.8 ms (worst 1,243.4, ±11.0, n=10) |
| bind mount: 1024 MiB sequential write (fsync) | 2,477.8 MiB/s (worst 1,843.6, ±17.8, n=10) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | 4,358.7 MiB/s (worst 3,610.0, ±27.0, n=10) |
| named volume: stat walk of 20,000 files | 48.3 ms (worst 52.6, ±0.47, n=10) |
| named volume: read 20,000 files | 52.1 ms (worst 52.6, ±0.50, n=10) |
| named volume: write 5,000 small files | 25.8 ms (worst 43.0, ±0.59, n=10) |
| named volume: 1024 MiB sequential write (fsync) | 4,956.8 MiB/s (worst 2,299.6, ±1,011.3, n=10) |
| named volume: 1024 MiB sequential read (just written: may be cached) | 39,571.2 MiB/s (worst 19,298.9, ±946.7, n=10) |
| container layer: stat walk of 20,000 files | 50.4 ms (worst 82.2, ±0.83, n=10) |
| container layer: read 20,000 files | 55.4 ms (worst 82.6, ±1.14, n=10) |
| container layer: write 5,000 small files | 32.4 ms (worst 38.0, ±0.71, n=10) |
| container layer: 1024 MiB sequential write (fsync) | 4,776.6 MiB/s (worst 4,029.1, ±429.2, n=10) |
| container layer: 1024 MiB sequential read (just written: may be cached) | 40,439.4 MiB/s (worst 38,692.1, ±402.1, n=10) |
| bind mount: git status, 15,000 files | 165.6 ms (worst 1,328.0, ±0.95, n=10); the first run refreshes the index (stat data differ from the Mac's) |
| named volume: git status, 15,000 files | 9.62 ms (worst 40.4, ±0.61, n=10); the first run refreshes the index (stat data differ from the Mac's) |
| container layer: git status, 15,000 files | 9.56 ms (worst 42.7, ±0.66, n=10); the first run refreshes the index (stat data differ from the Mac's) |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| copy 20,000 files bind -> volume (once) | load 2.04, free 1541 MB, compr. 6.4 GB, swap 8.1 GB (11:55:13) |
| bind mount: stat walk of 20,000 files | load 1.75, free 895 MB, compr. 6.4 GB, swap 8.1 GB (11:55:46) |
| bind mount: read 20,000 files | load 1.75, free 895 MB, compr. 6.4 GB, swap 8.1 GB (11:55:46) |
| bind mount: write 5,000 small files | load 1.75, free 943 MB, compr. 6.4 GB, swap 8.1 GB (11:55:46) |
| bind mount: 1024 MiB sequential write (fsync) | load 4.05, free 138 MB, compr. 6.6 GB, swap 8.1 GB (11:56:11) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | load 4.05, free 138 MB, compr. 6.6 GB, swap 8.1 GB (11:56:11) |
| named volume: stat walk of 20,000 files | load 4.05, free 137 MB, compr. 6.6 GB, swap 8.1 GB (11:56:12) |
| named volume: read 20,000 files | load 4.05, free 137 MB, compr. 6.6 GB, swap 8.1 GB (11:56:12) |
| named volume: write 5,000 small files | load 2.85, free 376 MB, compr. 6.6 GB, swap 8.1 GB (11:57:03) |
| named volume: 1024 MiB sequential write (fsync) | load 2.86, free 161 MB, compr. 6.7 GB, swap 8.1 GB (11:57:07) |
| named volume: 1024 MiB sequential read (just written: may be cached) | load 2.86, free 161 MB, compr. 6.7 GB, swap 8.1 GB (11:57:07) |
| container layer: stat walk of 20,000 files | load 2.86, free 188 MB, compr. 6.7 GB, swap 8.1 GB (11:57:08) |
| container layer: read 20,000 files | load 2.86, free 188 MB, compr. 6.7 GB, swap 8.1 GB (11:57:08) |
| container layer: write 5,000 small files | load 2.86, free 188 MB, compr. 6.7 GB, swap 8.1 GB (11:57:08) |
| container layer: 1024 MiB sequential write (fsync) | load 2.71, free 149 MB, compr. 6.7 GB, swap 8.1 GB (11:57:12) |
| container layer: 1024 MiB sequential read (just written: may be cached) | load 2.71, free 149 MB, compr. 6.7 GB, swap 8.1 GB (11:57:12) |
| bind mount: git status, 15,000 files | load 2.45, free 210 MB, compr. 6.7 GB, swap 8.1 GB (11:57:22) |
| named volume: git status, 15,000 files | load 2.41, free 278 MB, compr. 6.7 GB, swap 8.1 GB (11:57:25) |
| container layer: git status, 15,000 files | load 2.41, free 276 MB, compr. 6.7 GB, swap 8.1 GB (11:57:25) |

</details>

## 6. Network between containers

| | doze |
|---|---|
| load at start / end (1 min) | 2.08 / 1.41 |
| section took | 43 s |
| ping round trip by name (average of 20) | 0.10 ms (worst 0.11, ±0.00, n=10) |
| TCP throughput, 1024 MiB container to container | 8,610.9 MB/s (worst 8,321.8, ±85.2, n=10) |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| ping round trip by name (average of 20) | load 1.99, free 235 MB, compr. 6.8 GB, swap 8.1 GB (11:58:05) |
| TCP throughput, 1024 MiB container to container | load 1.44, free 283 MB, compr. 6.8 GB, swap 8.1 GB (11:58:44) |

</details>

## 7. Soak

| | doze |
|---|---|
| load at start / end (1 min) | 2.09 / 1.97 |
| section took | 121 s |
| footprint before | 2,065.6 MB |
| 200 runs, 8 at once: time per run | 31.4 ms (worst 55.7, ±2.06, n=200) |
| failures | 0 runs |
| runs per second | 246.6 runs/s |
| footprint right after | 2,068.3 MB |
| footprint after 120 s idle | 2,067.0 MB; VM awake |
| containers left over | 0 containers |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| footprint before | load 1.92, free 474 MB, compr. 6.8 GB, swap 8.1 GB (11:59:22) |
| 200 runs, 8 at once: time per run | load 1.92, free 346 MB, compr. 6.8 GB, swap 8.1 GB (11:59:23) |
| failures | load 1.92, free 346 MB, compr. 6.8 GB, swap 8.1 GB (11:59:23) |
| runs per second | load 1.92, free 346 MB, compr. 6.8 GB, swap 8.1 GB (11:59:23) |
| footprint right after | load 1.92, free 346 MB, compr. 6.8 GB, swap 8.1 GB (11:59:23) |
| footprint after 120 s idle | load 1.97, free 459 MB, compr. 6.8 GB, swap 8.1 GB (12:01:23) |
| containers left over | load 1.97, free 455 MB, compr. 6.8 GB, swap 8.1 GB (12:01:23) |

</details>

## 8. Correctness

| | doze |
|---|---|
| load at start / end (1 min) | 1.96 / 1.93 |
| section took | 55 s |
| S2 battery: steps passed | 27 steps; of 28 |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| S2 battery: steps passed | load 2.1, free 167 MB, compr. 6.8 GB, swap 8.1 GB (12:02:48) |

</details>

### The S2 battery, per step

| step | doze |
|---|---|
| basics | pass |
| pull | FAIL:  / docker pull public.ecr.aws/docker/library/nginx:alpine -> rc 1: the registry answered 4 |
| run-detached-everything | pass |
| run-tty | pass |
| run-stdin | pass |
| run-pty-interactive | pass |
| run-hardened | pass |
| run-privileged | pass |
| networks | pass |
| exec | pass |
| logs | pass |
| attach | pass |
| inspect-and-stats | pass |
| lifecycle | pass |
| cp | pass |
| image-ops | pass |
| image-ops-tag-history | pass |
| volumes | pass |
| events | pass |
| build-legacy | pass |
| build-buildkit-docker-driver | pass |
| build-output-local | pass |
| buildx-container-driver | pass |
| registry-push | pass |
| compose-up | pass |
| compose-run-profile | pass |
| compose-down | pass |
| testcontainers | pass |

### Differential: 20 docker CLI commands, against Colima's Moby

(Colima has not run: no reference yet.)

## 9. Images and disk

| | doze |
|---|---|
| load at start / end (1 min) | 2.4 / 1.62 |
| section took | 49 s |
| pull postgres:16, cold image cache | 15,337.2 ms (worst 17,877.0, ±174.8, n=3); from public.ecr.aws: the registry and the network are in this number |
| first run of postgres:16 after the pull (postgres --version) | 54.5 ms (worst 56.9, ±2.36, n=3) |
| disk used on the Mac (du, allocated), images of the run present | 22,833.3 MB; /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/h2h/work/doze/data |
| install size on the Mac | 16.5 MB |
| docker system df | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          12        1         2.006GB   1.651GB (82%) / Containers      1         1         0B |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| pull postgres:16, cold image cache | load 1.62, free 138 MB, compr. 7.0 GB, swap 8.1 GB (12:04:20) |
| first run of postgres:16 after the pull (postgres --version) | load 1.62, free 153 MB, compr. 7.0 GB, swap 8.1 GB (12:04:20) |
| disk used on the Mac (du, allocated), images of the run present | load 1.62, free 156 MB, compr. 7.0 GB, swap 8.1 GB (12:04:20) |
| install size on the Mac | load 1.62, free 161 MB, compr. 7.0 GB, swap 8.1 GB (12:04:20) |
| docker system df | - |

</details>

## VM starts and stops caused by this run

Starting and stopping VMs reconfigures the Mac's network. 'requested' = the harness asked; 'observed' = the product's VM process appeared or went (includes a product's own idle sleep and a wake by `docker run`). Times in `vm_events.json`.

| product | requested | observed VM starts | observed VM stops |
|---|---|---|---|
| doze | VM stop 21, VM wake 1, engine+VM start 1, engine+VM stop 2 | 4 | 4 |

First event 2026-12-01 10:48:26, last 2026-12-01 12:04:24.
