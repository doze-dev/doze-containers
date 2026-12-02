# Head-to-head: final

Every section ran with the machine idle (load below the threshold at its start and end, nothing else above 20% of a core) and names resolving.

Machine (Linux host): -, 4 cores, 3 GB, Ubuntu 26.04 LTS, kernel 7.0.0-28-generic (aarch64, apple); Docker version 29.1.3, build 29.1.3-0ubuntu4.1; Compose 2.40.3+ds1-0ubuntu1.

Each cell: median (worst, ± median absolute deviation, n runs). Memory on Linux: PSS of the product's processes (/proc/<pid>/smaps_rollup; Doze: daemon and agent; dockerd: dockerd, containerd, shims, docker-proxy; Kiri: kiri, kiri-init) plus memory.current of its containers' cgroups; each memory row's note gives the split. The agent (doze-guest, kiri-init) stands for the VM: 'agent stopped' is `dzc engine stop` (Doze), Kiri's sleep; dockerd never sleeps. CPU is utime+stime from /proc/<pid>/stat. Every row uses the docker CLI on each product's Docker API socket. Start rows through the timestamping proxy (`../idle/tsproxy.py` on CLOCK_MONOTONIC, about 1-2 ms) are split into the docker CLI's own launch and the engine's part (first connection to the last byte back). Every row records the host's load and memory (/proc/meminfo) beside it.

## Products

| | doze | kiri |
|---|---|---|
| version | binaries sha256/16: {'doze-containersd': 'b28b7396cb5849aa', 'doze-guest': '2d575d33ccd06773', 'dzc': '65bbc9fbbe8f4a79'}; installed: {'doze-containersd': '2026-12-02 10:52', 'doze-guest': '2026-12-02 10:52', 'dzc': '2026-12-02 10:52'}; repository HEAD (read-only mount): efc9ad67d; run as: systemd socket activation; drop-in `--inherit --idle-exit-secs never` for the run; source: spikes/e0-containe | version: ?; binaries sha256/16: {'kiri': 'b39ee76b8765f772', 'kiri-init': '2713efacd7ec66a4'}; run as: `/opt/kiri-h2h/kiri daemon` as root, env {}; socket /run/kiri-h2h/kiri.sock; data /var/lib/kiri-h2h; source: Kiri 0.2.2 Linux release |

## Doze against Kiri

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | Kiri | tolerance |
|---|---|---|---|---|
| WORSE | 1. memory, agent stopped | 6.20 MB; engine processes 6.2 MB (daemon 6.2), containers 0 MB (0 cgroups) | 3.90 MB; engine processes 3.9 MB (daemon 3.9), containers 0 MB (0 cgroups) | ±0.39 |
| better | 1. memory, engine up, nothing running, 60 s settle | 7.80 MB; agent awake at measurement; engine processes 7.8 MB (daemon 6.2, agent 1.6), containers 0  | 9.60 MB; agent awake at measurement; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 4. | ±0.96 |
| better | 1. CPU, idle 60 s (% of one core) | 0.03 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.12 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | ±0.01 |
| equal | 1. processes, agent stopped (count) | 1 processes; daemon 2563 | 1 processes; daemon 673916 | ±0.00 |
| equal | 1. processes, engine up, nothing running (count) | 2 processes; daemon 2563, agent 2794 | 2 processes; daemon 673916, agent 674157 | ±0.00 |

