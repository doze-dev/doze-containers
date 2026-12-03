# Head-to-head: final

Every section ran with the machine idle (load below the threshold at its start and end, nothing else above 20% of a core) and names resolving.

Machine (Linux host): -, 4 cores, 3 GB, Ubuntu 26.04 LTS, kernel 7.0.0-44-generic (aarch64, apple); Docker version 29.1.3, build 29.1.3-0ubuntu4.1; Compose 2.40.3+ds1-0ubuntu1.

Each cell: median (worst, ± median absolute deviation, n runs). Memory on Linux: PSS of the product's processes (/proc/<pid>/smaps_rollup; Doze: daemon and agent; dockerd: dockerd, containerd, shims, docker-proxy; Kiri: kiri, kiri-init) plus memory.current of its containers' cgroups; each memory row's note gives the split. The agent (doze-guest, kiri-init) stands for the VM: 'agent stopped' is `dzc engine stop` (Doze), Kiri's sleep; dockerd never sleeps. CPU is utime+stime from /proc/<pid>/stat. Every row uses the docker CLI on each product's Docker API socket. Start rows through the timestamping proxy (`../idle/tsproxy.py` on CLOCK_MONOTONIC, about 1-2 ms) are split into the docker CLI's own launch and the engine's part (first connection to the last byte back). Every row records the host's load and memory (/proc/meminfo) beside it.

## Products

| | doze | kiri | dockerd |
|---|---|---|---|
| version | binaries sha256/16: {'doze-containersd': '6214c8a67fe3075e', 'doze-guest': '1cc2c4be685e8139', 'dzc': '65bbc9fbbe8f4a79'}; installed: {'doze-containersd': '2026-12-03 15:20', 'doze-guest': '2026-12-03 15:20', 'dzc': '2026-12-03 15:20'}; repository HEAD (read-only mount): ?; run as: systemd socket activation; drop-in `--inherit --idle-exit-secs never` for the run; source: spikes/e0-containers/linux | version: ?; binaries sha256/16: {'kiri': 'b39ee76b8765f772', 'kiri-init': '2713efacd7ec66a4'}; run as: `/opt/kiri-h2h/kiri daemon` as root, env {}; socket /run/kiri-h2h/kiri.sock; data /var/lib/kiri-h2h; source: Kiri 0.2.2 Linux release | docker engine: 29.1.3; packages: containerd 2.2.2-0ubuntu1.2, docker.io 29.1.3-0ubuntu4.1, runc 1.4.0-0ubuntu1; containerd: containerd github.com/containerd/containerd/v2 2.2.2; runc: runc version 1.4.0-0ubuntu1; cgroup driver: systemd; source: the distribution's docker.io package; run as: systemd: docker.socket, docker.service, containerd.service |