## 1. Idle

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 0.05 / 0.0 | 0.29 / 0.03 |
| section took | 125 s | 125 s |
| processes, agent stopped (count) | 1 processes; daemon 2563 | 1 processes; daemon 673916 |
| memory, agent stopped | 6.20 MB; engine processes 6.2 MB (daemon 6.2), containers 0 MB (0 cgroups) | 3.90 MB; engine processes 3.9 MB (daemon 3.9), containers 0 MB (0 cgroups) |
| agent state at 'stopped' | asleep | asleep |
| processes, engine up, nothing running (count) | 2 processes; daemon 2563, agent 2794 | 2 processes; daemon 673916, agent 674157 |
| memory, engine up, nothing running, 60 s settle | 7.80 MB; agent awake at measurement; engine processes 7.8 MB (daemon 6.2, agent 1.6), containers 0  | 9.60 MB; agent awake at measurement; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 4. |
| CPU, idle 60 s (% of one core) | 0.03 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.12 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end |
| energy impact (top POWER, idle, summed) | not supported: not applicable on Linux | not supported: not applicable on Linux |
| energy (powermetrics) | not supported: not applicable on Linux | not supported: not applicable on Linux |
| background: default Colima (not ours) memory | not supported: not on Linux | not supported: not on Linux |
| background: default Colima CPU over 10 s (% core) | not supported: not on Linux | not supported: not on Linux |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| processes, agent stopped (count) | load 0.04, free 3467 MB, available 3470 MB, cached 0.1 GB, swap 0.0 GB (10:53:01) | load 0.27, free 3300 MB, available 3375 MB, cached 0.2 GB, swap 0.0 GB (11:36:42) |
| memory, agent stopped | load 0.04, free 3467 MB, available 3470 MB, cached 0.1 GB, swap 0.0 GB (10:53:01) | load 0.27, free 3300 MB, available 3375 MB, cached 0.2 GB, swap 0.0 GB (11:36:42) |
| agent state at 'stopped' | - | - |
| processes, engine up, nothing running (count) | load 0.01, free 3476 MB, available 3480 MB, cached 0.1 GB, swap 0.0 GB (10:54:01) | load 0.1, free 3283 MB, available 3408 MB, cached 0.2 GB, swap 0.0 GB (11:37:42) |
| memory, engine up, nothing running, 60 s settle | load 0.01, free 3476 MB, available 3480 MB, cached 0.1 GB, swap 0.0 GB (10:54:01) | load 0.1, free 3283 MB, available 3408 MB, cached 0.2 GB, swap 0.0 GB (11:37:42) |
| CPU, idle 60 s (% of one core) | load 0.0, free 3472 MB, available 3479 MB, cached 0.1 GB, swap 0.0 GB (10:55:01) | load 0.03, free 3283 MB, available 3408 MB, cached 0.2 GB, swap 0.0 GB (11:38:42) |
| energy impact (top POWER, idle, summed) | - | - |
| energy (powermetrics) | - | - |
| background: default Colima (not ours) memory | - | - |
| background: default Colima CPU over 10 s (% core) | - | - |

</details>

## 2. Start

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 0.0 / 0.0 | - |
| section took | 1544 s | - |
| warm: docker run --rm alpine true | 17.8 ms (worst 23.5, ±2.21, n=10) | (not measured) |
| warm: docker run --rm alpine true: CLI launch -> first connect | 6.53 ms (worst 7.62, ±0.36, n=10) | (not measured) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | 7.96 ms (worst 15.2, ±1.25, n=10) | (not measured) |
| after 30 s idle | 26.0 ms (worst 45.6, ±7.67, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | (not measured) |
| after 30 s idle: CLI launch -> first connect | 5.94 ms (worst 15.7, ±0.24, n=10) | (not measured) |
| after 30 s idle: engine, first connect -> last byte | 15.9 ms (worst 25.9, ±5.46, n=10) | (not measured) |
| after 120 s idle | 37.4 ms (worst 47.6, ±4.12, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | (not measured) |
| after 120 s idle: CLI launch -> first connect | 16.2 ms (worst 17.8, ±0.48, n=10) | (not measured) |
| after 120 s idle: engine, first connect -> last byte | 16.8 ms (worst 20.8, ±2.02, n=10) | (not measured) |
| cold: agent stopped -> run exits | 39.8 ms (worst 44.0, ±1.40, n=10); the run wakes the VM itself | (not measured) |
| cold: agent stopped -> run exits: CLI launch -> first connect | 15.9 ms (worst 17.0, ±0.28, n=10) | (not measured) |
| cold: agent stopped -> run exits: engine, first connect -> last byte | 21.3 ms (worst 26.1, ±2.67, n=10) | (not measured) |
| cold: service stopped -> run exits | 67.2 ms (worst 72.1, ±4.17, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socket left listenin | (not measured) |
| cold: service stopped -> run exits: CLI launch -> first connect | 15.7 ms (worst 17.1, ±0.20, n=10) | (not measured) |
| cold: service stopped -> run exits: engine, first connect -> last byte | 48.9 ms (worst 53.8, ±3.45, n=10) | (not measured) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| warm: docker run --rm alpine true | load 0.0, free 3405 MB, available 3437 MB, cached 0.2 GB, swap 0.0 GB (10:55:38) | - |
| warm: docker run --rm alpine true: CLI launch -> first connect | load 0.0, free 3353 MB, available 3385 MB, cached 0.2 GB, swap 0.0 GB (10:55:38) | - |
| warm: docker run --rm alpine true: engine, first connect -> last byte | load 0.0, free 3353 MB, available 3385 MB, cached 0.2 GB, swap 0.0 GB (10:55:38) | - |
| after 30 s idle | load 0.0, free 3353 MB, available 3385 MB, cached 0.2 GB, swap 0.0 GB (10:55:38) | - |
| after 30 s idle: CLI launch -> first connect | load 1.59, free 681 MB, available 3050 MB, cached 2.3 GB, swap 0.0 GB (11:00:38) | - |
| after 30 s idle: engine, first connect -> last byte | load 1.59, free 681 MB, available 3050 MB, cached 2.3 GB, swap 0.0 GB (11:00:38) | - |
| after 120 s idle | load 1.59, free 681 MB, available 3050 MB, cached 2.3 GB, swap 0.0 GB (11:00:38) | - |
| after 120 s idle: CLI launch -> first connect | load 0.0, free 1130 MB, available 3365 MB, cached 2.0 GB, swap 0.0 GB (11:20:39) | - |
| after 120 s idle: engine, first connect -> last byte | load 0.0, free 1130 MB, available 3365 MB, cached 2.0 GB, swap 0.0 GB (11:20:39) | - |
| cold: agent stopped -> run exits | load 0.0, free 1130 MB, available 3365 MB, cached 2.0 GB, swap 0.0 GB (11:20:39) | - |
| cold: agent stopped -> run exits: CLI launch -> first connect | load 0.0, free 1114 MB, available 3349 MB, cached 2.0 GB, swap 0.0 GB (11:20:59) | - |
| cold: agent stopped -> run exits: engine, first connect -> last byte | load 0.0, free 1114 MB, available 3349 MB, cached 2.0 GB, swap 0.0 GB (11:20:59) | - |
| cold: service stopped -> run exits | load 0.0, free 1114 MB, available 3349 MB, cached 2.0 GB, swap 0.0 GB (11:20:59) | - |
| cold: service stopped -> run exits: CLI launch -> first connect | load 0.0, free 1096 MB, available 3333 MB, cached 2.0 GB, swap 0.0 GB (11:21:21) | - |
| cold: service stopped -> run exits: engine, first connect -> last byte | load 0.0, free 1096 MB, available 3333 MB, cached 2.0 GB, swap 0.0 GB (11:21:21) | - |

</details>

## 3. Memory over a workload

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 0.0 / 0.05 | - |
| section took | 139 s | - |
| memory before (engine up, nothing running) | 8.20 MB; engine processes 8.2 MB (daemon 6.3, agent 1.9), containers 0 MB (0 cgroups) | (not measured) |
| workload time (1,000,000 rows: create, index, query) | 1,830.2 ms (worst 1,901.9, ±18.4, n=10) | (not measured) |
| memory, highest while the workload ran | 1,117.8 MB (worst 1,356.7, ±237.8, n=10); the highest: engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 1348.3 MB (1 cgro | (not measured) |
| memory, postgres idle after the workload | 1,355.3 MB; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 1346.9 MB (1 cgroups) | (not measured) |
| memory 0 s after the container was removed | 8.30 MB; agent awake; engine processes 8.3 MB (daemon 6.3, agent 2.0), containers 0 MB (0 cgroups) | (not measured) |
| memory 15 s after the container was removed | 8.30 MB; agent awake; engine processes 8.3 MB (daemon 6.3, agent 2.0), containers 0 MB (0 cgroups) | (not measured) |
| memory 30 s after the container was removed | 8.30 MB; agent awake; engine processes 8.3 MB (daemon 6.3, agent 2.0), containers 0 MB (0 cgroups) | (not measured) |
| memory 60 s after the container was removed | 8.30 MB; agent awake; engine processes 8.3 MB (daemon 6.3, agent 2.0), containers 0 MB (0 cgroups) | (not measured) |
| memory 120 s after the container was removed | 8.30 MB; agent awake; engine processes 8.3 MB (daemon 6.3, agent 2.0), containers 0 MB (0 cgroups) | (not measured) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| memory before (engine up, nothing running) | load 0.0, free 3409 MB, available 3425 MB, cached 0.1 GB, swap 0.0 GB (11:21:58) | - |
| workload time (1,000,000 rows: create, index, query) | load 0.35, free 1991 MB, available 3302 MB, cached 1.4 GB, swap 0.0 GB (11:22:17) | - |
| memory, highest while the workload ran | load 0.35, free 1991 MB, available 3302 MB, cached 1.4 GB, swap 0.0 GB (11:22:17) | - |
| memory, postgres idle after the workload | load 0.35, free 1991 MB, available 3302 MB, cached 1.4 GB, swap 0.0 GB (11:22:17) | - |
| memory 0 s after the container was removed | load 0.35, free 3224 MB, available 3369 MB, cached 0.3 GB, swap 0.0 GB (11:22:17) | - |
| memory 15 s after the container was removed | load 0.27, free 3256 MB, available 3400 MB, cached 0.3 GB, swap 0.0 GB (11:22:32) | - |
| memory 30 s after the container was removed | load 0.21, free 3260 MB, available 3404 MB, cached 0.3 GB, swap 0.0 GB (11:22:47) | - |
| memory 60 s after the container was removed | load 0.13, free 3254 MB, available 3402 MB, cached 0.3 GB, swap 0.0 GB (11:23:17) | - |
| memory 120 s after the container was removed | load 0.05, free 3257 MB, available 3404 MB, cached 0.3 GB, swap 0.0 GB (11:24:17) | - |

</details>

Memory after the soak: see section 7 (footprint right after, and after the idle that follows).

## 4. Published ports

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 0.02 / 0.02 | - |
| section took | 204 s | - |
| connect to first byte (100 connections) | 0.05 ms (worst 0.09, ±0.00, n=100) | (not measured) |
| requests/s (2000 requests, a connection each, 8 at once) | 15,547.0 req/s (worst 13,953.1, ±275.8, n=10) | (not measured) |
| 1024 MiB download through the port | 18,307.5 MB/s (worst 18,046.3, ±53.3, n=10) | (not measured) |
| first byte, container asleep (Doze only) | 22.2 ms (worst 27.2, ±3.87, n=10); phase after each request: running, running, running, running, running, running, running, r | (not measured) |
| first byte, container and agent asleep (Doze only) | 28.9 ms (worst 33.5, ±1.28, n=10); phase after each request: running, running, running, running, running, running, running, r | (not measured) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| connect to first byte (100 connections) | load 0.02, free 2207 MB, available 3405 MB, cached 1.3 GB, swap 0.0 GB (11:24:54) | - |
| requests/s (2000 requests, a connection each, 8 at once) | load 0.02, free 2207 MB, available 3404 MB, cached 1.3 GB, swap 0.0 GB (11:24:54) | - |
| 1024 MiB download through the port | load 0.02, free 2183 MB, available 3383 MB, cached 1.3 GB, swap 0.0 GB (11:24:55) | - |
| first byte, container asleep (Doze only) | load 0.02, free 3230 MB, available 3396 MB, cached 0.3 GB, swap 0.0 GB (11:24:56) | - |
| first byte, container and agent asleep (Doze only) | load 0.0, free 3233 MB, available 3401 MB, cached 0.3 GB, swap 0.0 GB (11:26:37) | - |

</details>

## 5. Files

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 0.01 / 0.51 | - |
| section took | 21 s | - |
| copy 20,000 files bind -> volume (once) | 1,666.3 ms | (not measured) |
| bind mount: stat walk of 20,000 files | 69.3 ms (worst 76.6, ±1.19, n=10) | (not measured) |
| bind mount: read 20,000 files | 75.5 ms (worst 77.0, ±0.96, n=10) | (not measured) |
| bind mount: write 5,000 small files | 40.4 ms (worst 42.9, ±0.69, n=10) | (not measured) |
| bind mount: 1024 MiB sequential write (fsync) | 5,722.8 MiB/s (worst 2,574.5, ±1,623.8, n=10) | (not measured) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | 33,846.6 MiB/s (worst 33,236.4, ±142.9, n=10) | (not measured) |
| named volume: stat walk of 20,000 files | 69.7 ms (worst 71.8, ±1.57, n=10) | (not measured) |
| named volume: read 20,000 files | 74.5 ms (worst 77.3, ±0.41, n=10) | (not measured) |
| named volume: write 5,000 small files | 39.4 ms (worst 41.2, ±0.52, n=10) | (not measured) |
| named volume: 1024 MiB sequential write (fsync) | 5,066.1 MiB/s (worst 4,207.6, ±795.9, n=10) | (not measured) |
| named volume: 1024 MiB sequential read (just written: may be cached) | 33,969.1 MiB/s (worst 33,696.3, ±97.8, n=10) | (not measured) |
| container layer: stat walk of 20,000 files | 73.9 ms (worst 80.5, ±1.02, n=10) | (not measured) |
| container layer: read 20,000 files | 83.8 ms (worst 90.5, ±0.95, n=10) | (not measured) |
| container layer: write 5,000 small files | 50.8 ms (worst 52.4, ±0.64, n=10) | (not measured) |
| container layer: 1024 MiB sequential write (fsync) | 5,208.3 MiB/s (worst 4,478.6, ±637.2, n=10) | (not measured) |
| container layer: 1024 MiB sequential read (just written: may be cached) | 33,910.2 MiB/s (worst 33,704.9, ±54.4, n=10) | (not measured) |
| bind mount: git status, 15,000 files | 13.1 ms (worst 20.3, ±0.55, n=10); the first run refreshes the index (stat data differ from the host's) | (not measured) |
| named volume: git status, 15,000 files | 13.6 ms (worst 59.3, ±0.85, n=10); the first run refreshes the index (stat data differ from the host's) | (not measured) |
| container layer: git status, 15,000 files | 14.1 ms (worst 66.3, ±0.81, n=10); the first run refreshes the index (stat data differ from the host's) | (not measured) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| copy 20,000 files bind -> volume (once) | load 0.01, free 3015 MB, available 3342 MB, cached 0.3 GB, swap 0.0 GB (11:28:55) | - |
| bind mount: stat walk of 20,000 files | load 0.01, free 2731 MB, available 3283 MB, cached 0.5 GB, swap 0.0 GB (11:28:58) | - |
| bind mount: read 20,000 files | load 0.01, free 2731 MB, available 3283 MB, cached 0.5 GB, swap 0.0 GB (11:28:58) | - |
| bind mount: write 5,000 small files | load 0.01, free 2731 MB, available 3283 MB, cached 0.5 GB, swap 0.0 GB (11:28:58) | - |
| bind mount: 1024 MiB sequential write (fsync) | load 0.09, free 2724 MB, available 3282 MB, cached 0.5 GB, swap 0.0 GB (11:29:01) | - |
| bind mount: 1024 MiB sequential read (just written: may be cached) | load 0.09, free 2724 MB, available 3282 MB, cached 0.5 GB, swap 0.0 GB (11:29:01) | - |
| named volume: stat walk of 20,000 files | load 0.09, free 2657 MB, available 3215 MB, cached 0.5 GB, swap 0.0 GB (11:29:03) | - |
| named volume: read 20,000 files | load 0.09, free 2657 MB, available 3215 MB, cached 0.5 GB, swap 0.0 GB (11:29:03) | - |
| named volume: write 5,000 small files | load 0.09, free 2657 MB, available 3215 MB, cached 0.5 GB, swap 0.0 GB (11:29:03) | - |
| named volume: 1024 MiB sequential write (fsync) | load 0.32, free 2782 MB, available 3342 MB, cached 0.5 GB, swap 0.0 GB (11:29:07) | - |
| named volume: 1024 MiB sequential read (just written: may be cached) | load 0.32, free 2782 MB, available 3342 MB, cached 0.5 GB, swap 0.0 GB (11:29:07) | - |
| container layer: stat walk of 20,000 files | load 0.32, free 2680 MB, available 3241 MB, cached 0.5 GB, swap 0.0 GB (11:29:09) | - |
| container layer: read 20,000 files | load 0.32, free 2680 MB, available 3241 MB, cached 0.5 GB, swap 0.0 GB (11:29:09) | - |
| container layer: write 5,000 small files | load 0.32, free 2680 MB, available 3241 MB, cached 0.5 GB, swap 0.0 GB (11:29:09) | - |
| container layer: 1024 MiB sequential write (fsync) | load 0.38, free 2739 MB, available 3300 MB, cached 0.5 GB, swap 0.0 GB (11:29:12) | - |
| container layer: 1024 MiB sequential read (just written: may be cached) | load 0.38, free 2739 MB, available 3300 MB, cached 0.5 GB, swap 0.0 GB (11:29:12) | - |
| bind mount: git status, 15,000 files | load 0.38, free 2610 MB, available 3318 MB, cached 0.6 GB, swap 0.0 GB (11:29:13) | - |
| named volume: git status, 15,000 files | load 0.51, free 2574 MB, available 3287 MB, cached 0.6 GB, swap 0.0 GB (11:29:14) | - |
| container layer: git status, 15,000 files | load 0.51, free 2566 MB, available 3280 MB, cached 0.6 GB, swap 0.0 GB (11:29:14) | - |

</details>

## 6. Network between containers

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 0.31 / 0.37 | - |
| section took | 44 s | - |
| ping round trip by name (average of 20) | 0.15 ms (worst 0.17, ±0.01, n=10) | (not measured) |
| TCP throughput, 1024 MiB container to container | 6,237.7 MB/s (worst 6,106.4, ±19.0, n=10) | (not measured) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| ping round trip by name (average of 20) | load 0.28, free 2834 MB, available 3319 MB, cached 0.4 GB, swap 0.0 GB (11:29:53) | - |
| TCP throughput, 1024 MiB container to container | load 0.14, free 2885 MB, available 3372 MB, cached 0.4 GB, swap 0.0 GB (11:30:32) | - |

</details>

## 7. Soak

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 0.22 / 0.05 | - |
| section took | 122 s | - |
| memory before | 8.60 MB; engine processes 8.6 MB (daemon 6.6, agent 2.0), containers 0 MB (0 cgroups) | (not measured) |
| 200 runs, 8 at once: time per run | 97.4 ms (worst 166.2, ±15.9, n=200) | (not measured) |
| failures | 0 runs | (not measured) |
| runs per second | 84.1 runs/s | (not measured) |
| memory right after | 8.80 MB; engine processes 8.8 MB (daemon 6.8, agent 2.0), containers 0 MB (0 cgroups) | (not measured) |
| memory after 120 s idle | 8.80 MB; agent awake; engine processes 8.8 MB (daemon 6.8, agent 2.0), containers 0 MB (0 cgroups) | (not measured) |
| containers left over | 0 containers | (not measured) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| memory before | load 0.21, free 3393 MB, available 3410 MB, cached 0.1 GB, swap 0.0 GB (11:31:11) | - |
| 200 runs, 8 at once: time per run | load 0.21, free 3268 MB, available 3326 MB, cached 0.2 GB, swap 0.0 GB (11:31:13) | - |
| failures | load 0.21, free 3268 MB, available 3326 MB, cached 0.2 GB, swap 0.0 GB (11:31:13) | - |
| runs per second | load 0.21, free 3268 MB, available 3326 MB, cached 0.2 GB, swap 0.0 GB (11:31:13) | - |
| memory right after | load 0.21, free 3268 MB, available 3326 MB, cached 0.2 GB, swap 0.0 GB (11:31:13) | - |
| memory after 120 s idle | load 0.05, free 3359 MB, available 3421 MB, cached 0.2 GB, swap 0.0 GB (11:33:13) | - |
| containers left over | load 0.05, free 3361 MB, available 3423 MB, cached 0.2 GB, swap 0.0 GB (11:33:13) | - |

</details>

## 8. Correctness

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 0.03 / 1.22 | - |
| section took | 51 s | - |
| S2 battery: steps passed | 27 steps; of 28 | (not measured) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| S2 battery: steps passed | load 0.14, free 2799 MB, available 3297 MB, cached 0.6 GB, swap 0.0 GB (11:34:34) | - |

</details>

### The S2 battery, per step

| step | doze | kiri |
|---|---|---|
| basics | pass | - |
| pull | pass | - |
| run-detached-everything | pass | - |
| run-tty | pass | - |
| run-stdin | pass | - |
| run-pty-interactive | pass | - |
| run-hardened | pass | - |
| run-privileged | pass | - |
| networks | pass | - |
| exec | pass | - |
| logs | pass | - |
| attach | pass | - |
| inspect-and-stats | pass | - |
| lifecycle | pass | - |
| cp | pass | - |
| image-ops | pass | - |
| image-ops-tag-history | pass | - |
| volumes | pass | - |
| events | pass | - |
| build-legacy | pass | - |
| build-buildkit-docker-driver | pass | - |
| build-output-local | pass | - |
| buildx-container-driver | pass | - |
| registry-push | pass | - |
| compose-up | pass | - |
| compose-run-profile | pass | - |
| compose-down | pass | - |
| testcontainers | n/a | - |

### Differential: 20 docker CLI commands, against Colima's Moby

(Colima has not run: no reference yet.)

## 9. Images and disk

| | doze | kiri |
|---|---|---|
| load at start / end (1 min) | 0.74 / 0.41 | - |
| section took | 41 s | - |
| pull postgres:16, cold image cache | 14,440.0 ms (worst 14,508.9, ±68.9, n=2); from public.ecr.aws: the registry and the network are in this number | (not measured) |
| first run of postgres:16 after the pull (postgres --version) | 48.2 ms (worst 54.9, ±6.75, n=2) | (not measured) |
| disk used on the host (du, allocated), images of the run present | 2,149.6 MB; /var/lib/doze-containers | (not measured) |
| install size on the host | 8.60 MB | (not measured) |
| docker system df | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          14        1         2.006GB   1.651GB (82%) / Containers      1         1         0B | (not measured) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri |
|---|---|---|
| pull postgres:16, cold image cache | load 0.41, free 2107 MB, available 3272 MB, cached 1.2 GB, swap 0.0 GB (11:35:57) | - |
| first run of postgres:16 after the pull (postgres --version) | load 0.41, free 2107 MB, available 3272 MB, cached 1.2 GB, swap 0.0 GB (11:35:57) | - |
| disk used on the host (du, allocated), images of the run present | load 0.41, free 2092 MB, available 3257 MB, cached 1.2 GB, swap 0.0 GB (11:35:57) | - |
| install size on the host | load 0.41, free 2092 MB, available 3257 MB, cached 1.2 GB, swap 0.0 GB (11:35:57) | - |
| docker system df | - | - |

</details>

## Engine and agent starts and stops caused by this run

'requested' = the harness asked; 'observed' = the product's agent process (doze-guest, kiri-init) appeared or went (includes a product's own idle sleep and a wake by `docker run`); dockerd has no agent, so only its requested starts and stops. 'VM' in the columns means the agent. Times in `vm_events.json`.

| product | requested | observed VM starts | observed VM stops |
|---|---|---|---|
| doze | VM stop 21, VM wake 1, engine+VM start 1, engine+VM stop 11 | 4 | 4 |
| kiri | VM stop 3, VM wake 1, engine+VM start 1, engine+VM stop 1 | 4 | 4 |

First event 2026-12-02 10:52:23, last 2026-12-02 12:04:22.