## Doze against Kiri

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | Kiri | tolerance |
|---|---|---|---|---|
| WORSE | 1. memory, agent stopped | 6.40 MB; engine processes 6.4 MB (daemon 6.4), containers 0 MB (0 cgroups) | 3.90 MB; engine processes 3.9 MB (daemon 3.9), containers 0 MB (0 cgroups) | ±0.39 |
| WORSE | 2. warm: docker run --rm alpine true: engine, first connect -> last byte | 9.40 ms (worst 10.8, ±1.12, n=10) | 6.77 ms (worst 9.06, ±1.06, n=10) | ±2.24 |
| WORSE | 2. cold: service stopped -> run exits: CLI launch -> first connect | 18.3 ms (worst 19.1, ±0.33, n=10) | 5.96 ms (worst 7.99, ±0.25, n=10) | ±0.65 |
| WORSE | 2. cold: service stopped -> run exits: engine, first connect -> last byte | 53.4 ms (worst 65.2, ±5.47, n=10) | 8.65 ms (worst 12.7, ±0.79, n=10) | ±10.9 |
| WORSE | 3. memory before (engine up, nothing running) | 8.30 MB; engine processes 8.3 MB (daemon 6.4, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 0.5 MB (1 cgroups) | ±0.52 |
| WORSE | 3. memory 0 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 5.30 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.4 MB (1 cgroups | ±0.53 |
| WORSE | 3. memory 15 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 5.30 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.4 MB (1 cgroups | ±0.53 |
| WORSE | 3. memory 30 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 5.30 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.4 MB (1 cgroups | ±0.53 |
| WORSE | 3. memory 60 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 5.30 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.4 MB (1 cgroups | ±0.53 |
| WORSE | 4. 1024 MiB download through the port | 18,143.7 MB/s (worst 17,842.7, ±99.4, n=10) | 19,785.5 MB/s (worst 18,838.4, ±348.8, n=10) | ±989.3 |
| WORSE | 6. ping round trip by name (average of 20) | 0.14 ms (worst 0.20, ±0.01, n=10) | 0.11 ms (worst 0.12, ±0.01, n=10) | ±0.02 |
| WORSE | 6. TCP throughput, 1024 MiB container to container | 6,229.7 MB/s (worst 6,002.7, ±108.5, n=10) | 6,618.6 MB/s (worst 6,457.7, ±119.5, n=10) | ±330.9 |
| WORSE | 7. memory right after | 8.90 MB; engine processes 8.9 MB (daemon 6.9, agent 2.0), containers 0 MB (0 cgroups) | 7.50 MB; engine processes 6.6 MB (daemon 5.8, agent 0.8), containers 0.9 MB (1 cgroups) | ±0.75 |
| WORSE | 7. memory after 120 s idle | 8.90 MB; agent awake; engine processes 8.9 MB (daemon 6.9, agent 2.0), containers 0 MB (0 cgroups) | 7.50 MB; agent awake; engine processes 6.6 MB (daemon 5.8, agent 0.8), containers 0.9 MB (1 cgroups | ±0.75 |
| WORSE | 9. first run of postgres:16 after the pull (postgres --version) | 46.2 ms (worst 78.1, ±1.10, n=3) | 25.8 ms (worst 33.7, ±0.84, n=3) | ±2.20 |
| better | 1. memory, engine up, nothing running, 60 s settle | 8.10 MB; agent awake at measurement; engine processes 8.1 MB (daemon 6.4, agent 1.7), containers 0  | 10.6 MB; agent awake at measurement; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 5. | ±1.06 |
| better | 1. CPU, idle 60 s (% of one core) | 0.05 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.12 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | ±0.01 |
| better | 2. after 30 s idle | 28.1 ms (worst 44.7, ±5.70, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 41.3 ms (worst 45.7, ±1.11, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | ±11.4 |
| better | 2. after 120 s idle: CLI launch -> first connect | 15.4 ms (worst 17.7, ±1.24, n=10) | 18.7 ms (worst 19.6, ±0.37, n=10) | ±2.47 |
| better | 2. cold: service stopped -> run exits | 75.8 ms (worst 88.2, ±5.40, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socke | 122.1 ms (worst 126.3, ±1.31, n=10); the daemon stopped; timed from `kiri daemon` (nice 0) to its socket answe | ±10.8 |
| better | 4. connect to first byte (100 connections) | 0.04 ms (worst 0.09, ±0.00, n=100) | 0.18 ms (worst 0.24, ±0.01, n=100) | ±0.01 |
| better | 4. requests/s (2000 requests, a connection each, 8 at once) | 15,666.7 req/s (worst 13,964.8, ±387.3, n=10) | 13,035.7 req/s (worst 11,957.0, ±129.6, n=10) | ±774.7 |
| better | 4. requests/s (8000 requests, a connection each, 8 client processes) | 54,193.6 req/s (worst 52,417.7, ±676.9, n=10) | 14,516.2 req/s (worst 14,456.0, ±27.2, n=10) | ±1,353.7 |
| better | 8. S2 battery: steps passed | 27 steps; of 28 | 24 steps; of 28 | ±0.00 |
| better | 8. battery step build-legacy | pass | FAIL |  |
| better | 8. battery step build-buildkit-docker-driver | pass | FAIL |  |
| better | 8. battery step build-output-local | pass | FAIL |  |
| better | 9. disk used on the host (du, allocated), images of the run present | 2,149.6 MB; /var/lib/doze-containers | 2,444.7 MB; /var/lib/kiri-h2h, /var/lib/kiri | ±244.5 |
| equal | 1. processes, agent stopped (count) | 1 processes; daemon 94022 | 1 processes; daemon 116930 | ±0.00 |
| equal | 1. processes, engine up, nothing running (count) | 2 processes; daemon 94022, agent 94282 | 2 processes; daemon 116930, agent 117367 | ±0.00 |
| equal | 2. warm: docker run --rm alpine true | 20.4 ms (worst 22.6, ±0.72, n=10) | 17.2 ms (worst 22.1, ±1.90, n=10) | ±3.80 |
| equal | 2. warm: docker run --rm alpine true: CLI launch -> first connect | 6.58 ms (worst 8.39, ±0.56, n=10) | 6.38 ms (worst 8.48, ±0.61, n=10) | ±1.21 |
| equal | 2. after 30 s idle: CLI launch -> first connect | 11.4 ms (worst 16.2, ±4.07, n=10) | 18.9 ms (worst 19.7, ±0.73, n=10) | ±8.13 |
| equal | 2. after 30 s idle: engine, first connect -> last byte | 13.4 ms (worst 22.6, ±2.29, n=10) | 14.9 ms (worst 18.9, ±0.84, n=10) | ±4.58 |
| equal | 2. after 120 s idle | 35.3 ms (worst 43.3, ±1.54, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 42.0 ms (worst 46.6, ±3.83, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | ±7.66 |
| equal | 2. after 120 s idle: engine, first connect -> last byte | 15.6 ms (worst 22.0, ±1.53, n=10) | 15.6 ms (worst 20.3, ±1.17, n=10) | ±3.06 |
| equal | 2. cold: agent stopped -> run exits | 53.1 ms (worst 58.5, ±0.97, n=10); the run wakes the VM itself | 52.1 ms (worst 62.2, ±4.65, n=10); the run wakes the VM itself | ±9.31 |
| equal | 2. cold: agent stopped -> run exits: CLI launch -> first connect | 18.2 ms (worst 18.8, ±0.32, n=10) | 19.0 ms (worst 20.2, ±0.39, n=10) | ±0.95 |
| equal | 2. cold: agent stopped -> run exits: engine, first connect -> last byte | 31.7 ms (worst 37.5, ±1.24, n=10) | 26.6 ms (worst 35.3, ±3.25, n=10) | ±6.50 |
| equal | 3. workload time (1,000,000 rows: create, index, query) | 1,804.2 ms (worst 1,885.3, ±31.4, n=10) | 1,768.4 ms (worst 1,828.2, ±15.3, n=10) | ±88.4 |
| equal | 3. memory, highest while the workload ran | 1,117.4 MB (worst 1,357.0, ±239.0, n=10); the highest: engine processes 8.5 MB (daemon 6.5, agent 2.0), contai | 1,208.2 MB (worst 1,447.0, ±238.5, n=10); the highest: engine processes 4.9 MB (daemon 4.2, agent 0.7), contai | ±478.0 |
| equal | 3. memory, postgres idle after the workload | 1,356.5 MB; engine processes 8.5 MB (daemon 6.5, agent 2.0), containers 1348.0 MB (1 cgroups) | 1,447.0 MB; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 1442.1 MB (2 cgroups) | ±144.7 |
| equal | 3. memory 120 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 8.50 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 3.6 MB (1 cgroups | ±0.85 |
| equal | 5. bind mount: stat walk of 20,000 files | 73.9 ms (worst 78.7, ±0.92, n=10) | 74.0 ms (worst 81.5, ±0.59, n=10) | ±3.70 |
| equal | 5. bind mount: read 20,000 files | 88.7 ms (worst 93.4, ±1.13, n=10) | 89.3 ms (worst 94.4, ±1.88, n=10) | ±4.46 |
| equal | 5. bind mount: write 5,000 small files | 42.9 ms (worst 48.5, ±0.54, n=10) | 43.0 ms (worst 45.9, ±0.70, n=10) | ±2.15 |
| equal | 5. bind mount: 1024 MiB sequential write (fsync) | 4,347.9 MiB/s (worst 1,391.8, ±966.0, n=10) | 4,428.8 MiB/s (worst 2,491.5, ±130.0, n=10) | ±1,932.1 |
| equal | 5. bind mount: 1024 MiB sequential read (just written: may be cached) | 33,881.8 MiB/s (worst 26,240.3, ±161.6, n=10) | 33,899.7 MiB/s (worst 22,831.4, ±170.7, n=10) | ±1,695.0 |
| equal | 5. named volume: stat walk of 20,000 files | 73.0 ms (worst 74.2, ±0.98, n=10) | 72.4 ms (worst 84.4, ±0.44, n=10) | ±3.62 |
| equal | 5. named volume: read 20,000 files | 86.9 ms (worst 90.3, ±0.74, n=10) | 88.5 ms (worst 94.9, ±0.87, n=10) | ±4.42 |
| equal | 5. named volume: write 5,000 small files | 42.6 ms (worst 44.8, ±1.08, n=10) | 42.2 ms (worst 43.6, ±0.53, n=10) | ±2.16 |
| equal | 5. named volume: 1024 MiB sequential write (fsync) | 4,582.7 MiB/s (worst 4,068.5, ±259.3, n=10) | 5,811.4 MiB/s (worst 4,492.8, ±925.9, n=10) | ±1,851.7 |
| equal | 5. named volume: 1024 MiB sequential read (just written: may be cached) | 34,044.3 MiB/s (worst 33,713.8, ±51.1, n=10) | 33,930.4 MiB/s (worst 33,039.5, ±72.8, n=10) | ±1,696.5 |
| equal | 5. container layer: stat walk of 20,000 files | 79.5 ms (worst 83.9, ±0.31, n=10) | 79.0 ms (worst 85.1, ±1.31, n=10) | ±3.95 |
| equal | 5. container layer: read 20,000 files | 96.4 ms (worst 104.2, ±1.33, n=10) | 97.7 ms (worst 106.0, ±2.29, n=10) | ±4.89 |
| equal | 5. container layer: write 5,000 small files | 53.5 ms (worst 55.4, ±0.49, n=10) | 53.7 ms (worst 55.5, ±0.58, n=10) | ±2.69 |
| equal | 5. container layer: 1024 MiB sequential write (fsync) | 5,881.9 MiB/s (worst 4,339.6, ±1,380.6, n=10) | 5,863.1 MiB/s (worst 4,217.7, ±1,269.2, n=10) | ±2,761.2 |
| equal | 5. container layer: 1024 MiB sequential read (just written: may be cached) | 34,007.7 MiB/s (worst 33,780.9, ±82.3, n=10) | 33,979.4 MiB/s (worst 33,729.5, ±98.7, n=10) | ±1,699.0 |
| equal | 5. bind mount: git status, 15,000 files | 11.4 ms (worst 19.1, ±0.30, n=10); the first run refreshes the index (stat data differ from the host's) | 11.2 ms (worst 15.1, ±0.80, n=10); the first run refreshes the index (stat data differ from the host's) | ±1.60 |
| equal | 5. named volume: git status, 15,000 files | 12.2 ms (worst 59.6, ±0.80, n=10); the first run refreshes the index (stat data differ from the host's) | 11.7 ms (worst 59.3, ±0.72, n=10); the first run refreshes the index (stat data differ from the host's) | ±1.61 |
| equal | 5. container layer: git status, 15,000 files | 12.4 ms (worst 68.5, ±0.51, n=10); the first run refreshes the index (stat data differ from the host's) | 12.1 ms (worst 68.4, ±0.69, n=10); the first run refreshes the index (stat data differ from the host's) | ±1.37 |
| equal | 7. memory before | 8.50 MB; engine processes 8.5 MB (daemon 6.5, agent 2.0), containers 0 MB (0 cgroups) | 8.10 MB; engine processes 7.2 MB (daemon 6.5, agent 0.7), containers 0.9 MB (1 cgroups) | ±0.81 |
| equal | 7. 200 runs, 8 at once: time per run | 95.4 ms (worst 154.9, ±16.1, n=200) | 101.7 ms (worst 143.3, ±9.09, n=200) | ±32.2 |
| equal | 7. failures | 0 runs | 0 runs | ±0.00 |
| equal | 7. runs per second | 83.4 runs/s | 76.7 runs/s | ±7.67 |
| equal | 7. containers left over | 0 containers | 0 containers | ±0.00 |
| equal | 8. differential: cases the same as Moby | 20 | 20 | exact |
| equal | 9. pull postgres:16, cold image cache | 14,476.5 ms (worst 15,280.5, ±51.2, n=3); from public.ecr.aws: the registry and the network are in this number | 13,805.2 ms (worst 14,760.6, ±202.3, n=3); from public.ecr.aws: the registry and the network are in this numbe | ±690.3 |
| Doze only | 4. first byte, container asleep (Doze only) | 33.1 ms (worst 40.8, ±5.49, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep (Doze's dev.doze.sleep label) |  |
| Doze only | 4. first byte, container and agent asleep (Doze only) | 37.8 ms (worst 38.7, ±0.92, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep |  |

## Doze against dockerd

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | dockerd | tolerance |
|---|---|---|---|---|
| WORSE | 2. warm: docker run --rm alpine true: CLI launch -> first connect | 6.58 ms (worst 8.39, ±0.56, n=10) | 5.27 ms (worst 5.50, ±0.06, n=10) | ±1.11 |
| WORSE | 4. requests/s (2000 requests, a connection each, 8 at once) | 15,666.7 req/s (worst 13,964.8, ±387.3, n=10) | 18,297.1 req/s (worst 16,813.1, ±446.5, n=10) | ±914.9 |
| WORSE | 6. ping round trip by name (average of 20) | 0.14 ms (worst 0.20, ±0.01, n=10) | 0.11 ms (worst 0.14, ±0.01, n=10) | ±0.02 |
| better | 1. processes, agent stopped (count) | 1 processes; daemon 94022 | 2 processes; never sleeps: nothing was stopped; containerd 334345, dockerd 334368 | ±0.00 |
| better | 1. memory, agent stopped | 6.40 MB; engine processes 6.4 MB (daemon 6.4), containers 0 MB (0 cgroups) | 175.4 MB; never sleeps: nothing was stopped; engine processes 175.4 MB (containerd 73.6, dockerd 101 | ±17.5 |
| better | 1. memory, engine up, nothing running, 60 s settle | 8.10 MB; agent awake at measurement; engine processes 8.1 MB (daemon 6.4, agent 1.7), containers 0  | 175.5 MB; agent awake (never sleeps) at measurement; engine processes 175.5 MB (containerd 73.6, doc | ±17.6 |
| better | 1. CPU, idle 60 s (% of one core) | 0.05 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.13 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake (never sleeps) at | ±0.01 |
| better | 2. warm: docker run --rm alpine true | 20.4 ms (worst 22.6, ±0.72, n=10) | 104.8 ms (worst 115.8, ±1.49, n=10) | ±5.24 |
| better | 2. warm: docker run --rm alpine true: engine, first connect -> last byte | 9.40 ms (worst 10.8, ±1.12, n=10) | 97.4 ms (worst 108.3, ±1.50, n=10) | ±4.87 |
| better | 2. after 30 s idle | 28.1 ms (worst 44.7, ±5.70, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 150.6 ms (worst 170.4, ±2.73, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awak | ±11.4 |
| better | 2. after 30 s idle: engine, first connect -> last byte | 13.4 ms (worst 22.6, ±2.29, n=10) | 129.5 ms (worst 146.3, ±3.92, n=10) | ±7.84 |
| better | 2. after 120 s idle | 35.3 ms (worst 43.3, ±1.54, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 151.3 ms (worst 158.9, ±3.72, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awak | ±7.56 |
| better | 2. after 120 s idle: CLI launch -> first connect | 15.4 ms (worst 17.7, ±1.24, n=10) | 18.9 ms (worst 19.9, ±0.45, n=10) | ±2.47 |
| better | 2. after 120 s idle: engine, first connect -> last byte | 15.6 ms (worst 22.0, ±1.53, n=10) | 129.9 ms (worst 138.2, ±3.63, n=10) | ±7.26 |
| better | 2. cold: service stopped -> run exits | 75.8 ms (worst 88.2, ±5.40, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socke | 462.2 ms (worst 485.8, ±13.5, n=10); `systemctl stop docker.service docker.socket containerd.service`, then `s | ±27.1 |
| better | 2. cold: service stopped -> run exits: engine, first connect -> last byte | 53.4 ms (worst 65.2, ±5.47, n=10) | 440.8 ms (worst 464.7, ±13.4, n=10) | ±26.7 |
| better | 3. memory before (engine up, nothing running) | 8.30 MB; engine processes 8.3 MB (daemon 6.4, agent 1.9), containers 0 MB (0 cgroups) | 182.9 MB; engine processes 182.9 MB (containerd 75.9, dockerd 107.0), containers 0 MB (0 cgroups) | ±18.3 |
| better | 3. memory, postgres idle after the workload | 1,356.5 MB; engine processes 8.5 MB (daemon 6.5, agent 2.0), containers 1348.0 MB (1 cgroups) | 1,638.6 MB; engine processes 197.3 MB (containerd 78.1, dockerd 107.8, shim 11.4), containers 1441.3 M | ±163.9 |
| better | 3. memory 0 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 186.5 MB; agent awake (never sleeps); engine processes 186.5 MB (containerd 78.6, dockerd 107.9), co | ±18.7 |
| better | 3. memory 15 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 186.5 MB; agent awake (never sleeps); engine processes 186.5 MB (containerd 78.6, dockerd 107.9), co | ±18.7 |
| better | 3. memory 30 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 186.5 MB; agent awake (never sleeps); engine processes 186.5 MB (containerd 78.6, dockerd 107.9), co | ±18.7 |
| better | 3. memory 60 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 186.5 MB; agent awake (never sleeps); engine processes 186.5 MB (containerd 78.6, dockerd 107.9), co | ±18.7 |
| better | 3. memory 120 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 175.8 MB; agent awake (never sleeps); engine processes 175.8 MB (containerd 70.4, dockerd 105.4), co | ±17.6 |
| better | 4. connect to first byte (100 connections) | 0.04 ms (worst 0.09, ±0.00, n=100) | 0.15 ms (worst 0.19, ±0.01, n=100) | ±0.02 |
| better | 4. requests/s (8000 requests, a connection each, 8 client processes) | 54,193.6 req/s (worst 52,417.7, ±676.9, n=10) | 25,935.1 req/s (worst 25,495.4, ±321.5, n=10) | ±1,353.7 |
| better | 5. bind mount: stat walk of 20,000 files | 73.9 ms (worst 78.7, ±0.92, n=10) | 83.2 ms (worst 85.3, ±0.68, n=10) | ±4.16 |
| better | 5. bind mount: read 20,000 files | 88.7 ms (worst 93.4, ±1.13, n=10) | 98.4 ms (worst 100.3, ±0.44, n=10) | ±4.92 |
| better | 5. named volume: stat walk of 20,000 files | 73.0 ms (worst 74.2, ±0.98, n=10) | 82.2 ms (worst 86.9, ±0.70, n=10) | ±4.11 |
| better | 5. named volume: read 20,000 files | 86.9 ms (worst 90.3, ±0.74, n=10) | 97.5 ms (worst 100.5, ±0.99, n=10) | ±4.87 |
| better | 5. container layer: stat walk of 20,000 files | 79.5 ms (worst 83.9, ±0.31, n=10) | 88.3 ms (worst 93.2, ±0.82, n=10) | ±4.42 |
| better | 5. container layer: read 20,000 files | 96.4 ms (worst 104.2, ±1.33, n=10) | 106.6 ms (worst 113.8, ±1.09, n=10) | ±5.33 |
| better | 5. container layer: write 5,000 small files | 53.5 ms (worst 55.4, ±0.49, n=10) | 57.0 ms (worst 59.6, ±0.42, n=10) | ±2.85 |
| better | 5. bind mount: git status, 15,000 files | 11.4 ms (worst 19.1, ±0.30, n=10); the first run refreshes the index (stat data differ from the host's) | 14.8 ms (worst 19.4, ±0.25, n=10); the first run refreshes the index (stat data differ from the host's) | ±0.74 |
| better | 5. named volume: git status, 15,000 files | 12.2 ms (worst 59.6, ±0.80, n=10); the first run refreshes the index (stat data differ from the host's) | 14.9 ms (worst 70.2, ±0.45, n=10); the first run refreshes the index (stat data differ from the host's) | ±1.61 |
| better | 5. container layer: git status, 15,000 files | 12.4 ms (worst 68.5, ±0.51, n=10); the first run refreshes the index (stat data differ from the host's) | 16.1 ms (worst 77.9, ±0.84, n=10); the first run refreshes the index (stat data differ from the host's) | ±1.69 |
| better | 7. memory before | 8.50 MB; engine processes 8.5 MB (daemon 6.5, agent 2.0), containers 0 MB (0 cgroups) | 199.2 MB; engine processes 199.2 MB (containerd 82.3, dockerd 116.9), containers 0 MB (0 cgroups) | ±19.9 |
| better | 7. 200 runs, 8 at once: time per run | 95.4 ms (worst 154.9, ±16.1, n=200) | 324.1 ms (worst 506.4, ±29.9, n=200) | ±59.8 |
| better | 7. runs per second | 83.4 runs/s | 24.0 runs/s | ±2.40 |
| better | 7. memory right after | 8.90 MB; engine processes 8.9 MB (daemon 6.9, agent 2.0), containers 0 MB (0 cgroups) | 252.0 MB; engine processes 252.0 MB (containerd 94.7, dockerd 157.3), containers 0 MB (0 cgroups) | ±25.2 |
| better | 7. memory after 120 s idle | 8.90 MB; agent awake; engine processes 8.9 MB (daemon 6.9, agent 2.0), containers 0 MB (0 cgroups) | 243.6 MB; agent awake (never sleeps); engine processes 243.6 MB (containerd 86.2, dockerd 157.4), co | ±24.4 |
| better | 8. S2 battery: steps passed | 27 steps; of 28 | 26 steps; of 28 | ±0.00 |
| better | 8. battery step build-legacy | pass | FAIL |  |
| better | 9. pull postgres:16, cold image cache | 14,476.5 ms (worst 15,280.5, ±51.2, n=3); from public.ecr.aws: the registry and the network are in this number | 18,449.6 ms (worst 18,590.5, ±140.9, n=3); from public.ecr.aws: the registry and the network are in this numbe | ±922.5 |
| better | 9. first run of postgres:16 after the pull (postgres --version) | 46.2 ms (worst 78.1, ±1.10, n=3) | 203.7 ms (worst 208.4, ±4.68, n=3) | ±10.2 |
| equal | 1. processes, engine up, nothing running (count) | 2 processes; daemon 94022, agent 94282 | 2 processes; containerd 334345, dockerd 334368 | ±0.00 |
| equal | 2. after 30 s idle: CLI launch -> first connect | 11.4 ms (worst 16.2, ±4.07, n=10) | 18.9 ms (worst 21.9, ±0.61, n=10) | ±8.13 |
| equal | 2. cold: service stopped -> run exits: CLI launch -> first connect | 18.3 ms (worst 19.1, ±0.33, n=10) | 18.9 ms (worst 19.9, ±0.30, n=10) | ±0.95 |
| equal | 3. workload time (1,000,000 rows: create, index, query) | 1,804.2 ms (worst 1,885.3, ±31.4, n=10) | 1,788.3 ms (worst 1,853.0, ±16.9, n=10) | ±89.4 |
| equal | 3. memory, highest while the workload ran | 1,117.4 MB (worst 1,357.0, ±239.0, n=10); the highest: engine processes 8.5 MB (daemon 6.5, agent 2.0), contai | 1,400.5 MB (worst 1,639.1, ±238.2, n=10); the highest: engine processes 197.3 MB (containerd 78.1, dockerd 107 | ±478.0 |
| equal | 4. 1024 MiB download through the port | 18,143.7 MB/s (worst 17,842.7, ±99.4, n=10) | 19,469.4 MB/s (worst 15,598.9, ±760.0, n=10) | ±1,520.1 |
| equal | 5. bind mount: write 5,000 small files | 42.9 ms (worst 48.5, ±0.54, n=10) | 44.5 ms (worst 45.4, ±0.33, n=10) | ±2.22 |
| equal | 5. bind mount: 1024 MiB sequential write (fsync) | 4,347.9 MiB/s (worst 1,391.8, ±966.0, n=10) | 5,294.1 MiB/s (worst 2,503.0, ±1,126.2, n=10) | ±2,252.4 |
| equal | 5. bind mount: 1024 MiB sequential read (just written: may be cached) | 33,881.8 MiB/s (worst 26,240.3, ±161.6, n=10) | 33,761.2 MiB/s (worst 30,047.3, ±275.3, n=10) | ±1,688.1 |
| equal | 5. named volume: write 5,000 small files | 42.6 ms (worst 44.8, ±1.08, n=10) | 43.0 ms (worst 44.8, ±0.25, n=10) | ±2.16 |
| equal | 5. named volume: 1024 MiB sequential write (fsync) | 4,582.7 MiB/s (worst 4,068.5, ±259.3, n=10) | 4,618.4 MiB/s (worst 4,301.6, ±225.8, n=10) | ±518.6 |
| equal | 5. named volume: 1024 MiB sequential read (just written: may be cached) | 34,044.3 MiB/s (worst 33,713.8, ±51.1, n=10) | 33,946.0 MiB/s (worst 32,638.0, ±100.2, n=10) | ±1,697.3 |
| equal | 5. container layer: 1024 MiB sequential write (fsync) | 5,881.9 MiB/s (worst 4,339.6, ±1,380.6, n=10) | 4,746.0 MiB/s (worst 4,184.5, ±436.7, n=10) | ±2,761.2 |
| equal | 5. container layer: 1024 MiB sequential read (just written: may be cached) | 34,007.7 MiB/s (worst 33,780.9, ±82.3, n=10) | 34,053.0 MiB/s (worst 33,974.6, ±57.1, n=10) | ±1,702.7 |
| equal | 6. TCP throughput, 1024 MiB container to container | 6,229.7 MB/s (worst 6,002.7, ±108.5, n=10) | 6,538.4 MB/s (worst 6,420.2, ±68.4, n=10) | ±326.9 |
| equal | 7. failures | 0 runs | 0 runs | ±0.00 |
| equal | 7. containers left over | 0 containers | 0 containers | ±0.00 |
| equal | 9. disk used on the host (du, allocated), images of the run present | 2,149.6 MB; /var/lib/doze-containers | 1,996.5 MB; /var/lib/docker, /var/lib/containerd | ±199.7 |
| Doze only | 2. cold: agent stopped -> run exits | 53.1 ms (worst 58.5, ±0.97, n=10); the run wakes the VM itself | not supported: never sleeps: no agent to stop (see 'cold: service stopped') |  |
| Doze only | 4. first byte, container asleep (Doze only) | 33.1 ms (worst 40.8, ±5.49, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep (Doze's dev.doze.sleep label) |  |
| Doze only | 4. first byte, container and agent asleep (Doze only) | 37.8 ms (worst 38.7, ±0.92, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep |  |

## 1. Idle

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.0 / 0.0 | 0.25 / 0.04 | 0.03 / 0.06 |
| section took | 125 s | 125 s | 125 s |
| processes, agent stopped (count) | 1 processes; daemon 94022 | 1 processes; daemon 116930 | 2 processes; never sleeps: nothing was stopped; containerd 334345, dockerd 334368 |
| memory, agent stopped | 6.40 MB; engine processes 6.4 MB (daemon 6.4), containers 0 MB (0 cgroups) | 3.90 MB; engine processes 3.9 MB (daemon 3.9), containers 0 MB (0 cgroups) | 175.4 MB; never sleeps: nothing was stopped; engine processes 175.4 MB (containerd 73.6, dockerd 101 |
| agent state at 'stopped' | asleep | asleep | awake (never sleeps) |
| processes, engine up, nothing running (count) | 2 processes; daemon 94022, agent 94282 | 2 processes; daemon 116930, agent 117367 | 2 processes; containerd 334345, dockerd 334368 |
| memory, engine up, nothing running, 60 s settle | 8.10 MB; agent awake at measurement; engine processes 8.1 MB (daemon 6.4, agent 1.7), containers 0  | 10.6 MB; agent awake at measurement; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 5. | 175.5 MB; agent awake (never sleeps) at measurement; engine processes 175.5 MB (containerd 73.6, doc |
| CPU, idle 60 s (% of one core) | 0.05 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.12 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.13 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake (never sleeps) at |
| energy impact (top POWER, idle, summed) | not supported: not applicable on Linux | not supported: not applicable on Linux | not supported: not applicable on Linux |
| energy (powermetrics) | not supported: not applicable on Linux | not supported: not applicable on Linux | not supported: not applicable on Linux |
| background: default Colima (not ours) memory | not supported: not on Linux | not supported: not on Linux | not supported: not on Linux |
| background: default Colima CPU over 10 s (% core) | not supported: not on Linux | not supported: not on Linux | not supported: not on Linux |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| processes, agent stopped (count) | load 0.0, free 3343 MB, available 3381 MB, cached 0.2 GB, swap 0.0 GB (15:44:42) | load 0.21, free 3229 MB, available 3324 MB, cached 0.2 GB, swap 0.0 GB (16:28:30) | load 0.03, free 3148 MB, available 3267 MB, cached 0.2 GB, swap 0.0 GB (17:20:46) |
| memory, agent stopped | load 0.0, free 3343 MB, available 3381 MB, cached 0.2 GB, swap 0.0 GB (15:44:42) | load 0.21, free 3229 MB, available 3324 MB, cached 0.2 GB, swap 0.0 GB (16:28:30) | load 0.03, free 3148 MB, available 3267 MB, cached 0.2 GB, swap 0.0 GB (17:20:46) |
| agent state at 'stopped' | - | - | - |
| processes, engine up, nothing running (count) | load 0.0, free 3352 MB, available 3397 MB, cached 0.2 GB, swap 0.0 GB (15:45:42) | load 0.12, free 3191 MB, available 3329 MB, cached 0.3 GB, swap 0.0 GB (16:29:30) | load 0.16, free 3152 MB, available 3286 MB, cached 0.3 GB, swap 0.0 GB (17:21:46) |
| memory, engine up, nothing running, 60 s settle | load 0.0, free 3352 MB, available 3397 MB, cached 0.2 GB, swap 0.0 GB (15:45:42) | load 0.12, free 3191 MB, available 3329 MB, cached 0.3 GB, swap 0.0 GB (16:29:30) | load 0.16, free 3152 MB, available 3286 MB, cached 0.3 GB, swap 0.0 GB (17:21:46) |
| CPU, idle 60 s (% of one core) | load 0.0, free 3353 MB, available 3398 MB, cached 0.2 GB, swap 0.0 GB (15:46:42) | load 0.04, free 3206 MB, available 3346 MB, cached 0.3 GB, swap 0.0 GB (16:30:30) | load 0.06, free 3154 MB, available 3288 MB, cached 0.3 GB, swap 0.0 GB (17:22:46) |
| energy impact (top POWER, idle, summed) | - | - | - |
| energy (powermetrics) | - | - | - |
| background: default Colima (not ours) memory | - | - | - |
| background: default Colima CPU over 10 s (% core) | - | - | - |

</details>

## 2. Start

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.0 / 0.0 | 0.02 / 0.01 | 0.03 / 0.0 |
| section took | 1545 s | 2048 s | 1531 s |
| warm: docker run --rm alpine true | 20.4 ms (worst 22.6, ±0.72, n=10) | 17.2 ms (worst 22.1, ±1.90, n=10) | 104.8 ms (worst 115.8, ±1.49, n=10) |
| warm: docker run --rm alpine true: CLI launch -> first connect | 6.58 ms (worst 8.39, ±0.56, n=10) | 6.38 ms (worst 8.48, ±0.61, n=10) | 5.27 ms (worst 5.50, ±0.06, n=10) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | 9.40 ms (worst 10.8, ±1.12, n=10) | 6.77 ms (worst 9.06, ±1.06, n=10) | 97.4 ms (worst 108.3, ±1.50, n=10) |
| after 30 s idle | 28.1 ms (worst 44.7, ±5.70, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 41.3 ms (worst 45.7, ±1.11, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 150.6 ms (worst 170.4, ±2.73, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awake (never sleeps), |
| after 30 s idle: CLI launch -> first connect | 11.4 ms (worst 16.2, ±4.07, n=10) | 18.9 ms (worst 19.7, ±0.73, n=10) | 18.9 ms (worst 21.9, ±0.61, n=10) |
| after 30 s idle: engine, first connect -> last byte | 13.4 ms (worst 22.6, ±2.29, n=10) | 14.9 ms (worst 18.9, ±0.84, n=10) | 129.5 ms (worst 146.3, ±3.92, n=10) |
| after 120 s idle | 35.3 ms (worst 43.3, ±1.54, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 42.0 ms (worst 46.6, ±3.83, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 151.3 ms (worst 158.9, ±3.72, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awake (never sleeps), |
| after 120 s idle: CLI launch -> first connect | 15.4 ms (worst 17.7, ±1.24, n=10) | 18.7 ms (worst 19.6, ±0.37, n=10) | 18.9 ms (worst 19.9, ±0.45, n=10) |
| after 120 s idle: engine, first connect -> last byte | 15.6 ms (worst 22.0, ±1.53, n=10) | 15.6 ms (worst 20.3, ±1.17, n=10) | 129.9 ms (worst 138.2, ±3.63, n=10) |
| cold: agent stopped -> run exits | 53.1 ms (worst 58.5, ±0.97, n=10); the run wakes the VM itself | 52.1 ms (worst 62.2, ±4.65, n=10); the run wakes the VM itself | not supported: never sleeps: no agent to stop (see 'cold: service stopped') |
| cold: agent stopped -> run exits: CLI launch -> first connect | 18.2 ms (worst 18.8, ±0.32, n=10) | 19.0 ms (worst 20.2, ±0.39, n=10) | (not measured) |
| cold: agent stopped -> run exits: engine, first connect -> last byte | 31.7 ms (worst 37.5, ±1.24, n=10) | 26.6 ms (worst 35.3, ±3.25, n=10) | (not measured) |
| cold: service stopped -> run exits | 75.8 ms (worst 88.2, ±5.40, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socket left listenin | 122.1 ms (worst 126.3, ±1.31, n=10); the daemon stopped; timed from `kiri daemon` (nice 0) to its socket answering, then the ru | 462.2 ms (worst 485.8, ±13.5, n=10); `systemctl stop docker.service docker.socket containerd.service`, then `systemctl start do |
| cold: service stopped -> run exits: CLI launch -> first connect | 18.3 ms (worst 19.1, ±0.33, n=10) | 5.96 ms (worst 7.99, ±0.25, n=10) | 18.9 ms (worst 19.9, ±0.30, n=10) |
| cold: service stopped -> run exits: engine, first connect -> last byte | 53.4 ms (worst 65.2, ±5.47, n=10) | 8.65 ms (worst 12.7, ±0.79, n=10) | 440.8 ms (worst 464.7, ±13.4, n=10) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| warm: docker run --rm alpine true | load 0.0, free 3289 MB, available 3355 MB, cached 0.2 GB, swap 0.0 GB (15:47:18) | load 0.1, free 3173 MB, available 3319 MB, cached 0.3 GB, swap 0.0 GB (16:31:09) | load 0.03, free 3087 MB, available 3266 MB, cached 0.3 GB, swap 0.0 GB (17:23:23) |
| warm: docker run --rm alpine true: CLI launch -> first connect | load 0.0, free 3242 MB, available 3308 MB, cached 0.2 GB, swap 0.0 GB (15:47:18) | load 0.1, free 3149 MB, available 3299 MB, cached 0.3 GB, swap 0.0 GB (16:31:09) | load 0.03, free 3027 MB, available 3208 MB, cached 0.3 GB, swap 0.0 GB (17:23:24) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | load 0.0, free 3242 MB, available 3308 MB, cached 0.2 GB, swap 0.0 GB (15:47:18) | load 0.1, free 3149 MB, available 3299 MB, cached 0.3 GB, swap 0.0 GB (16:31:09) | load 0.03, free 3027 MB, available 3208 MB, cached 0.3 GB, swap 0.0 GB (17:23:24) |
| after 30 s idle | load 0.0, free 3242 MB, available 3308 MB, cached 0.2 GB, swap 0.0 GB (15:47:18) | load 0.1, free 3149 MB, available 3299 MB, cached 0.3 GB, swap 0.0 GB (16:31:09) | load 0.03, free 3027 MB, available 3208 MB, cached 0.3 GB, swap 0.0 GB (17:23:24) |
| after 30 s idle: CLI launch -> first connect | load 0.0, free 3341 MB, available 3417 MB, cached 0.2 GB, swap 0.0 GB (15:52:18) | load 0.04, free 3221 MB, available 3372 MB, cached 0.3 GB, swap 0.0 GB (16:36:10) | load 0.04, free 3095 MB, available 3278 MB, cached 0.3 GB, swap 0.0 GB (17:28:26) |
| after 30 s idle: engine, first connect -> last byte | load 0.0, free 3341 MB, available 3417 MB, cached 0.2 GB, swap 0.0 GB (15:52:18) | load 0.04, free 3221 MB, available 3372 MB, cached 0.3 GB, swap 0.0 GB (16:36:10) | load 0.04, free 3095 MB, available 3278 MB, cached 0.3 GB, swap 0.0 GB (17:28:26) |
| after 120 s idle | load 0.0, free 3341 MB, available 3417 MB, cached 0.2 GB, swap 0.0 GB (15:52:18) | load 0.04, free 3221 MB, available 3372 MB, cached 0.3 GB, swap 0.0 GB (16:36:10) | load 0.04, free 3095 MB, available 3278 MB, cached 0.3 GB, swap 0.0 GB (17:28:26) |
| after 120 s idle: CLI launch -> first connect | load 0.0, free 3340 MB, available 3417 MB, cached 0.2 GB, swap 0.0 GB (16:12:19) | load 0.02, free 3238 MB, available 3389 MB, cached 0.3 GB, swap 0.0 GB (16:56:11) | load 0.0, free 3049 MB, available 3283 MB, cached 0.3 GB, swap 0.0 GB (17:48:27) |
| after 120 s idle: engine, first connect -> last byte | load 0.0, free 3340 MB, available 3417 MB, cached 0.2 GB, swap 0.0 GB (16:12:19) | load 0.02, free 3238 MB, available 3389 MB, cached 0.3 GB, swap 0.0 GB (16:56:11) | load 0.0, free 3049 MB, available 3283 MB, cached 0.3 GB, swap 0.0 GB (17:48:27) |
| cold: agent stopped -> run exits | load 0.0, free 3340 MB, available 3417 MB, cached 0.2 GB, swap 0.0 GB (16:12:19) | load 0.02, free 3238 MB, available 3389 MB, cached 0.3 GB, swap 0.0 GB (16:56:11) | - |
| cold: agent stopped -> run exits: CLI launch -> first connect | load 0.0, free 3310 MB, available 3387 MB, cached 0.2 GB, swap 0.0 GB (16:12:40) | load 0.01, free 3219 MB, available 3370 MB, cached 0.3 GB, swap 0.0 GB (16:56:32) | - |
| cold: agent stopped -> run exits: engine, first connect -> last byte | load 0.0, free 3310 MB, available 3387 MB, cached 0.2 GB, swap 0.0 GB (16:12:40) | load 0.01, free 3219 MB, available 3370 MB, cached 0.3 GB, swap 0.0 GB (16:56:32) | - |
| cold: service stopped -> run exits | load 0.0, free 3310 MB, available 3387 MB, cached 0.2 GB, swap 0.0 GB (16:12:40) | load 0.01, free 3219 MB, available 3370 MB, cached 0.3 GB, swap 0.0 GB (16:56:32) | load 0.0, free 3049 MB, available 3283 MB, cached 0.3 GB, swap 0.0 GB (17:48:27) |
| cold: service stopped -> run exits: CLI launch -> first connect | load 0.0, free 3289 MB, available 3368 MB, cached 0.2 GB, swap 0.0 GB (16:13:01) | load 0.01, free 3214 MB, available 3369 MB, cached 0.3 GB, swap 0.0 GB (17:05:16) | load 0.0, free 3025 MB, available 3275 MB, cached 0.4 GB, swap 0.0 GB (17:48:52) |
| cold: service stopped -> run exits: engine, first connect -> last byte | load 0.0, free 3289 MB, available 3368 MB, cached 0.2 GB, swap 0.0 GB (16:13:01) | load 0.01, free 3214 MB, available 3369 MB, cached 0.3 GB, swap 0.0 GB (17:05:16) | load 0.0, free 3025 MB, available 3275 MB, cached 0.4 GB, swap 0.0 GB (17:48:52) |

</details>

## 3. Memory over a workload

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.05 / 0.03 | 0.0 / 0.17 | 0.0 / 0.08 |
| section took | 139 s | 139 s | 139 s |
| memory before (engine up, nothing running) | 8.30 MB; engine processes 8.3 MB (daemon 6.4, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 0.5 MB (1 cgroups) | 182.9 MB; engine processes 182.9 MB (containerd 75.9, dockerd 107.0), containers 0 MB (0 cgroups) |
| workload time (1,000,000 rows: create, index, query) | 1,804.2 ms (worst 1,885.3, ±31.4, n=10) | 1,768.4 ms (worst 1,828.2, ±15.3, n=10) | 1,788.3 ms (worst 1,853.0, ±16.9, n=10) |
| memory, highest while the workload ran | 1,117.4 MB (worst 1,357.0, ±239.0, n=10); the highest: engine processes 8.5 MB (daemon 6.5, agent 2.0), containers 1348.5 MB (1 cgro | 1,208.2 MB (worst 1,447.0, ±238.5, n=10); the highest: engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 1442.1 MB (2 cgro | 1,400.5 MB (worst 1,639.1, ±238.2, n=10); the highest: engine processes 197.3 MB (containerd 78.1, dockerd 107.8, shim 11.4), contai |
| memory, postgres idle after the workload | 1,356.5 MB; engine processes 8.5 MB (daemon 6.5, agent 2.0), containers 1348.0 MB (1 cgroups) | 1,447.0 MB; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 1442.1 MB (2 cgroups) | 1,638.6 MB; engine processes 197.3 MB (containerd 78.1, dockerd 107.8, shim 11.4), containers 1441.3 M |
| memory 0 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 5.30 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.4 MB (1 cgroups | 186.5 MB; agent awake (never sleeps); engine processes 186.5 MB (containerd 78.6, dockerd 107.9), co |
| memory 15 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 5.30 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.4 MB (1 cgroups | 186.5 MB; agent awake (never sleeps); engine processes 186.5 MB (containerd 78.6, dockerd 107.9), co |
| memory 30 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 5.30 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.4 MB (1 cgroups | 186.5 MB; agent awake (never sleeps); engine processes 186.5 MB (containerd 78.6, dockerd 107.9), co |
| memory 60 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 5.30 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.4 MB (1 cgroups | 186.5 MB; agent awake (never sleeps); engine processes 186.5 MB (containerd 78.6, dockerd 107.9), co |
| memory 120 s after the container was removed | 8.40 MB; agent awake; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 8.50 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 3.6 MB (1 cgroups | 175.8 MB; agent awake (never sleeps); engine processes 175.8 MB (containerd 70.4, dockerd 105.4), co |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| memory before (engine up, nothing running) | load 0.05, free 3358 MB, available 3367 MB, cached 0.1 GB, swap 0.0 GB (16:13:42) | load 0.0, free 3317 MB, available 3366 MB, cached 0.2 GB, swap 0.0 GB (17:05:57) | load 0.08, free 3134 MB, available 3261 MB, cached 0.2 GB, swap 0.0 GB (17:49:33) |
| workload time (1,000,000 rows: create, index, query) | load 0.26, free 1963 MB, available 3266 MB, cached 1.4 GB, swap 0.0 GB (16:14:00) | load 0.37, free 1882 MB, available 3315 MB, cached 1.6 GB, swap 0.0 GB (17:06:15) | load 0.28, free 1610 MB, available 3137 MB, cached 1.6 GB, swap 0.0 GB (17:49:52) |
| memory, highest while the workload ran | load 0.26, free 1963 MB, available 3266 MB, cached 1.4 GB, swap 0.0 GB (16:14:00) | load 0.37, free 1882 MB, available 3315 MB, cached 1.6 GB, swap 0.0 GB (17:06:15) | load 0.28, free 1610 MB, available 3137 MB, cached 1.6 GB, swap 0.0 GB (17:49:52) |
| memory, postgres idle after the workload | load 0.26, free 1963 MB, available 3266 MB, cached 1.4 GB, swap 0.0 GB (16:14:00) | load 0.37, free 1893 MB, available 3327 MB, cached 1.6 GB, swap 0.0 GB (17:06:15) | load 0.28, free 1610 MB, available 3137 MB, cached 1.6 GB, swap 0.0 GB (17:49:52) |
| memory 0 s after the container was removed | load 0.26, free 3213 MB, available 3349 MB, cached 0.3 GB, swap 0.0 GB (16:14:00) | load 0.37, free 2053 MB, available 3387 MB, cached 1.4 GB, swap 0.0 GB (17:06:15) | load 0.28, free 2917 MB, available 3277 MB, cached 0.5 GB, swap 0.0 GB (17:49:52) |
| memory 15 s after the container was removed | load 0.2, free 3249 MB, available 3388 MB, cached 0.3 GB, swap 0.0 GB (16:14:15) | load 0.36, free 3139 MB, available 3410 MB, cached 0.4 GB, swap 0.0 GB (17:06:30) | load 0.22, free 2920 MB, available 3280 MB, cached 0.5 GB, swap 0.0 GB (17:50:07) |
| memory 30 s after the container was removed | load 0.16, free 3258 MB, available 3397 MB, cached 0.3 GB, swap 0.0 GB (16:14:30) | load 0.28, free 3134 MB, available 3405 MB, cached 0.4 GB, swap 0.0 GB (17:06:45) | load 0.17, free 2905 MB, available 3270 MB, cached 0.5 GB, swap 0.0 GB (17:50:22) |
| memory 60 s after the container was removed | load 0.09, free 3257 MB, available 3396 MB, cached 0.3 GB, swap 0.0 GB (16:15:00) | load 0.17, free 3134 MB, available 3405 MB, cached 0.4 GB, swap 0.0 GB (17:07:15) | load 0.1, free 2908 MB, available 3277 MB, cached 0.5 GB, swap 0.0 GB (17:50:52) |
| memory 120 s after the container was removed | load 0.03, free 3278 MB, available 3420 MB, cached 0.3 GB, swap 0.0 GB (16:16:01) | load 0.17, free 3137 MB, available 3411 MB, cached 0.4 GB, swap 0.0 GB (17:08:15) | load 0.08, free 2943 MB, available 3311 MB, cached 0.5 GB, swap 0.0 GB (17:51:52) |

</details>

Memory after the soak: see section 7 (footprint right after, and after the idle that follows).

## 4. Published ports

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.02 / 0.19 | 0.09 / 0.55 | 0.04 / 0.35 |
| section took | 206 s | 8 s | 6 s |
| connect to first byte (100 connections) | 0.04 ms (worst 0.09, ±0.00, n=100) | 0.18 ms (worst 0.24, ±0.01, n=100) | 0.15 ms (worst 0.19, ±0.01, n=100) |
| requests/s (2000 requests, a connection each, 8 at once) | 15,666.7 req/s (worst 13,964.8, ±387.3, n=10) | 13,035.7 req/s (worst 11,957.0, ±129.6, n=10) | 18,297.1 req/s (worst 16,813.1, ±446.5, n=10) |
| requests/s (8000 requests, a connection each, 8 client processes) | 54,193.6 req/s (worst 52,417.7, ±676.9, n=10) | 14,516.2 req/s (worst 14,456.0, ±27.2, n=10) | 25,935.1 req/s (worst 25,495.4, ±321.5, n=10) |
| 1024 MiB download through the port | 18,143.7 MB/s (worst 17,842.7, ±99.4, n=10) | 19,785.5 MB/s (worst 18,838.4, ±348.8, n=10) | 19,469.4 MB/s (worst 15,598.9, ±760.0, n=10) |
| first byte, container asleep (Doze only) | 33.1 ms (worst 40.8, ±5.49, n=10); phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep (Doze's dev.doze.sleep label) | not supported: no per-container sleep (Doze's dev.doze.sleep label) |
| first byte, container and agent asleep (Doze only) | 37.8 ms (worst 38.7, ±0.92, n=10); phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep | not supported: no per-container sleep |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| connect to first byte (100 connections) | load 0.02, free 2190 MB, available 3380 MB, cached 1.3 GB, swap 0.0 GB (16:16:37) | load 0.09, free 2037 MB, available 3358 MB, cached 1.4 GB, swap 0.0 GB (17:08:52) | load 0.12, free 1806 MB, available 3228 MB, cached 1.5 GB, swap 0.0 GB (17:52:28) |
| requests/s (2000 requests, a connection each, 8 at once) | load 0.02, free 2190 MB, available 3380 MB, cached 1.3 GB, swap 0.0 GB (16:16:37) | load 0.09, free 2036 MB, available 3357 MB, cached 1.4 GB, swap 0.0 GB (17:08:52) | load 0.12, free 1806 MB, available 3227 MB, cached 1.5 GB, swap 0.0 GB (17:52:28) |
| requests/s (8000 requests, a connection each, 8 client processes) | load 0.02, free 2172 MB, available 3364 MB, cached 1.3 GB, swap 0.0 GB (16:16:38) | load 0.17, free 1790 MB, available 3112 MB, cached 1.4 GB, swap 0.0 GB (17:08:53) | load 0.12, free 1793 MB, available 3218 MB, cached 1.5 GB, swap 0.0 GB (17:52:29) |
| 1024 MiB download through the port | load 0.02, free 2129 MB, available 3332 MB, cached 1.3 GB, swap 0.0 GB (16:16:40) | load 0.55, free 1674 MB, available 3007 MB, cached 1.4 GB, swap 0.0 GB (17:08:59) | load 0.12, free 1744 MB, available 3185 MB, cached 1.5 GB, swap 0.0 GB (17:52:33) |
| first byte, container asleep (Doze only) | load 0.02, free 3211 MB, available 3370 MB, cached 0.3 GB, swap 0.0 GB (16:16:41) | - | - |
| first byte, container and agent asleep (Doze only) | load 0.04, free 3227 MB, available 3388 MB, cached 0.3 GB, swap 0.0 GB (16:18:21) | - | - |

</details>

## 5. Files

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.12 / 0.6 | 0.38 / 0.62 | 0.21 / 0.54 |
| section took | 22 s | 21 s | 24 s |
| copy 20,000 files bind -> volume (once) | 1,661.1 ms | 1,363.3 ms | 1,328.7 ms |
| bind mount: stat walk of 20,000 files | 73.9 ms (worst 78.7, ±0.92, n=10) | 74.0 ms (worst 81.5, ±0.59, n=10) | 83.2 ms (worst 85.3, ±0.68, n=10) |
| bind mount: read 20,000 files | 88.7 ms (worst 93.4, ±1.13, n=10) | 89.3 ms (worst 94.4, ±1.88, n=10) | 98.4 ms (worst 100.3, ±0.44, n=10) |
| bind mount: write 5,000 small files | 42.9 ms (worst 48.5, ±0.54, n=10) | 43.0 ms (worst 45.9, ±0.70, n=10) | 44.5 ms (worst 45.4, ±0.33, n=10) |
| bind mount: 1024 MiB sequential write (fsync) | 4,347.9 MiB/s (worst 1,391.8, ±966.0, n=10) | 4,428.8 MiB/s (worst 2,491.5, ±130.0, n=10) | 5,294.1 MiB/s (worst 2,503.0, ±1,126.2, n=10) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | 33,881.8 MiB/s (worst 26,240.3, ±161.6, n=10) | 33,899.7 MiB/s (worst 22,831.4, ±170.7, n=10) | 33,761.2 MiB/s (worst 30,047.3, ±275.3, n=10) |
| named volume: stat walk of 20,000 files | 73.0 ms (worst 74.2, ±0.98, n=10) | 72.4 ms (worst 84.4, ±0.44, n=10) | 82.2 ms (worst 86.9, ±0.70, n=10) |
| named volume: read 20,000 files | 86.9 ms (worst 90.3, ±0.74, n=10) | 88.5 ms (worst 94.9, ±0.87, n=10) | 97.5 ms (worst 100.5, ±0.99, n=10) |
| named volume: write 5,000 small files | 42.6 ms (worst 44.8, ±1.08, n=10) | 42.2 ms (worst 43.6, ±0.53, n=10) | 43.0 ms (worst 44.8, ±0.25, n=10) |
| named volume: 1024 MiB sequential write (fsync) | 4,582.7 MiB/s (worst 4,068.5, ±259.3, n=10) | 5,811.4 MiB/s (worst 4,492.8, ±925.9, n=10) | 4,618.4 MiB/s (worst 4,301.6, ±225.8, n=10) |
| named volume: 1024 MiB sequential read (just written: may be cached) | 34,044.3 MiB/s (worst 33,713.8, ±51.1, n=10) | 33,930.4 MiB/s (worst 33,039.5, ±72.8, n=10) | 33,946.0 MiB/s (worst 32,638.0, ±100.2, n=10) |
| container layer: stat walk of 20,000 files | 79.5 ms (worst 83.9, ±0.31, n=10) | 79.0 ms (worst 85.1, ±1.31, n=10) | 88.3 ms (worst 93.2, ±0.82, n=10) |
| container layer: read 20,000 files | 96.4 ms (worst 104.2, ±1.33, n=10) | 97.7 ms (worst 106.0, ±2.29, n=10) | 106.6 ms (worst 113.8, ±1.09, n=10) |
| container layer: write 5,000 small files | 53.5 ms (worst 55.4, ±0.49, n=10) | 53.7 ms (worst 55.5, ±0.58, n=10) | 57.0 ms (worst 59.6, ±0.42, n=10) |
| container layer: 1024 MiB sequential write (fsync) | 5,881.9 MiB/s (worst 4,339.6, ±1,380.6, n=10) | 5,863.1 MiB/s (worst 4,217.7, ±1,269.2, n=10) | 4,746.0 MiB/s (worst 4,184.5, ±436.7, n=10) |
| container layer: 1024 MiB sequential read (just written: may be cached) | 34,007.7 MiB/s (worst 33,780.9, ±82.3, n=10) | 33,979.4 MiB/s (worst 33,729.5, ±98.7, n=10) | 34,053.0 MiB/s (worst 33,974.6, ±57.1, n=10) |
| bind mount: git status, 15,000 files | 11.4 ms (worst 19.1, ±0.30, n=10); the first run refreshes the index (stat data differ from the host's) | 11.2 ms (worst 15.1, ±0.80, n=10); the first run refreshes the index (stat data differ from the host's) | 14.8 ms (worst 19.4, ±0.25, n=10); the first run refreshes the index (stat data differ from the host's) |
| named volume: git status, 15,000 files | 12.2 ms (worst 59.6, ±0.80, n=10); the first run refreshes the index (stat data differ from the host's) | 11.7 ms (worst 59.3, ±0.72, n=10); the first run refreshes the index (stat data differ from the host's) | 14.9 ms (worst 70.2, ±0.45, n=10); the first run refreshes the index (stat data differ from the host's) |
| container layer: git status, 15,000 files | 12.4 ms (worst 68.5, ±0.51, n=10); the first run refreshes the index (stat data differ from the host's) | 12.1 ms (worst 68.4, ±0.69, n=10); the first run refreshes the index (stat data differ from the host's) | 16.1 ms (worst 77.9, ±0.84, n=10); the first run refreshes the index (stat data differ from the host's) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| copy 20,000 files bind -> volume (once) | load 0.11, free 2996 MB, available 3322 MB, cached 0.3 GB, swap 0.0 GB (16:20:40) | load 0.35, free 2730 MB, available 3285 MB, cached 0.6 GB, swap 0.0 GB (17:09:40) | load 0.19, free 2567 MB, available 3221 MB, cached 0.6 GB, swap 0.0 GB (17:53:11) |
| bind mount: stat walk of 20,000 files | load 0.18, free 2710 MB, available 3260 MB, cached 0.5 GB, swap 0.0 GB (16:20:43) | load 0.4, free 2370 MB, available 3187 MB, cached 0.7 GB, swap 0.0 GB (17:09:42) | load 0.26, free 2192 MB, available 3109 MB, cached 0.8 GB, swap 0.0 GB (17:53:14) |
| bind mount: read 20,000 files | load 0.18, free 2710 MB, available 3260 MB, cached 0.5 GB, swap 0.0 GB (16:20:43) | load 0.4, free 2370 MB, available 3187 MB, cached 0.7 GB, swap 0.0 GB (17:09:42) | load 0.26, free 2192 MB, available 3109 MB, cached 0.8 GB, swap 0.0 GB (17:53:14) |
| bind mount: write 5,000 small files | load 0.18, free 2710 MB, available 3260 MB, cached 0.5 GB, swap 0.0 GB (16:20:43) | load 0.4, free 2370 MB, available 3187 MB, cached 0.7 GB, swap 0.0 GB (17:09:42) | load 0.26, free 2192 MB, available 3109 MB, cached 0.8 GB, swap 0.0 GB (17:53:14) |
| bind mount: 1024 MiB sequential write (fsync) | load 0.25, free 2737 MB, available 3292 MB, cached 0.5 GB, swap 0.0 GB (16:20:47) | load 0.4, free 2442 MB, available 3265 MB, cached 0.7 GB, swap 0.0 GB (17:09:47) | load 0.32, free 2257 MB, available 3179 MB, cached 0.8 GB, swap 0.0 GB (17:53:18) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | load 0.25, free 2737 MB, available 3292 MB, cached 0.5 GB, swap 0.0 GB (16:20:47) | load 0.4, free 2442 MB, available 3265 MB, cached 0.7 GB, swap 0.0 GB (17:09:47) | load 0.32, free 2257 MB, available 3179 MB, cached 0.8 GB, swap 0.0 GB (17:53:18) |
| named volume: stat walk of 20,000 files | load 0.25, free 2679 MB, available 3234 MB, cached 0.5 GB, swap 0.0 GB (16:20:49) | load 0.45, free 2389 MB, available 3212 MB, cached 0.7 GB, swap 0.0 GB (17:09:49) | load 0.32, free 2178 MB, available 3100 MB, cached 0.8 GB, swap 0.0 GB (17:53:20) |
| named volume: read 20,000 files | load 0.25, free 2679 MB, available 3234 MB, cached 0.5 GB, swap 0.0 GB (16:20:49) | load 0.45, free 2389 MB, available 3212 MB, cached 0.7 GB, swap 0.0 GB (17:09:49) | load 0.32, free 2178 MB, available 3100 MB, cached 0.8 GB, swap 0.0 GB (17:53:20) |
| named volume: write 5,000 small files | load 0.25, free 2679 MB, available 3234 MB, cached 0.5 GB, swap 0.0 GB (16:20:49) | load 0.45, free 2389 MB, available 3212 MB, cached 0.7 GB, swap 0.0 GB (17:09:49) | load 0.32, free 2178 MB, available 3100 MB, cached 0.8 GB, swap 0.0 GB (17:53:20) |
| named volume: 1024 MiB sequential write (fsync) | load 0.31, free 2733 MB, available 3290 MB, cached 0.5 GB, swap 0.0 GB (16:20:53) | load 0.45, free 2428 MB, available 3253 MB, cached 0.7 GB, swap 0.0 GB (17:09:52) | load 0.45, free 2207 MB, available 3132 MB, cached 0.8 GB, swap 0.0 GB (17:53:24) |
| named volume: 1024 MiB sequential read (just written: may be cached) | load 0.31, free 2733 MB, available 3290 MB, cached 0.5 GB, swap 0.0 GB (16:20:53) | load 0.45, free 2428 MB, available 3253 MB, cached 0.7 GB, swap 0.0 GB (17:09:52) | load 0.45, free 2207 MB, available 3132 MB, cached 0.8 GB, swap 0.0 GB (17:53:24) |
| container layer: stat walk of 20,000 files | load 0.31, free 2640 MB, available 3197 MB, cached 0.5 GB, swap 0.0 GB (16:20:55) | load 0.5, free 2361 MB, available 3186 MB, cached 0.7 GB, swap 0.0 GB (17:09:54) | load 0.45, free 2165 MB, available 3090 MB, cached 0.8 GB, swap 0.0 GB (17:53:27) |
| container layer: read 20,000 files | load 0.31, free 2640 MB, available 3197 MB, cached 0.5 GB, swap 0.0 GB (16:20:55) | load 0.5, free 2361 MB, available 3186 MB, cached 0.7 GB, swap 0.0 GB (17:09:54) | load 0.45, free 2165 MB, available 3090 MB, cached 0.8 GB, swap 0.0 GB (17:53:27) |
| container layer: write 5,000 small files | load 0.31, free 2640 MB, available 3197 MB, cached 0.5 GB, swap 0.0 GB (16:20:55) | load 0.5, free 2361 MB, available 3186 MB, cached 0.7 GB, swap 0.0 GB (17:09:54) | load 0.45, free 2165 MB, available 3090 MB, cached 0.8 GB, swap 0.0 GB (17:53:27) |
| container layer: 1024 MiB sequential write (fsync) | load 0.6, free 2715 MB, available 3274 MB, cached 0.5 GB, swap 0.0 GB (16:20:59) | load 0.62, free 2425 MB, available 3251 MB, cached 0.7 GB, swap 0.0 GB (17:09:58) | load 0.5, free 2232 MB, available 3158 MB, cached 0.8 GB, swap 0.0 GB (17:53:31) |
| container layer: 1024 MiB sequential read (just written: may be cached) | load 0.6, free 2715 MB, available 3274 MB, cached 0.5 GB, swap 0.0 GB (16:20:59) | load 0.62, free 2425 MB, available 3251 MB, cached 0.7 GB, swap 0.0 GB (17:09:58) | load 0.5, free 2232 MB, available 3158 MB, cached 0.8 GB, swap 0.0 GB (17:53:31) |
| bind mount: git status, 15,000 files | load 0.6, free 2550 MB, available 3253 MB, cached 0.6 GB, swap 0.0 GB (16:21:00) | load 0.62, free 2282 MB, available 3246 MB, cached 0.8 GB, swap 0.0 GB (17:09:59) | load 0.5, free 2125 MB, available 3188 MB, cached 0.9 GB, swap 0.0 GB (17:53:32) |
| named volume: git status, 15,000 files | load 0.6, free 2519 MB, available 3227 MB, cached 0.6 GB, swap 0.0 GB (16:21:00) | load 0.62, free 2252 MB, available 3222 MB, cached 0.8 GB, swap 0.0 GB (17:09:59) | load 0.5, free 2034 MB, available 3104 MB, cached 0.9 GB, swap 0.0 GB (17:53:33) |
| container layer: git status, 15,000 files | load 0.6, free 2520 MB, available 3229 MB, cached 0.6 GB, swap 0.0 GB (16:21:00) | load 0.62, free 2245 MB, available 3216 MB, cached 0.8 GB, swap 0.0 GB (17:09:59) | load 0.54, free 2079 MB, available 3150 MB, cached 0.9 GB, swap 0.0 GB (17:53:33) |

</details>

## 6. Network between containers

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.33 / 0.23 | 0.34 / 0.16 | 0.3 / 0.14 |
| section took | 44 s | 44 s | 44 s |
| ping round trip by name (average of 20) | 0.14 ms (worst 0.20, ±0.01, n=10) | 0.11 ms (worst 0.12, ±0.01, n=10) | 0.11 ms (worst 0.14, ±0.01, n=10) |
| TCP throughput, 1024 MiB container to container | 6,229.7 MB/s (worst 6,002.7, ±108.5, n=10) | 6,618.6 MB/s (worst 6,457.7, ±119.5, n=10) | 6,538.4 MB/s (worst 6,420.2, ±68.4, n=10) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| ping round trip by name (average of 20) | load 0.31, free 2797 MB, available 3277 MB, cached 0.4 GB, swap 0.0 GB (16:21:39) | load 0.31, free 2517 MB, available 3272 MB, cached 0.7 GB, swap 0.0 GB (17:10:38) | load 0.27, free 2375 MB, available 3218 MB, cached 0.7 GB, swap 0.0 GB (17:54:15) |
| TCP throughput, 1024 MiB container to container | load 0.23, free 2832 MB, available 3311 MB, cached 0.4 GB, swap 0.0 GB (16:22:19) | load 0.16, free 2564 MB, available 3320 MB, cached 0.7 GB, swap 0.0 GB (17:11:17) | load 0.14, free 2387 MB, available 3231 MB, cached 0.7 GB, swap 0.0 GB (17:54:55) |

</details>

## 7. Soak

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.13 / 0.08 | 0.24 / 0.21 | 0.08 / 0.19 |
| section took | 122 s | 123 s | 128 s |
| memory before | 8.50 MB; engine processes 8.5 MB (daemon 6.5, agent 2.0), containers 0 MB (0 cgroups) | 8.10 MB; engine processes 7.2 MB (daemon 6.5, agent 0.7), containers 0.9 MB (1 cgroups) | 199.2 MB; engine processes 199.2 MB (containerd 82.3, dockerd 116.9), containers 0 MB (0 cgroups) |
| 200 runs, 8 at once: time per run | 95.4 ms (worst 154.9, ±16.1, n=200) | 101.7 ms (worst 143.3, ±9.09, n=200) | 324.1 ms (worst 506.4, ±29.9, n=200) |
| failures | 0 runs | 0 runs | 0 runs |
| runs per second | 83.4 runs/s | 76.7 runs/s | 24.0 runs/s |
| memory right after | 8.90 MB; engine processes 8.9 MB (daemon 6.9, agent 2.0), containers 0 MB (0 cgroups) | 7.50 MB; engine processes 6.6 MB (daemon 5.8, agent 0.8), containers 0.9 MB (1 cgroups) | 252.0 MB; engine processes 252.0 MB (containerd 94.7, dockerd 157.3), containers 0 MB (0 cgroups) |
| memory after 120 s idle | 8.90 MB; agent awake; engine processes 8.9 MB (daemon 6.9, agent 2.0), containers 0 MB (0 cgroups) | 7.50 MB; agent awake; engine processes 6.6 MB (daemon 5.8, agent 0.8), containers 0.9 MB (1 cgroups | 243.6 MB; agent awake (never sleeps); engine processes 243.6 MB (containerd 86.2, dockerd 157.4), co |
| containers left over | 0 containers | 0 containers | 0 containers |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| memory before | load 0.12, free 3359 MB, available 3369 MB, cached 0.1 GB, swap 0.0 GB (16:22:57) | load 0.24, free 3306 MB, available 3356 MB, cached 0.2 GB, swap 0.0 GB (17:11:56) | load 0.07, free 3162 MB, available 3283 MB, cached 0.2 GB, swap 0.0 GB (17:55:34) |
| 200 runs, 8 at once: time per run | load 0.12, free 3234 MB, available 3284 MB, cached 0.2 GB, swap 0.0 GB (16:22:59) | load 1.58, free 3283 MB, available 3364 MB, cached 0.2 GB, swap 0.0 GB (17:11:58) | load 1.19, free 2987 MB, available 3198 MB, cached 0.3 GB, swap 0.0 GB (17:55:42) |
| failures | load 0.12, free 3234 MB, available 3284 MB, cached 0.2 GB, swap 0.0 GB (16:22:59) | load 1.58, free 3283 MB, available 3364 MB, cached 0.2 GB, swap 0.0 GB (17:11:58) | load 1.19, free 2987 MB, available 3198 MB, cached 0.3 GB, swap 0.0 GB (17:55:42) |
| runs per second | load 0.12, free 3234 MB, available 3284 MB, cached 0.2 GB, swap 0.0 GB (16:22:59) | load 1.58, free 3283 MB, available 3364 MB, cached 0.2 GB, swap 0.0 GB (17:11:58) | load 1.19, free 2987 MB, available 3198 MB, cached 0.3 GB, swap 0.0 GB (17:55:42) |
| memory right after | load 0.12, free 3234 MB, available 3284 MB, cached 0.2 GB, swap 0.0 GB (16:22:59) | load 1.58, free 3281 MB, available 3362 MB, cached 0.2 GB, swap 0.0 GB (17:11:58) | load 1.19, free 2987 MB, available 3198 MB, cached 0.3 GB, swap 0.0 GB (17:55:42) |
| memory after 120 s idle | load 0.08, free 3352 MB, available 3405 MB, cached 0.2 GB, swap 0.0 GB (16:24:59) | load 0.21, free 3306 MB, available 3391 MB, cached 0.2 GB, swap 0.0 GB (17:13:58) | load 0.19, free 3012 MB, available 3224 MB, cached 0.3 GB, swap 0.0 GB (17:57:42) |
| containers left over | load 0.08, free 3354 MB, available 3408 MB, cached 0.2 GB, swap 0.0 GB (16:24:59) | load 0.21, free 3305 MB, available 3390 MB, cached 0.2 GB, swap 0.0 GB (17:13:58) | load 0.19, free 3026 MB, available 3238 MB, cached 0.3 GB, swap 0.0 GB (17:57:42) |

</details>

## 8. Correctness

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.04 / 0.95 | 0.13 / 0.04 | 0.1 / 0.26 |
| section took | 49 s | 198 s | 58 s |
| S2 battery: steps passed | 27 steps; of 28 | 24 steps; of 28 | 26 steps; of 28 |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| S2 battery: steps passed | load 1.03, free 2759 MB, available 3280 MB, cached 0.6 GB, swap 0.0 GB (16:26:18) | load 0.04, free 2619 MB, available 3249 MB, cached 0.7 GB, swap 0.0 GB (17:17:46) | load 0.2, free 2504 MB, available 3187 MB, cached 0.8 GB, swap 0.0 GB (17:59:08) |

</details>

### The S2 battery, per step

| step | doze | kiri | dockerd |
|---|---|---|---|
| basics | pass | pass | pass |
| pull | pass | pass | pass |
| run-detached-everything | pass | pass | pass |
| run-tty | pass | pass | pass |
| run-stdin | pass | pass | pass |
| run-pty-interactive | pass | pass | pass |
| run-hardened | pass | pass | pass |
| run-privileged | pass | pass | pass |
| networks | pass | pass | pass |
| exec | pass | pass | pass |
| logs | pass | pass | pass |
| attach | pass | pass | pass |
| inspect-and-stats | pass | pass | pass |
| lifecycle | pass | pass | pass |
| cp | pass | pass | pass |
| image-ops | pass | pass | pass |
| image-ops-tag-history | pass | pass | pass |
| volumes | pass | pass | pass |
| events | pass | pass | pass |
| build-legacy | pass | FAIL:  / docker build --label dev.doze.h2h=1 -t h2h-s2/legacy:1 /home/srini.gue -> rc 1: failed  | FAIL:  / docker build --label dev.doze.h2h=1 -t h2h-s2/legacy:1 /home/srini.gue -> rc 1: the --m |
| build-buildkit-docker-driver | pass | FAIL:  / docker buildx build --load -t h2h-s2/bk:1 /home/srini.guest/e0/h2h/../ -> rc 1: ERROR:  | pass |
| build-output-local | pass | FAIL:  / docker buildx build --output type=local,dest=/home/srini.guest/e0/h2h/ -> rc 1: ERROR:  | pass |
| buildx-container-driver | pass | pass | pass |
| registry-push | pass | pass | pass |
| compose-up | pass | pass | pass |
| compose-run-profile | pass | pass | pass |
| compose-down | pass | pass | pass |
| testcontainers | n/a | n/a | n/a |

### Differential: 20 docker CLI commands, against dockerd (Moby, the host's Docker)

| case | doze | kiri | dockerd |
|---|---|---|---|
| run --rm echo | same | same | same |
| exit code 3 with out and err | same | same | same |
| exit 127 no such program | same | same | same |
| exit 126 not executable | same | same | same |
| exit 125 refused (--memory 1k) | same | same | same |
| exit 137 killed | same | same | same |
| stop without init: 137 | same | same | same |
| --name conflict | same | same | same |
| -e -w -u --entrypoint | same | same | same |
| --read-only | same | same | same |
| --tmpfs | same | same | same |
| -v named volume kept | same | same | same |
| --memory --cpus in the cgroup | same | same | same |
| --restart on-failure:2 | same | same | same |
| stdin piping | same | same | same |
| 1 MB through stdin | same | same | same |
| interleaved out/err | same | same | same |
| exec env, dir, user, exit, stdin | same | same | same |
| logs of a stopped container | same | same | same |
| what is not there | same | same | same |
| **same as Moby** | 20 of 20 | 20 of 20 | 20 of 20 |

## 9. Images and disk

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.53 / 0.34 | 0.02 / 0.01 | 0.15 / 0.42 |
| section took | 45 s | 43 s | 60 s |
| pull postgres:16, cold image cache | 14,476.5 ms (worst 15,280.5, ±51.2, n=3); from public.ecr.aws: the registry and the network are in this number | 13,805.2 ms (worst 14,760.6, ±202.3, n=3); from public.ecr.aws: the registry and the network are in this number | 18,449.6 ms (worst 18,590.5, ±140.9, n=3); from public.ecr.aws: the registry and the network are in this number |
| first run of postgres:16 after the pull (postgres --version) | 46.2 ms (worst 78.1, ±1.10, n=3) | 25.8 ms (worst 33.7, ±0.84, n=3) | 203.7 ms (worst 208.4, ±4.68, n=3) |
| disk used on the host (du, allocated), images of the run present | 2,149.6 MB; /var/lib/doze-containers | 2,444.7 MB; /var/lib/kiri-h2h, /var/lib/kiri | 1,996.5 MB; /var/lib/docker, /var/lib/containerd |
| install size on the host | 8.60 MB | 7.50 MB | 140.2 MB |
| docker system df | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          14        1         2.006GB   1.651GB (82%) / Containers      1         1         0B | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          9         1         1.779GB   1.54GB (86%) / Containers      2         2         163 | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          11        0         2.089GB   4.672MB (0%) / Containers      0         0         0B  |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| pull postgres:16, cold image cache | load 0.34, free 2047 MB, available 3235 MB, cached 1.2 GB, swap 0.0 GB (16:27:45) | load 0.01, free 2452 MB, available 3285 MB, cached 0.9 GB, swap 0.0 GB (17:19:11) | load 0.42, free 1613 MB, available 2989 MB, cached 1.4 GB, swap 0.0 GB (18:00:52) |
| first run of postgres:16 after the pull (postgres --version) | load 0.34, free 2047 MB, available 3235 MB, cached 1.2 GB, swap 0.0 GB (16:27:45) | load 0.01, free 2452 MB, available 3285 MB, cached 0.9 GB, swap 0.0 GB (17:19:11) | load 0.42, free 1613 MB, available 2989 MB, cached 1.4 GB, swap 0.0 GB (18:00:52) |
| disk used on the host (du, allocated), images of the run present | load 0.34, free 2048 MB, available 3236 MB, cached 1.2 GB, swap 0.0 GB (16:27:45) | load 0.01, free 2429 MB, available 3265 MB, cached 0.9 GB, swap 0.0 GB (17:19:11) | load 0.42, free 1548 MB, available 2959 MB, cached 1.4 GB, swap 0.0 GB (18:00:52) |
| install size on the host | load 0.34, free 2048 MB, available 3236 MB, cached 1.2 GB, swap 0.0 GB (16:27:45) | load 0.01, free 2429 MB, available 3265 MB, cached 0.9 GB, swap 0.0 GB (17:19:11) | load 0.42, free 1548 MB, available 2959 MB, cached 1.4 GB, swap 0.0 GB (18:00:52) |
| docker system df | - | - | - |

</details>

## Engine and agent starts and stops caused by this run

'requested' = the harness asked; 'observed' = the product's agent process (doze-guest, kiri-init) appeared or went (includes a product's own idle sleep and a wake by `docker run`); dockerd has no agent, so only its requested starts and stops. 'VM' in the columns means the agent. Times in `vm_events.json`.

| product | requested | observed VM starts | observed VM stops |
|---|---|---|---|
| doze | VM stop 21, VM wake 1, engine+VM start 1, engine+VM stop 11 | 5 | 5 |
| kiri | VM stop 11, VM wake 1, engine+VM start 1, engine+VM stop 11 | 9 | 9 |
| dockerd | engine start 11, engine stop 11 | 0 | 0 |

First event 2026-12-03 15:44:03, last 2026-12-03 18:00:55.
