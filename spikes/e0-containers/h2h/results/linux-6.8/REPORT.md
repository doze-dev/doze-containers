# Head-to-head: final

Every section ran with the machine idle (load below the threshold at its start and end, nothing else above 20% of a core) and names resolving.

Machine (Linux host): -, 4 cores, 3 GB, Ubuntu 24.04.4 LTS, kernel 6.8.0-151-generic (aarch64, apple); Docker version 29.1.3, build 29.1.3-0ubuntu3~24.04.2; Compose 2.40.3+ds1-0ubuntu1~24.04.1.

Each cell: median (worst, ± median absolute deviation, n runs). Memory on Linux: PSS of the product's processes (/proc/<pid>/smaps_rollup; Doze: daemon and agent; dockerd: dockerd, containerd, shims, docker-proxy; Kiri: kiri, kiri-init) plus memory.current of its containers' cgroups; each memory row's note gives the split. The agent (doze-guest, kiri-init) stands for the VM: 'agent stopped' is `dzc engine stop` (Doze), Kiri's sleep; dockerd never sleeps. CPU is utime+stime from /proc/<pid>/stat. Every row uses the docker CLI on each product's Docker API socket. Start rows through the timestamping proxy (`../idle/tsproxy.py` on CLOCK_MONOTONIC, about 1-2 ms) are split into the docker CLI's own launch and the engine's part (first connection to the last byte back). Every row records the host's load and memory (/proc/meminfo) beside it.

## Products

| | doze | kiri | dockerd |
|---|---|---|---|
| version | binaries sha256/16: {'doze-containersd': '6214c8a67fe3075e', 'doze-guest': '1cc2c4be685e8139', 'dzc': '65bbc9fbbe8f4a79'}; installed: {'doze-containersd': '2026-12-03 15:12', 'doze-guest': '2026-12-03 15:12', 'dzc': '2026-12-03 15:12'}; repository HEAD (read-only mount): ffbd92ebb; run as: systemd socket activation; drop-in `--inherit --idle-exit-secs never` for the run; source: spikes/e0-containe | version: ?; binaries sha256/16: {'kiri': 'b39ee76b8765f772', 'kiri-init': '2713efacd7ec66a4'}; run as: `/opt/kiri-h2h/kiri daemon` as root, env {}; socket /run/kiri-h2h/kiri.sock; data /var/lib/kiri-h2h; source: Kiri 0.2.2 Linux release | docker engine: 29.1.3; packages: containerd 2.2.1-0ubuntu1~24.04.4, docker.io 29.1.3-0ubuntu3~24.04.2, runc 1.3.4-0ubuntu1~24.04.1; containerd: containerd github.com/containerd/containerd/v2 2.2.1; runc: runc version 1.3.4-0ubuntu1~24.04.1; cgroup driver: systemd; source: the distribution's docker.io package; run as: systemd: docker.socket, docker.service, containerd.service |

## Doze against Kiri

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | Kiri | tolerance |
|---|---|---|---|---|
| WORSE | 2. cold: service stopped -> run exits: engine, first connect -> last byte | 38.5 ms (worst 46.7, ±2.96, n=10) | 24.7 ms (worst 31.7, ±2.17, n=10) | ±5.92 |
| WORSE | 3. memory before (engine up, nothing running) | 8.00 MB; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 4.90 MB; engine processes 4.9 MB (daemon 3.7, agent 1.2), containers 0 MB (0 cgroups) | ±0.49 |
| WORSE | 3. memory 0 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | ±0.52 |
| WORSE | 3. memory 15 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | ±0.52 |
| WORSE | 3. memory 30 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | ±0.52 |
| WORSE | 3. memory 60 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | ±0.52 |
| WORSE | 3. memory 120 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | ±0.52 |
| WORSE | 4. requests/s (2000 requests, a connection each, 8 at once) | 11,202.8 req/s (worst 9,667.2, ±66.1, n=10) | 14,843.5 req/s (worst 13,416.3, ±98.2, n=10) | ±742.2 |
| WORSE | 6. ping round trip by name (average of 20) | 0.14 ms (worst 0.15, ±0.00, n=10) | 0.11 ms (worst 0.12, ±0.00, n=10) | ±0.01 |
| WORSE | 7. memory right after | 8.80 MB; engine processes 8.8 MB (daemon 6.8, agent 2.0), containers 0 MB (0 cgroups) | 7.20 MB; engine processes 7.2 MB (daemon 5.9, agent 1.3), containers 0 MB (0 cgroups) | ±0.72 |
| WORSE | 7. memory after 120 s idle | 8.80 MB; agent awake; engine processes 8.8 MB (daemon 6.8, agent 2.0), containers 0 MB (0 cgroups) | 5.60 MB; agent asleep; engine processes 5.6 MB (daemon 5.6), containers 0 MB (0 cgroups) | ±0.56 |
| WORSE | 9. first run of postgres:16 after the pull (postgres --version) | 53.3 ms (worst 65.9, ±11.8, n=3) | 23.1 ms (worst 1,246.4, ±2.06, n=3) | ±23.5 |
| WORSE | 9. disk used on the host (du, allocated), images of the run present | 1,578.4 MB; /var/lib/doze-containers | 1,079.2 MB; /var/lib/kiri-h2h, /var/lib/kiri | ±107.9 |
| better | 1. memory, agent stopped | 5.80 MB; engine processes 5.8 MB (daemon 5.8), containers 0 MB (0 cgroups) | 9.80 MB; engine processes 9.8 MB (daemon 9.8), containers 0 MB (0 cgroups) | ±0.98 |
| better | 1. memory, engine up, nothing running, 60 s settle | 7.30 MB; agent awake at measurement; engine processes 7.3 MB (daemon 5.8, agent 1.5), containers 0  | 11.2 MB; agent awake at measurement; engine processes 11.2 MB (daemon 10.0, agent 1.2), containers  | ±1.12 |
| better | 1. CPU, idle 60 s (% of one core) | 0.02 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.13 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | ±0.01 |
| better | 2. warm: docker run --rm alpine true | 14.9 ms (worst 38.4, ±4.39, n=10) | 31.6 ms (worst 48.0, ±2.33, n=10) | ±8.78 |
| better | 2. warm: docker run --rm alpine true: engine, first connect -> last byte | 9.55 ms (worst 32.3, ±4.76, n=10) | 24.8 ms (worst 41.2, ±2.23, n=10) | ±9.53 |
| better | 2. after 120 s idle | 29.7 ms (worst 31.4, ±1.62, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 41.5 ms (worst 43.3, ±1.24, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | ±3.25 |
| better | 2. after 120 s idle: engine, first connect -> last byte | 12.4 ms (worst 16.0, ±0.66, n=10) | 24.0 ms (worst 28.8, ±1.59, n=10) | ±3.18 |
| better | 2. cold: agent stopped -> run exits | 33.7 ms (worst 36.1, ±0.89, n=10); the run wakes the VM itself | 40.7 ms (worst 46.5, ±2.77, n=10); the run wakes the VM itself | ±5.54 |
| better | 2. cold: service stopped -> run exits | 54.9 ms (worst 63.8, ±3.02, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socke | 149.2 ms (worst 158.6, ±5.14, n=10); the daemon stopped; timed from `kiri daemon` (nice 0) to its socket answe | ±10.3 |
| better | 4. connect to first byte (100 connections) | 0.04 ms (worst 0.07, ±0.00, n=100) | 0.16 ms (worst 0.28, ±0.01, n=100) | ±0.02 |
| better | 4. requests/s (8000 requests, a connection each, 8 client processes) | 62,970.6 req/s (worst 60,300.1, ±1,582.8, n=10) | 17,688.7 req/s (worst 17,327.3, ±98.8, n=10) | ±3,165.6 |
| better | 5. bind mount: stat walk of 20,000 files | 53.3 ms (worst 58.7, ±0.87, n=10) | 56.3 ms (worst 58.3, ±1.30, n=10) | ±2.82 |
| better | 7. 200 runs, 8 at once: time per run | 116.1 ms (worst 179.1, ±17.6, n=200) | 183.3 ms (worst 253.2, ±21.4, n=200) | ±42.9 |
| better | 7. runs per second | 72.2 runs/s | 43.7 runs/s | ±4.37 |
| equal | 1. processes, agent stopped (count) | 1 processes; daemon 3508 | 1 processes; daemon 22884 | ±0.00 |
| equal | 1. processes, engine up, nothing running (count) | 2 processes; daemon 3508, agent 3670 | 2 processes; daemon 22884, agent 23175 | ±0.00 |
| equal | 2. warm: docker run --rm alpine true: CLI launch -> first connect | 4.14 ms (worst 4.58, ±0.10, n=10) | 4.69 ms (worst 5.36, ±0.33, n=10) | ±0.66 |
| equal | 2. after 30 s idle | 27.6 ms (worst 31.2, ±1.90, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 28.0 ms (worst 30.9, ±0.64, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | ±3.80 |
| equal | 2. after 30 s idle: CLI launch -> first connect | 13.2 ms (worst 14.5, ±0.81, n=10) | 13.8 ms (worst 14.7, ±0.71, n=10) | ±1.61 |
| equal | 2. after 30 s idle: engine, first connect -> last byte | 11.8 ms (worst 14.8, ±0.80, n=10) | 10.8 ms (worst 13.2, ±0.72, n=10) | ±1.61 |
| equal | 2. after 120 s idle: CLI launch -> first connect | 13.7 ms (worst 15.3, ±0.27, n=10) | 14.3 ms (worst 15.2, ±0.39, n=10) | ±0.79 |
| equal | 2. cold: agent stopped -> run exits: CLI launch -> first connect | 14.3 ms (worst 15.2, ±0.28, n=10) | 14.1 ms (worst 14.7, ±0.35, n=10) | ±0.70 |
| equal | 2. cold: agent stopped -> run exits: engine, first connect -> last byte | 17.9 ms (worst 19.7, ±0.85, n=10) | 25.2 ms (worst 31.1, ±3.80, n=10) | ±7.61 |
| equal | 2. cold: service stopped -> run exits: CLI launch -> first connect | 13.9 ms (worst 14.5, ±0.35, n=10) | 12.9 ms (worst 14.2, ±0.62, n=10) | ±1.23 |
| equal | 3. workload time (1,000,000 rows: create, index, query) | 1,649.1 ms (worst 1,733.5, ±22.5, n=10) | 1,592.6 ms (worst 1,701.9, ±9.72, n=10) | ±79.6 |
| equal | 3. memory, highest while the workload ran | 1,123.1 MB (worst 1,362.0, ±238.8, n=10); the highest: engine processes 8.2 MB (daemon 6.2, agent 2.0), contai | 1,119.7 MB (worst 1,359.0, ±239.2, n=10); the highest: engine processes 5.2 MB (daemon 4.0, agent 1.2), contai | ±478.4 |
| equal | 3. memory, postgres idle after the workload | 1,361.6 MB; engine processes 8.2 MB (daemon 6.2, agent 2.0), containers 1353.4 MB (1 cgroups) | 1,359.0 MB; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 1353.8 MB (1 cgroups) | ±135.9 |
| equal | 4. 1024 MiB download through the port | 23,111.0 MB/s (worst 22,324.8, ±184.3, n=10) | 23,877.1 MB/s (worst 9,242.6, ±534.2, n=10) | ±1,193.9 |
| equal | 5. bind mount: read 20,000 files | 58.3 ms (worst 61.5, ±0.83, n=10) | 60.1 ms (worst 61.3, ±0.57, n=10) | ±3.01 |
| equal | 5. bind mount: write 5,000 small files | 31.9 ms (worst 33.0, ±0.68, n=10) | 31.5 ms (worst 32.5, ±0.24, n=10) | ±1.58 |
| equal | 5. bind mount: 1024 MiB sequential write (fsync) | 3,025.2 MiB/s (worst 2,349.4, ±136.2, n=10) | 3,018.4 MiB/s (worst 1,964.8, ±100.8, n=10) | ±272.4 |
| equal | 5. bind mount: 1024 MiB sequential read (just written: may be cached) | 33,875.7 MiB/s (worst 30,336.8, ±388.0, n=10) | 32,849.8 MiB/s (worst 30,329.7, ±171.9, n=10) | ±1,642.5 |
| equal | 5. named volume: stat walk of 20,000 files | 55.3 ms (worst 59.2, ±0.91, n=10) | 55.9 ms (worst 60.0, ±1.00, n=10) | ±2.80 |
| equal | 5. named volume: read 20,000 files | 60.2 ms (worst 62.5, ±0.84, n=10) | 60.9 ms (worst 64.0, ±0.77, n=10) | ±3.04 |
| equal | 5. named volume: write 5,000 small files | 31.8 ms (worst 33.0, ±0.64, n=10) | 31.7 ms (worst 32.9, ±0.24, n=10) | ±1.58 |
| equal | 5. named volume: 1024 MiB sequential write (fsync) | 3,232.9 MiB/s (worst 3,023.3, ±205.3, n=10) | 3,083.6 MiB/s (worst 2,900.6, ±29.4, n=10) | ±410.7 |
| equal | 5. named volume: 1024 MiB sequential read (just written: may be cached) | 33,038.9 MiB/s (worst 32,470.0, ±39.7, n=10) | 32,600.1 MiB/s (worst 31,920.9, ±225.9, n=10) | ±1,630.0 |
| equal | 5. container layer: stat walk of 20,000 files | 62.4 ms (worst 67.1, ±1.02, n=10) | 61.0 ms (worst 66.0, ±0.78, n=10) | ±3.05 |
| equal | 5. container layer: read 20,000 files | 68.7 ms (worst 76.4, ±0.81, n=10) | 68.0 ms (worst 76.2, ±1.85, n=10) | ±3.70 |
| equal | 5. container layer: write 5,000 small files | 40.0 ms (worst 41.7, ±0.32, n=10) | 40.2 ms (worst 40.9, ±0.38, n=10) | ±2.01 |
| equal | 5. container layer: 1024 MiB sequential write (fsync) | 3,131.9 MiB/s (worst 2,954.8, ±99.0, n=10) | 3,088.1 MiB/s (worst 3,013.7, ±32.2, n=10) | ±198.0 |
| equal | 5. container layer: 1024 MiB sequential read (just written: may be cached) | 32,755.4 MiB/s (worst 32,458.2, ±223.3, n=10) | 33,087.1 MiB/s (worst 32,649.7, ±251.3, n=10) | ±1,654.4 |
| equal | 5. bind mount: git status, 15,000 files | 9.87 ms (worst 51.3, ±0.25, n=10); the first run refreshes the index (stat data differ from the host's) | 9.87 ms (worst 11.9, ±0.48, n=10); the first run refreshes the index (stat data differ from the host's) | ±0.97 |
| equal | 5. named volume: git status, 15,000 files | 9.04 ms (worst 45.5, ±0.41, n=10); the first run refreshes the index (stat data differ from the host's) | 9.61 ms (worst 49.1, ±0.78, n=10); the first run refreshes the index (stat data differ from the host's) | ±1.55 |
| equal | 5. container layer: git status, 15,000 files | 11.5 ms (worst 54.7, ±0.36, n=10); the first run refreshes the index (stat data differ from the host's) | 11.4 ms (worst 53.3, ±0.25, n=10); the first run refreshes the index (stat data differ from the host's) | ±0.72 |
| equal | 6. TCP throughput, 1024 MiB container to container | 7,781.4 MB/s (worst 7,660.8, ±100.5, n=10) | 7,967.3 MB/s (worst 7,604.4, ±120.2, n=10) | ±398.4 |
| equal | 7. memory before | 8.40 MB; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 7.90 MB; engine processes 7.9 MB (daemon 6.6, agent 1.3), containers 0 MB (0 cgroups) | ±0.79 |
| equal | 7. failures | 0 runs | 0 runs | ±0.00 |
| equal | 7. containers left over | 0 containers | 0 containers | ±0.00 |
| equal | 8. S2 battery: steps passed | 27 steps; of 28 | 27 steps; of 28 | ±0.00 |
| equal | 8. differential: cases the same as Moby | 20 | 20 | exact |
| equal | 9. pull postgres:16, cold image cache | 14,421.9 ms (worst 14,846.2, ±148.2, n=3); from public.ecr.aws: the registry and the network are in this numbe | 13,839.3 ms (worst 14,426.2, ±274.1, n=3); from public.ecr.aws: the registry and the network are in this numbe | ±692.0 |
| Doze only | 4. first byte, container asleep (Doze only) | 20.9 ms (worst 27.7, ±1.89, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep (Doze's dev.doze.sleep label) |  |
| Doze only | 4. first byte, container and agent asleep (Doze only) | 30.2 ms (worst 39.4, ±0.54, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep |  |

## Doze against dockerd

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | dockerd | tolerance |
|---|---|---|---|---|
| WORSE | 4. requests/s (2000 requests, a connection each, 8 at once) | 11,202.8 req/s (worst 9,667.2, ±66.1, n=10) | 14,605.0 req/s (worst 13,430.2, ±282.9, n=10) | ±730.3 |
| better | 1. processes, agent stopped (count) | 1 processes; daemon 3508 | 2 processes; never sleeps: nothing was stopped; containerd 76694, dockerd 76717 | ±0.00 |
| better | 1. memory, agent stopped | 5.80 MB; engine processes 5.8 MB (daemon 5.8), containers 0 MB (0 cgroups) | 230.8 MB; never sleeps: nothing was stopped; engine processes 230.8 MB (containerd 58.4, dockerd 172 | ±23.1 |
| better | 1. memory, engine up, nothing running, 60 s settle | 7.30 MB; agent awake at measurement; engine processes 7.3 MB (daemon 5.8, agent 1.5), containers 0  | 230.8 MB; agent awake (never sleeps) at measurement; engine processes 230.8 MB (containerd 58.4, doc | ±23.1 |
| better | 1. CPU, idle 60 s (% of one core) | 0.02 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.12 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake (never sleeps) at | ±0.01 |
| better | 2. warm: docker run --rm alpine true | 14.9 ms (worst 38.4, ±4.39, n=10) | 119.1 ms (worst 136.0, ±8.30, n=10) | ±16.6 |
| better | 2. warm: docker run --rm alpine true: engine, first connect -> last byte | 9.55 ms (worst 32.3, ±4.76, n=10) | 112.8 ms (worst 130.3, ±8.54, n=10) | ±17.1 |
| better | 2. after 30 s idle | 27.6 ms (worst 31.2, ±1.90, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 149.2 ms (worst 161.3, ±5.80, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awak | ±11.6 |
| better | 2. after 30 s idle: engine, first connect -> last byte | 11.8 ms (worst 14.8, ±0.80, n=10) | 134.2 ms (worst 149.6, ±4.32, n=10) | ±8.65 |
| better | 2. after 120 s idle | 29.7 ms (worst 31.4, ±1.62, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 149.5 ms (worst 163.2, ±5.00, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awak | ±10.00 |
| better | 2. after 120 s idle: engine, first connect -> last byte | 12.4 ms (worst 16.0, ±0.66, n=10) | 134.4 ms (worst 147.9, ±4.89, n=10) | ±9.78 |
| better | 2. cold: service stopped -> run exits | 54.9 ms (worst 63.8, ±3.02, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socke | 479.0 ms (worst 498.3, ±12.9, n=10); `systemctl stop docker.service docker.socket containerd.service`, then `s | ±25.7 |
| better | 2. cold: service stopped -> run exits: engine, first connect -> last byte | 38.5 ms (worst 46.7, ±2.96, n=10) | 463.6 ms (worst 482.5, ±10.6, n=10) | ±23.2 |
| better | 3. memory before (engine up, nothing running) | 8.00 MB; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 127.7 MB; engine processes 127.7 MB (containerd 50.3, dockerd 77.4), containers 0 MB (0 cgroups) | ±12.8 |
| better | 3. memory 0 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 135.1 MB; agent awake (never sleeps); engine processes 135.1 MB (containerd 53.7, dockerd 81.4), con | ±13.5 |
| better | 3. memory 15 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 135.2 MB; agent awake (never sleeps); engine processes 135.2 MB (containerd 53.8, dockerd 81.4), con | ±13.5 |
| better | 3. memory 30 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 135.2 MB; agent awake (never sleeps); engine processes 135.2 MB (containerd 53.8, dockerd 81.4), con | ±13.5 |
| better | 3. memory 60 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 135.2 MB; agent awake (never sleeps); engine processes 135.2 MB (containerd 53.8, dockerd 81.4), con | ±13.5 |
| better | 3. memory 120 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 135.2 MB; agent awake (never sleeps); engine processes 135.2 MB (containerd 53.8, dockerd 81.4), con | ±13.5 |
| better | 4. connect to first byte (100 connections) | 0.04 ms (worst 0.07, ±0.00, n=100) | 0.13 ms (worst 0.17, ±0.01, n=100) | ±0.02 |
| better | 4. requests/s (8000 requests, a connection each, 8 client processes) | 62,970.6 req/s (worst 60,300.1, ±1,582.8, n=10) | 30,479.8 req/s (worst 29,992.6, ±184.6, n=10) | ±3,165.6 |
| better | 4. 1024 MiB download through the port | 23,111.0 MB/s (worst 22,324.8, ±184.3, n=10) | 20,845.9 MB/s (worst 20,277.5, ±242.2, n=10) | ±1,042.3 |
| better | 5. bind mount: stat walk of 20,000 files | 53.3 ms (worst 58.7, ±0.87, n=10) | 64.3 ms (worst 71.4, ±0.83, n=10) | ±3.21 |
| better | 5. bind mount: read 20,000 files | 58.3 ms (worst 61.5, ±0.83, n=10) | 68.3 ms (worst 71.2, ±0.53, n=10) | ±3.41 |
| better | 5. bind mount: write 5,000 small files | 31.9 ms (worst 33.0, ±0.68, n=10) | 34.0 ms (worst 37.9, ±0.39, n=10) | ±1.70 |
| better | 5. bind mount: 1024 MiB sequential read (just written: may be cached) | 33,875.7 MiB/s (worst 30,336.8, ±388.0, n=10) | 27,037.9 MiB/s (worst 17,401.2, ±182.7, n=10) | ±1,351.9 |
| better | 5. named volume: stat walk of 20,000 files | 55.3 ms (worst 59.2, ±0.91, n=10) | 64.5 ms (worst 71.6, ±0.98, n=10) | ±3.23 |
| better | 5. named volume: read 20,000 files | 60.2 ms (worst 62.5, ±0.84, n=10) | 68.2 ms (worst 78.5, ±0.64, n=10) | ±3.41 |
| better | 5. named volume: write 5,000 small files | 31.8 ms (worst 33.0, ±0.64, n=10) | 33.8 ms (worst 35.5, ±0.35, n=10) | ±1.69 |
| better | 5. named volume: 1024 MiB sequential read (just written: may be cached) | 33,038.9 MiB/s (worst 32,470.0, ±39.7, n=10) | 27,165.1 MiB/s (worst 26,302.6, ±165.5, n=10) | ±1,358.3 |
| better | 5. container layer: stat walk of 20,000 files | 62.4 ms (worst 67.1, ±1.02, n=10) | 70.4 ms (worst 78.1, ±1.84, n=10) | ±3.69 |
| better | 5. container layer: read 20,000 files | 68.7 ms (worst 76.4, ±0.81, n=10) | 75.8 ms (worst 85.6, ±1.82, n=10) | ±3.79 |
| better | 5. container layer: write 5,000 small files | 40.0 ms (worst 41.7, ±0.32, n=10) | 42.5 ms (worst 44.6, ±0.27, n=10) | ±2.12 |
| better | 5. container layer: 1024 MiB sequential read (just written: may be cached) | 32,755.4 MiB/s (worst 32,458.2, ±223.3, n=10) | 26,452.6 MiB/s (worst 22,966.1, ±357.5, n=10) | ±1,322.6 |
| better | 5. bind mount: git status, 15,000 files | 9.87 ms (worst 51.3, ±0.25, n=10); the first run refreshes the index (stat data differ from the host's) | 12.3 ms (worst 20.5, ±0.43, n=10); the first run refreshes the index (stat data differ from the host's) | ±0.87 |
| better | 5. named volume: git status, 15,000 files | 9.04 ms (worst 45.5, ±0.41, n=10); the first run refreshes the index (stat data differ from the host's) | 13.4 ms (worst 55.2, ±0.42, n=10); the first run refreshes the index (stat data differ from the host's) | ±0.84 |
| better | 5. container layer: git status, 15,000 files | 11.5 ms (worst 54.7, ±0.36, n=10); the first run refreshes the index (stat data differ from the host's) | 14.7 ms (worst 63.2, ±0.78, n=10); the first run refreshes the index (stat data differ from the host's) | ±1.56 |
| better | 7. memory before | 8.40 MB; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 151.1 MB; engine processes 151.1 MB (containerd 60.2, dockerd 90.9), containers 0 MB (0 cgroups) | ±15.1 |
| better | 7. 200 runs, 8 at once: time per run | 116.1 ms (worst 179.1, ±17.6, n=200) | 287.4 ms (worst 442.8, ±29.7, n=200) | ±59.3 |
| better | 7. runs per second | 72.2 runs/s | 27.4 runs/s | ±2.74 |
| better | 7. memory right after | 8.80 MB; engine processes 8.8 MB (daemon 6.8, agent 2.0), containers 0 MB (0 cgroups) | 158.0 MB; engine processes 158.0 MB (containerd 62.2, dockerd 95.8), containers 0 MB (0 cgroups) | ±15.8 |
| better | 7. memory after 120 s idle | 8.80 MB; agent awake; engine processes 8.8 MB (daemon 6.8, agent 2.0), containers 0 MB (0 cgroups) | 158.0 MB; agent awake (never sleeps); engine processes 158.0 MB (containerd 62.2, dockerd 95.8), con | ±15.8 |
| better | 8. S2 battery: steps passed | 27 steps; of 28 | 26 steps; of 28 | ±0.00 |
| better | 8. battery step build-legacy | pass | FAIL |  |
| better | 9. pull postgres:16, cold image cache | 14,421.9 ms (worst 14,846.2, ±148.2, n=3); from public.ecr.aws: the registry and the network are in this numbe | 18,062.0 ms (worst 18,820.8, ±219.7, n=3); from public.ecr.aws: the registry and the network are in this numbe | ±903.1 |
| better | 9. first run of postgres:16 after the pull (postgres --version) | 53.3 ms (worst 65.9, ±11.8, n=3) | 220.7 ms (worst 266.3, ±22.8, n=3) | ±45.7 |
| better | 9. disk used on the host (du, allocated), images of the run present | 1,578.4 MB; /var/lib/doze-containers | 1,996.0 MB; /var/lib/docker, /var/lib/containerd | ±199.6 |
| equal | 1. processes, engine up, nothing running (count) | 2 processes; daemon 3508, agent 3670 | 2 processes; containerd 76694, dockerd 76717 | ±0.00 |
| equal | 2. warm: docker run --rm alpine true: CLI launch -> first connect | 4.14 ms (worst 4.58, ±0.10, n=10) | 4.30 ms (worst 4.58, ±0.11, n=10) | ±0.22 |
| equal | 2. after 30 s idle: CLI launch -> first connect | 13.2 ms (worst 14.5, ±0.81, n=10) | 13.2 ms (worst 13.8, ±0.32, n=10) | ±1.61 |
| equal | 2. after 120 s idle: CLI launch -> first connect | 13.7 ms (worst 15.3, ±0.27, n=10) | 13.3 ms (worst 16.1, ±0.51, n=10) | ±1.03 |
| equal | 2. cold: service stopped -> run exits: CLI launch -> first connect | 13.9 ms (worst 14.5, ±0.35, n=10) | 13.0 ms (worst 14.6, ±0.80, n=10) | ±1.59 |
| equal | 3. workload time (1,000,000 rows: create, index, query) | 1,649.1 ms (worst 1,733.5, ±22.5, n=10) | 1,632.3 ms (worst 1,709.0, ±16.0, n=10) | ±81.6 |
| equal | 3. memory, highest while the workload ran | 1,123.1 MB (worst 1,362.0, ±238.8, n=10); the highest: engine processes 8.2 MB (daemon 6.2, agent 2.0), contai | 1,259.2 MB (worst 1,498.6, ±239.2, n=10); the highest: engine processes 144.7 MB (containerd 52.0, dockerd 81. | ±478.3 |
| equal | 3. memory, postgres idle after the workload | 1,361.6 MB; engine processes 8.2 MB (daemon 6.2, agent 2.0), containers 1353.4 MB (1 cgroups) | 1,498.1 MB; engine processes 144.7 MB (containerd 52.0, dockerd 81.3, shim 11.4), containers 1353.4 MB | ±149.8 |
| equal | 5. bind mount: 1024 MiB sequential write (fsync) | 3,025.2 MiB/s (worst 2,349.4, ±136.2, n=10) | 2,990.7 MiB/s (worst 1,953.7, ±116.4, n=10) | ±272.4 |
| equal | 5. named volume: 1024 MiB sequential write (fsync) | 3,232.9 MiB/s (worst 3,023.3, ±205.3, n=10) | 3,076.9 MiB/s (worst 2,839.5, ±149.2, n=10) | ±410.7 |
| equal | 5. container layer: 1024 MiB sequential write (fsync) | 3,131.9 MiB/s (worst 2,954.8, ±99.0, n=10) | 3,027.8 MiB/s (worst 2,463.7, ±44.0, n=10) | ±198.0 |
| equal | 6. ping round trip by name (average of 20) | 0.14 ms (worst 0.15, ±0.00, n=10) | 0.14 ms (worst 0.14, ±0.00, n=10) | ±0.01 |
| equal | 6. TCP throughput, 1024 MiB container to container | 7,781.4 MB/s (worst 7,660.8, ±100.5, n=10) | 7,809.3 MB/s (worst 7,548.0, ±125.4, n=10) | ±390.5 |
| equal | 7. failures | 0 runs | 0 runs | ±0.00 |
| equal | 7. containers left over | 0 containers | 0 containers | ±0.00 |
| Doze only | 2. cold: agent stopped -> run exits | 33.7 ms (worst 36.1, ±0.89, n=10); the run wakes the VM itself | not supported: never sleeps: no agent to stop (see 'cold: service stopped') |  |
| Doze only | 4. first byte, container asleep (Doze only) | 20.9 ms (worst 27.7, ±1.89, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep (Doze's dev.doze.sleep label) |  |
| Doze only | 4. first byte, container and agent asleep (Doze only) | 30.2 ms (worst 39.4, ±0.54, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep |  |

## 1. Idle

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.0 / 0.0 | 0.18 / 0.02 | 0.6 / 0.07 |
| section took | 125 s | 125 s | 125 s |
| processes, agent stopped (count) | 1 processes; daemon 3508 | 1 processes; daemon 22884 | 2 processes; never sleeps: nothing was stopped; containerd 76694, dockerd 76717 |
| memory, agent stopped | 5.80 MB; engine processes 5.8 MB (daemon 5.8), containers 0 MB (0 cgroups) | 9.80 MB; engine processes 9.8 MB (daemon 9.8), containers 0 MB (0 cgroups) | 230.8 MB; never sleeps: nothing was stopped; engine processes 230.8 MB (containerd 58.4, dockerd 172 |
| agent state at 'stopped' | asleep | asleep | awake (never sleeps) |
| processes, engine up, nothing running (count) | 2 processes; daemon 3508, agent 3670 | 2 processes; daemon 22884, agent 23175 | 2 processes; containerd 76694, dockerd 76717 |
| memory, engine up, nothing running, 60 s settle | 7.30 MB; agent awake at measurement; engine processes 7.3 MB (daemon 5.8, agent 1.5), containers 0  | 11.2 MB; agent awake at measurement; engine processes 11.2 MB (daemon 10.0, agent 1.2), containers  | 230.8 MB; agent awake (never sleeps) at measurement; engine processes 230.8 MB (containerd 58.4, doc |
| CPU, idle 60 s (% of one core) | 0.02 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.13 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.12 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake (never sleeps) at |
| energy impact (top POWER, idle, summed) | not supported: not applicable on Linux | not supported: not applicable on Linux | not supported: not applicable on Linux |
| energy (powermetrics) | not supported: not applicable on Linux | not supported: not applicable on Linux | not supported: not applicable on Linux |
| background: default Colima (not ours) memory | not supported: not on Linux | not supported: not on Linux | not supported: not on Linux |
| background: default Colima CPU over 10 s (% core) | not supported: not on Linux | not supported: not on Linux | not supported: not on Linux |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| processes, agent stopped (count) | load 0.0, free 3580 MB, available 3575 MB, cached 0.1 GB, swap 0.0 GB (00:07:41) | load 0.15, free 3552 MB, available 3531 MB, cached 0.1 GB, swap 0.0 GB (00:51:53) | load 0.51, free 3315 MB, available 3371 MB, cached 0.2 GB, swap 0.0 GB (01:43:13) |
| memory, agent stopped | load 0.0, free 3580 MB, available 3575 MB, cached 0.1 GB, swap 0.0 GB (00:07:41) | load 0.15, free 3552 MB, available 3531 MB, cached 0.1 GB, swap 0.0 GB (00:51:53) | load 0.51, free 3315 MB, available 3371 MB, cached 0.2 GB, swap 0.0 GB (01:43:13) |
| agent state at 'stopped' | - | - | - |
| processes, engine up, nothing running (count) | load 0.0, free 3582 MB, available 3580 MB, cached 0.1 GB, swap 0.0 GB (00:08:41) | load 0.05, free 3571 MB, available 3552 MB, cached 0.1 GB, swap 0.0 GB (00:52:53) | load 0.18, free 3306 MB, available 3374 MB, cached 0.2 GB, swap 0.0 GB (01:44:13) |
| memory, engine up, nothing running, 60 s settle | load 0.0, free 3582 MB, available 3580 MB, cached 0.1 GB, swap 0.0 GB (00:08:41) | load 0.05, free 3571 MB, available 3552 MB, cached 0.1 GB, swap 0.0 GB (00:52:53) | load 0.18, free 3306 MB, available 3374 MB, cached 0.2 GB, swap 0.0 GB (01:44:13) |
| CPU, idle 60 s (% of one core) | load 0.0, free 3583 MB, available 3581 MB, cached 0.1 GB, swap 0.0 GB (00:09:41) | load 0.02, free 3577 MB, available 3558 MB, cached 0.1 GB, swap 0.0 GB (00:53:53) | load 0.07, free 3324 MB, available 3393 MB, cached 0.2 GB, swap 0.0 GB (01:45:13) |
| energy impact (top POWER, idle, summed) | - | - | - |
| energy (powermetrics) | - | - | - |
| background: default Colima (not ours) memory | - | - | - |
| background: default Colima CPU over 10 s (% core) | - | - | - |

</details>

## 2. Start

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.0 / 0.0 | 0.01 / 0.01 | 0.11 / 0.42 |
| section took | 1545 s | 2051 s | 1532 s |
| warm: docker run --rm alpine true | 14.9 ms (worst 38.4, ±4.39, n=10) | 31.6 ms (worst 48.0, ±2.33, n=10) | 119.1 ms (worst 136.0, ±8.30, n=10) |
| warm: docker run --rm alpine true: CLI launch -> first connect | 4.14 ms (worst 4.58, ±0.10, n=10) | 4.69 ms (worst 5.36, ±0.33, n=10) | 4.30 ms (worst 4.58, ±0.11, n=10) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | 9.55 ms (worst 32.3, ±4.76, n=10) | 24.8 ms (worst 41.2, ±2.23, n=10) | 112.8 ms (worst 130.3, ±8.54, n=10) |
| after 30 s idle | 27.6 ms (worst 31.2, ±1.90, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 28.0 ms (worst 30.9, ±0.64, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 149.2 ms (worst 161.3, ±5.80, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awake (never sleeps), |
| after 30 s idle: CLI launch -> first connect | 13.2 ms (worst 14.5, ±0.81, n=10) | 13.8 ms (worst 14.7, ±0.71, n=10) | 13.2 ms (worst 13.8, ±0.32, n=10) |
| after 30 s idle: engine, first connect -> last byte | 11.8 ms (worst 14.8, ±0.80, n=10) | 10.8 ms (worst 13.2, ±0.72, n=10) | 134.2 ms (worst 149.6, ±4.32, n=10) |
| after 120 s idle | 29.7 ms (worst 31.4, ±1.62, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 41.5 ms (worst 43.3, ±1.24, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 149.5 ms (worst 163.2, ±5.00, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awake (never sleeps), |
| after 120 s idle: CLI launch -> first connect | 13.7 ms (worst 15.3, ±0.27, n=10) | 14.3 ms (worst 15.2, ±0.39, n=10) | 13.3 ms (worst 16.1, ±0.51, n=10) |
| after 120 s idle: engine, first connect -> last byte | 12.4 ms (worst 16.0, ±0.66, n=10) | 24.0 ms (worst 28.8, ±1.59, n=10) | 134.4 ms (worst 147.9, ±4.89, n=10) |
| cold: agent stopped -> run exits | 33.7 ms (worst 36.1, ±0.89, n=10); the run wakes the VM itself | 40.7 ms (worst 46.5, ±2.77, n=10); the run wakes the VM itself | not supported: never sleeps: no agent to stop (see 'cold: service stopped') |
| cold: agent stopped -> run exits: CLI launch -> first connect | 14.3 ms (worst 15.2, ±0.28, n=10) | 14.1 ms (worst 14.7, ±0.35, n=10) | (not measured) |
| cold: agent stopped -> run exits: engine, first connect -> last byte | 17.9 ms (worst 19.7, ±0.85, n=10) | 25.2 ms (worst 31.1, ±3.80, n=10) | (not measured) |
| cold: service stopped -> run exits | 54.9 ms (worst 63.8, ±3.02, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socket left listenin | 149.2 ms (worst 158.6, ±5.14, n=10); the daemon stopped; timed from `kiri daemon` (nice 0) to its socket answering, then the ru | 479.0 ms (worst 498.3, ±12.9, n=10); `systemctl stop docker.service docker.socket containerd.service`, then `systemctl start do |
| cold: service stopped -> run exits: CLI launch -> first connect | 13.9 ms (worst 14.5, ±0.35, n=10) | 12.9 ms (worst 14.2, ±0.62, n=10) | 13.0 ms (worst 14.6, ±0.80, n=10) |
| cold: service stopped -> run exits: engine, first connect -> last byte | 38.5 ms (worst 46.7, ±2.96, n=10) | 24.7 ms (worst 31.7, ±2.17, n=10) | 463.6 ms (worst 482.5, ±10.6, n=10) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| warm: docker run --rm alpine true | load 0.0, free 3559 MB, available 3565 MB, cached 0.1 GB, swap 0.0 GB (00:10:17) | load 0.01, free 3522 MB, available 3513 MB, cached 0.1 GB, swap 0.0 GB (00:54:29) | load 0.11, free 382 MB, available 3393 MB, cached 3.0 GB, swap 0.0 GB (18:36:06) |
| warm: docker run --rm alpine true: CLI launch -> first connect | load 0.16, free 3530 MB, available 3540 MB, cached 0.1 GB, swap 0.0 GB (00:10:17) | load 0.01, free 3494 MB, available 3486 MB, cached 0.1 GB, swap 0.0 GB (00:54:29) | load 0.11, free 380 MB, available 3394 MB, cached 3.0 GB, swap 0.0 GB (18:36:07) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | load 0.16, free 3530 MB, available 3540 MB, cached 0.1 GB, swap 0.0 GB (00:10:17) | load 0.01, free 3494 MB, available 3486 MB, cached 0.1 GB, swap 0.0 GB (00:54:29) | load 0.11, free 380 MB, available 3394 MB, cached 3.0 GB, swap 0.0 GB (18:36:07) |
| after 30 s idle | load 0.16, free 3530 MB, available 3540 MB, cached 0.1 GB, swap 0.0 GB (00:10:17) | load 0.01, free 3494 MB, available 3486 MB, cached 0.1 GB, swap 0.0 GB (00:54:29) | load 0.11, free 380 MB, available 3394 MB, cached 3.0 GB, swap 0.0 GB (18:36:07) |
| after 30 s idle: CLI launch -> first connect | load 0.0, free 3562 MB, available 3573 MB, cached 0.1 GB, swap 0.0 GB (00:15:18) | load 0.0, free 3545 MB, available 3540 MB, cached 0.1 GB, swap 0.0 GB (00:59:30) | load 0.0, free 411 MB, available 3427 MB, cached 3.0 GB, swap 0.0 GB (18:41:09) |
| after 30 s idle: engine, first connect -> last byte | load 0.0, free 3562 MB, available 3573 MB, cached 0.1 GB, swap 0.0 GB (00:15:18) | load 0.0, free 3545 MB, available 3540 MB, cached 0.1 GB, swap 0.0 GB (00:59:30) | load 0.0, free 411 MB, available 3427 MB, cached 3.0 GB, swap 0.0 GB (18:41:09) |
| after 120 s idle | load 0.0, free 3562 MB, available 3573 MB, cached 0.1 GB, swap 0.0 GB (00:15:18) | load 0.0, free 3545 MB, available 3540 MB, cached 0.1 GB, swap 0.0 GB (00:59:30) | load 0.0, free 411 MB, available 3427 MB, cached 3.0 GB, swap 0.0 GB (18:41:09) |
| after 120 s idle: CLI launch -> first connect | load 0.0, free 3555 MB, available 3574 MB, cached 0.1 GB, swap 0.0 GB (00:35:18) | load 0.0, free 3550 MB, available 3547 MB, cached 0.1 GB, swap 0.0 GB (01:19:31) | load 0.0, free 394 MB, available 3412 MB, cached 3.0 GB, swap 0.0 GB (19:01:10) |
| after 120 s idle: engine, first connect -> last byte | load 0.0, free 3555 MB, available 3574 MB, cached 0.1 GB, swap 0.0 GB (00:35:18) | load 0.0, free 3550 MB, available 3547 MB, cached 0.1 GB, swap 0.0 GB (01:19:31) | load 0.0, free 394 MB, available 3412 MB, cached 3.0 GB, swap 0.0 GB (19:01:10) |
| cold: agent stopped -> run exits | load 0.0, free 3554 MB, available 3574 MB, cached 0.1 GB, swap 0.0 GB (00:35:18) | load 0.0, free 3555 MB, available 3551 MB, cached 0.1 GB, swap 0.0 GB (01:19:31) | - |
| cold: agent stopped -> run exits: CLI launch -> first connect | load 0.0, free 3534 MB, available 3554 MB, cached 0.1 GB, swap 0.0 GB (00:35:39) | load 0.0, free 3541 MB, available 3538 MB, cached 0.1 GB, swap 0.0 GB (01:19:52) | - |
| cold: agent stopped -> run exits: engine, first connect -> last byte | load 0.0, free 3534 MB, available 3554 MB, cached 0.1 GB, swap 0.0 GB (00:35:39) | load 0.0, free 3541 MB, available 3538 MB, cached 0.1 GB, swap 0.0 GB (01:19:52) | - |
| cold: service stopped -> run exits | load 0.0, free 3534 MB, available 3554 MB, cached 0.1 GB, swap 0.0 GB (00:35:39) | load 0.0, free 3541 MB, available 3538 MB, cached 0.1 GB, swap 0.0 GB (01:19:52) | load 0.0, free 394 MB, available 3412 MB, cached 3.0 GB, swap 0.0 GB (19:01:10) |
| cold: service stopped -> run exits: CLI launch -> first connect | load 0.0, free 3537 MB, available 3560 MB, cached 0.1 GB, swap 0.0 GB (00:36:01) | load 0.01, free 3553 MB, available 3552 MB, cached 0.1 GB, swap 0.0 GB (01:28:39) | load 0.42, free 376 MB, available 3398 MB, cached 3.0 GB, swap 0.0 GB (19:01:36) |
| cold: service stopped -> run exits: engine, first connect -> last byte | load 0.0, free 3537 MB, available 3560 MB, cached 0.1 GB, swap 0.0 GB (00:36:01) | load 0.01, free 3553 MB, available 3552 MB, cached 0.1 GB, swap 0.0 GB (01:28:39) | load 0.42, free 376 MB, available 3398 MB, cached 3.0 GB, swap 0.0 GB (19:01:36) |

</details>

## 3. Memory over a workload

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.0 / 0.03 | 0.06 / 0.07 | 0.27 / 0.1 |
| section took | 137 s | 137 s | 137 s |
| memory before (engine up, nothing running) | 8.00 MB; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 4.90 MB; engine processes 4.9 MB (daemon 3.7, agent 1.2), containers 0 MB (0 cgroups) | 127.7 MB; engine processes 127.7 MB (containerd 50.3, dockerd 77.4), containers 0 MB (0 cgroups) |
| workload time (1,000,000 rows: create, index, query) | 1,649.1 ms (worst 1,733.5, ±22.5, n=10) | 1,592.6 ms (worst 1,701.9, ±9.72, n=10) | 1,632.3 ms (worst 1,709.0, ±16.0, n=10) |
| memory, highest while the workload ran | 1,123.1 MB (worst 1,362.0, ±238.8, n=10); the highest: engine processes 8.2 MB (daemon 6.2, agent 2.0), containers 1353.8 MB (1 cgro | 1,119.7 MB (worst 1,359.0, ±239.2, n=10); the highest: engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 1353.8 MB (1 cgro | 1,259.2 MB (worst 1,498.6, ±239.2, n=10); the highest: engine processes 144.7 MB (containerd 52.0, dockerd 81.3, shim 11.4), contain |
| memory, postgres idle after the workload | 1,361.6 MB; engine processes 8.2 MB (daemon 6.2, agent 2.0), containers 1353.4 MB (1 cgroups) | 1,359.0 MB; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 1353.8 MB (1 cgroups) | 1,498.1 MB; engine processes 144.7 MB (containerd 52.0, dockerd 81.3, shim 11.4), containers 1353.4 MB |
| memory 0 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | 135.1 MB; agent awake (never sleeps); engine processes 135.1 MB (containerd 53.7, dockerd 81.4), con |
| memory 15 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | 135.2 MB; agent awake (never sleeps); engine processes 135.2 MB (containerd 53.8, dockerd 81.4), con |
| memory 30 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | 135.2 MB; agent awake (never sleeps); engine processes 135.2 MB (containerd 53.8, dockerd 81.4), con |
| memory 60 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | 135.2 MB; agent awake (never sleeps); engine processes 135.2 MB (containerd 53.8, dockerd 81.4), con |
| memory 120 s after the container was removed | 8.00 MB; agent awake; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 5.2 MB (daemon 4.0, agent 1.2), containers 0 MB (0 cgroups) | 135.2 MB; agent awake (never sleeps); engine processes 135.2 MB (containerd 53.8, dockerd 81.4), con |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| memory before (engine up, nothing running) | load 0.0, free 3577 MB, available 3570 MB, cached 0.1 GB, swap 0.0 GB (00:36:38) | load 0.06, free 3559 MB, available 3538 MB, cached 0.1 GB, swap 0.0 GB (01:29:16) | load 0.27, free 3377 MB, available 3433 MB, cached 0.2 GB, swap 0.0 GB (19:02:17) |
| workload time (1,000,000 rows: create, index, query) | load 0.22, free 2143 MB, available 3421 MB, cached 1.4 GB, swap 0.0 GB (00:36:55) | load 0.53, free 2070 MB, available 3324 MB, cached 1.4 GB, swap 0.0 GB (01:29:33) | load 0.55, free 1872 MB, available 3222 MB, cached 1.5 GB, swap 0.0 GB (19:02:34) |
| memory, highest while the workload ran | load 0.22, free 2143 MB, available 3421 MB, cached 1.4 GB, swap 0.0 GB (00:36:55) | load 0.53, free 2070 MB, available 3324 MB, cached 1.4 GB, swap 0.0 GB (01:29:33) | load 0.55, free 1872 MB, available 3222 MB, cached 1.5 GB, swap 0.0 GB (19:02:34) |
| memory, postgres idle after the workload | load 0.22, free 2143 MB, available 3421 MB, cached 1.4 GB, swap 0.0 GB (00:36:55) | load 0.53, free 2061 MB, available 3315 MB, cached 1.4 GB, swap 0.0 GB (01:29:33) | load 0.55, free 1872 MB, available 3222 MB, cached 1.5 GB, swap 0.0 GB (19:02:34) |
| memory 0 s after the container was removed | load 0.22, free 3425 MB, available 3535 MB, cached 0.2 GB, swap 0.0 GB (00:36:55) | load 0.53, free 2142 MB, available 3386 MB, cached 1.3 GB, swap 0.0 GB (01:29:33) | load 0.55, free 3142 MB, available 3324 MB, cached 0.3 GB, swap 0.0 GB (19:02:34) |
| memory 15 s after the container was removed | load 0.17, free 3451 MB, available 3561 MB, cached 0.2 GB, swap 0.0 GB (00:37:10) | load 0.42, free 3425 MB, available 3511 MB, cached 0.2 GB, swap 0.0 GB (01:29:48) | load 0.43, free 3272 MB, available 3457 MB, cached 0.3 GB, swap 0.0 GB (19:02:49) |
| memory 30 s after the container was removed | load 0.13, free 3455 MB, available 3565 MB, cached 0.2 GB, swap 0.0 GB (00:37:25) | load 0.32, free 3443 MB, available 3529 MB, cached 0.2 GB, swap 0.0 GB (01:30:03) | load 0.33, free 3274 MB, available 3459 MB, cached 0.3 GB, swap 0.0 GB (19:03:04) |
| memory 60 s after the container was removed | load 0.08, free 3455 MB, available 3565 MB, cached 0.2 GB, swap 0.0 GB (00:37:55) | load 0.19, free 3446 MB, available 3533 MB, cached 0.2 GB, swap 0.0 GB (01:30:33) | load 0.26, free 3274 MB, available 3459 MB, cached 0.3 GB, swap 0.0 GB (19:03:34) |
| memory 120 s after the container was removed | load 0.03, free 3452 MB, available 3565 MB, cached 0.2 GB, swap 0.0 GB (00:38:55) | load 0.07, free 3451 MB, available 3538 MB, cached 0.2 GB, swap 0.0 GB (01:31:33) | load 0.1, free 3274 MB, available 3458 MB, cached 0.3 GB, swap 0.0 GB (19:04:34) |

</details>

Memory after the soak: see section 7 (footprint right after, and after the idle that follows).

## 4. Published ports

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.6 / 0.02 | 0.03 / 0.83 | 0.06 / 0.93 |
| section took | 206 s | 7 s | 6 s |
| connect to first byte (100 connections) | 0.04 ms (worst 0.07, ±0.00, n=100) | 0.16 ms (worst 0.28, ±0.01, n=100) | 0.13 ms (worst 0.17, ±0.01, n=100) |
| requests/s (2000 requests, a connection each, 8 at once) | 11,202.8 req/s (worst 9,667.2, ±66.1, n=10) | 14,843.5 req/s (worst 13,416.3, ±98.2, n=10) | 14,605.0 req/s (worst 13,430.2, ±282.9, n=10) |
| requests/s (8000 requests, a connection each, 8 client processes) | 62,970.6 req/s (worst 60,300.1, ±1,582.8, n=10) | 17,688.7 req/s (worst 17,327.3, ±98.8, n=10) | 30,479.8 req/s (worst 29,992.6, ±184.6, n=10) |
| 1024 MiB download through the port | 23,111.0 MB/s (worst 22,324.8, ±184.3, n=10) | 23,877.1 MB/s (worst 9,242.6, ±534.2, n=10) | 20,845.9 MB/s (worst 20,277.5, ±242.2, n=10) |
| first byte, container asleep (Doze only) | 20.9 ms (worst 27.7, ±1.89, n=10); phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep (Doze's dev.doze.sleep label) | not supported: no per-container sleep (Doze's dev.doze.sleep label) |
| first byte, container and agent asleep (Doze only) | 30.2 ms (worst 39.4, ±0.54, n=10); phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep | not supported: no per-container sleep |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| connect to first byte (100 connections) | load 0.55, free 1310 MB, available 3511 MB, cached 2.2 GB, swap 0.0 GB (18:26:49) | load 0.03, free 68 MB, available 3437 MB, cached 3.3 GB, swap 0.0 GB (18:33:09) | load 0.05, free 2202 MB, available 3436 MB, cached 1.3 GB, swap 0.0 GB (19:05:11) |
| requests/s (2000 requests, a connection each, 8 at once) | load 0.55, free 1310 MB, available 3511 MB, cached 2.2 GB, swap 0.0 GB (18:26:49) | load 0.03, free 71 MB, available 3440 MB, cached 3.3 GB, swap 0.0 GB (18:33:09) | load 0.05, free 2202 MB, available 3436 MB, cached 1.3 GB, swap 0.0 GB (19:05:11) |
| requests/s (8000 requests, a connection each, 8 client processes) | load 0.55, free 1303 MB, available 3505 MB, cached 2.2 GB, swap 0.0 GB (18:26:50) | load 0.03, free 107 MB, available 3475 MB, cached 3.3 GB, swap 0.0 GB (18:33:11) | load 0.05, free 2205 MB, available 3442 MB, cached 1.3 GB, swap 0.0 GB (19:05:12) |
| 1024 MiB download through the port | load 0.55, free 1313 MB, available 3522 MB, cached 2.2 GB, swap 0.0 GB (18:26:52) | load 0.83, free 148 MB, available 3478 MB, cached 3.3 GB, swap 0.0 GB (18:33:15) | load 0.93, free 2188 MB, available 3440 MB, cached 1.3 GB, swap 0.0 GB (19:05:15) |
| first byte, container asleep (Doze only) | load 0.67, free 2385 MB, available 3548 MB, cached 1.2 GB, swap 0.0 GB (18:26:53) | - | - |
| first byte, container and agent asleep (Doze only) | load 0.12, free 2383 MB, available 3546 MB, cached 1.2 GB, swap 0.0 GB (18:28:33) | - | - |

</details>

## 5. Files

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.05 / 0.44 | 0.05 / 1.69 | 0.52 / 0.97 |
| section took | 22 s | 25 s | 28 s |
| copy 20,000 files bind -> volume (once) | 337.8 ms | 1,257.7 ms | 1,620.8 ms |
| bind mount: stat walk of 20,000 files | 53.3 ms (worst 58.7, ±0.87, n=10) | 56.3 ms (worst 58.3, ±1.30, n=10) | 64.3 ms (worst 71.4, ±0.83, n=10) |
| bind mount: read 20,000 files | 58.3 ms (worst 61.5, ±0.83, n=10) | 60.1 ms (worst 61.3, ±0.57, n=10) | 68.3 ms (worst 71.2, ±0.53, n=10) |
| bind mount: write 5,000 small files | 31.9 ms (worst 33.0, ±0.68, n=10) | 31.5 ms (worst 32.5, ±0.24, n=10) | 34.0 ms (worst 37.9, ±0.39, n=10) |
| bind mount: 1024 MiB sequential write (fsync) | 3,025.2 MiB/s (worst 2,349.4, ±136.2, n=10) | 3,018.4 MiB/s (worst 1,964.8, ±100.8, n=10) | 2,990.7 MiB/s (worst 1,953.7, ±116.4, n=10) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | 33,875.7 MiB/s (worst 30,336.8, ±388.0, n=10) | 32,849.8 MiB/s (worst 30,329.7, ±171.9, n=10) | 27,037.9 MiB/s (worst 17,401.2, ±182.7, n=10) |
| named volume: stat walk of 20,000 files | 55.3 ms (worst 59.2, ±0.91, n=10) | 55.9 ms (worst 60.0, ±1.00, n=10) | 64.5 ms (worst 71.6, ±0.98, n=10) |
| named volume: read 20,000 files | 60.2 ms (worst 62.5, ±0.84, n=10) | 60.9 ms (worst 64.0, ±0.77, n=10) | 68.2 ms (worst 78.5, ±0.64, n=10) |
| named volume: write 5,000 small files | 31.8 ms (worst 33.0, ±0.64, n=10) | 31.7 ms (worst 32.9, ±0.24, n=10) | 33.8 ms (worst 35.5, ±0.35, n=10) |
| named volume: 1024 MiB sequential write (fsync) | 3,232.9 MiB/s (worst 3,023.3, ±205.3, n=10) | 3,083.6 MiB/s (worst 2,900.6, ±29.4, n=10) | 3,076.9 MiB/s (worst 2,839.5, ±149.2, n=10) |
| named volume: 1024 MiB sequential read (just written: may be cached) | 33,038.9 MiB/s (worst 32,470.0, ±39.7, n=10) | 32,600.1 MiB/s (worst 31,920.9, ±225.9, n=10) | 27,165.1 MiB/s (worst 26,302.6, ±165.5, n=10) |
| container layer: stat walk of 20,000 files | 62.4 ms (worst 67.1, ±1.02, n=10) | 61.0 ms (worst 66.0, ±0.78, n=10) | 70.4 ms (worst 78.1, ±1.84, n=10) |
| container layer: read 20,000 files | 68.7 ms (worst 76.4, ±0.81, n=10) | 68.0 ms (worst 76.2, ±1.85, n=10) | 75.8 ms (worst 85.6, ±1.82, n=10) |
| container layer: write 5,000 small files | 40.0 ms (worst 41.7, ±0.32, n=10) | 40.2 ms (worst 40.9, ±0.38, n=10) | 42.5 ms (worst 44.6, ±0.27, n=10) |
| container layer: 1024 MiB sequential write (fsync) | 3,131.9 MiB/s (worst 2,954.8, ±99.0, n=10) | 3,088.1 MiB/s (worst 3,013.7, ±32.2, n=10) | 3,027.8 MiB/s (worst 2,463.7, ±44.0, n=10) |
| container layer: 1024 MiB sequential read (just written: may be cached) | 32,755.4 MiB/s (worst 32,458.2, ±223.3, n=10) | 33,087.1 MiB/s (worst 32,649.7, ±251.3, n=10) | 26,452.6 MiB/s (worst 22,966.1, ±357.5, n=10) |
| bind mount: git status, 15,000 files | 9.87 ms (worst 51.3, ±0.25, n=10); the first run refreshes the index (stat data differ from the host's) | 9.87 ms (worst 11.9, ±0.48, n=10); the first run refreshes the index (stat data differ from the host's) | 12.3 ms (worst 20.5, ±0.43, n=10); the first run refreshes the index (stat data differ from the host's) |
| named volume: git status, 15,000 files | 9.04 ms (worst 45.5, ±0.41, n=10); the first run refreshes the index (stat data differ from the host's) | 9.61 ms (worst 49.1, ±0.78, n=10); the first run refreshes the index (stat data differ from the host's) | 13.4 ms (worst 55.2, ±0.42, n=10); the first run refreshes the index (stat data differ from the host's) |
| container layer: git status, 15,000 files | 11.5 ms (worst 54.7, ±0.36, n=10); the first run refreshes the index (stat data differ from the host's) | 11.4 ms (worst 53.3, ±0.25, n=10); the first run refreshes the index (stat data differ from the host's) | 14.7 ms (worst 63.2, ±0.78, n=10); the first run refreshes the index (stat data differ from the host's) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| copy 20,000 files bind -> volume (once) | load 0.05, free 3080 MB, available 3490 MB, cached 0.4 GB, swap 0.0 GB (00:43:34) | load 0.05, free 2725 MB, available 3396 MB, cached 0.7 GB, swap 0.0 GB (01:32:50) | load 0.56, free 2962 MB, available 3431 MB, cached 0.5 GB, swap 0.0 GB (19:05:54) |
| bind mount: stat walk of 20,000 files | load 0.05, free 2727 MB, available 3359 MB, cached 0.5 GB, swap 0.0 GB (00:43:36) | load 0.05, free 2457 MB, available 3309 MB, cached 0.7 GB, swap 0.0 GB (01:32:51) | load 0.56, free 2600 MB, available 3299 MB, cached 0.6 GB, swap 0.0 GB (19:05:56) |
| bind mount: read 20,000 files | load 0.05, free 2727 MB, available 3359 MB, cached 0.5 GB, swap 0.0 GB (00:43:36) | load 0.05, free 2457 MB, available 3309 MB, cached 0.7 GB, swap 0.0 GB (01:32:51) | load 0.56, free 2600 MB, available 3299 MB, cached 0.6 GB, swap 0.0 GB (19:05:56) |
| bind mount: write 5,000 small files | load 0.05, free 2727 MB, available 3359 MB, cached 0.5 GB, swap 0.0 GB (00:43:36) | load 0.05, free 2459 MB, available 3311 MB, cached 0.7 GB, swap 0.0 GB (01:32:51) | load 0.56, free 2600 MB, available 3299 MB, cached 0.6 GB, swap 0.0 GB (19:05:56) |
| bind mount: 1024 MiB sequential write (fsync) | load 0.29, free 2820 MB, available 3458 MB, cached 0.5 GB, swap 0.0 GB (00:43:41) | load 0.2, free 2560 MB, available 3417 MB, cached 0.7 GB, swap 0.0 GB (01:32:57) | load 0.67, free 2697 MB, available 3402 MB, cached 0.6 GB, swap 0.0 GB (19:06:02) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | load 0.29, free 2820 MB, available 3458 MB, cached 0.5 GB, swap 0.0 GB (00:43:41) | load 0.2, free 2560 MB, available 3417 MB, cached 0.7 GB, swap 0.0 GB (01:32:57) | load 0.67, free 2697 MB, available 3402 MB, cached 0.6 GB, swap 0.0 GB (19:06:02) |
| named volume: stat walk of 20,000 files | load 0.34, free 2722 MB, available 3358 MB, cached 0.5 GB, swap 0.0 GB (00:43:42) | load 0.27, free 2520 MB, available 3376 MB, cached 0.7 GB, swap 0.0 GB (01:32:58) | load 0.7, free 2590 MB, available 3295 MB, cached 0.6 GB, swap 0.0 GB (19:06:04) |
| named volume: read 20,000 files | load 0.34, free 2722 MB, available 3358 MB, cached 0.5 GB, swap 0.0 GB (00:43:42) | load 0.27, free 2520 MB, available 3376 MB, cached 0.7 GB, swap 0.0 GB (01:32:58) | load 0.7, free 2590 MB, available 3295 MB, cached 0.6 GB, swap 0.0 GB (19:06:04) |
| named volume: write 5,000 small files | load 0.34, free 2722 MB, available 3358 MB, cached 0.5 GB, swap 0.0 GB (00:43:42) | load 0.27, free 2520 MB, available 3376 MB, cached 0.7 GB, swap 0.0 GB (01:32:58) | load 0.7, free 2590 MB, available 3295 MB, cached 0.6 GB, swap 0.0 GB (19:06:04) |
| named volume: 1024 MiB sequential write (fsync) | load 0.34, free 2826 MB, available 3467 MB, cached 0.5 GB, swap 0.0 GB (00:43:47) | load 0.41, free 2603 MB, available 3464 MB, cached 0.7 GB, swap 0.0 GB (01:33:03) | load 0.88, free 2677 MB, available 3385 MB, cached 0.6 GB, swap 0.0 GB (19:06:09) |
| named volume: 1024 MiB sequential read (just written: may be cached) | load 0.34, free 2826 MB, available 3467 MB, cached 0.5 GB, swap 0.0 GB (00:43:47) | load 0.41, free 2603 MB, available 3464 MB, cached 0.7 GB, swap 0.0 GB (01:33:03) | load 0.88, free 2677 MB, available 3385 MB, cached 0.6 GB, swap 0.0 GB (19:06:09) |
| container layer: stat walk of 20,000 files | load 0.4, free 2691 MB, available 3333 MB, cached 0.5 GB, swap 0.0 GB (00:43:48) | load 0.41, free 2480 MB, available 3340 MB, cached 0.7 GB, swap 0.0 GB (01:33:05) | load 0.88, free 2552 MB, available 3259 MB, cached 0.6 GB, swap 0.0 GB (19:06:11) |
| container layer: read 20,000 files | load 0.4, free 2691 MB, available 3333 MB, cached 0.5 GB, swap 0.0 GB (00:43:48) | load 0.41, free 2480 MB, available 3340 MB, cached 0.7 GB, swap 0.0 GB (01:33:05) | load 0.88, free 2552 MB, available 3259 MB, cached 0.6 GB, swap 0.0 GB (19:06:11) |
| container layer: write 5,000 small files | load 0.4, free 2691 MB, available 3333 MB, cached 0.5 GB, swap 0.0 GB (00:43:48) | load 0.41, free 2480 MB, available 3340 MB, cached 0.7 GB, swap 0.0 GB (01:33:05) | load 0.88, free 2552 MB, available 3259 MB, cached 0.6 GB, swap 0.0 GB (19:06:11) |
| container layer: 1024 MiB sequential write (fsync) | load 0.44, free 2850 MB, available 3493 MB, cached 0.5 GB, swap 0.0 GB (00:43:53) | load 0.61, free 2605 MB, available 3466 MB, cached 0.7 GB, swap 0.0 GB (01:33:10) | load 0.97, free 2726 MB, available 3434 MB, cached 0.6 GB, swap 0.0 GB (19:06:17) |
| container layer: 1024 MiB sequential read (just written: may be cached) | load 0.44, free 2850 MB, available 3493 MB, cached 0.5 GB, swap 0.0 GB (00:43:53) | load 0.61, free 2605 MB, available 3466 MB, cached 0.7 GB, swap 0.0 GB (01:33:10) | load 0.97, free 2726 MB, available 3434 MB, cached 0.6 GB, swap 0.0 GB (19:06:17) |
| bind mount: git status, 15,000 files | load 0.44, free 2777 MB, available 3485 MB, cached 0.5 GB, swap 0.0 GB (00:43:54) | load 0.61, free 1877 MB, available 3443 MB, cached 1.3 GB, swap 0.0 GB (01:33:12) | load 0.97, free 2565 MB, available 3414 MB, cached 0.7 GB, swap 0.0 GB (19:06:18) |
| named volume: git status, 15,000 files | load 0.44, free 2731 MB, available 3444 MB, cached 0.5 GB, swap 0.0 GB (00:43:54) | load 0.61, free 1879 MB, available 3446 MB, cached 1.3 GB, swap 0.0 GB (01:33:12) | load 0.97, free 2531 MB, available 3386 MB, cached 0.7 GB, swap 0.0 GB (19:06:19) |
| container layer: git status, 15,000 files | load 0.44, free 2720 MB, available 3433 MB, cached 0.5 GB, swap 0.0 GB (00:43:54) | load 0.61, free 1862 MB, available 3428 MB, cached 1.3 GB, swap 0.0 GB (01:33:13) | load 0.97, free 2534 MB, available 3389 MB, cached 0.7 GB, swap 0.0 GB (19:06:19) |

</details>

## 6. Network between containers

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.25 / 0.11 | 1.02 / 0.55 | 0.54 / 0.25 |
| section took | 43 s | 43 s | 44 s |
| ping round trip by name (average of 20) | 0.14 ms (worst 0.15, ±0.00, n=10) | 0.11 ms (worst 0.12, ±0.00, n=10) | 0.14 ms (worst 0.14, ±0.00, n=10) |
| TCP throughput, 1024 MiB container to container | 7,781.4 MB/s (worst 7,660.8, ±100.5, n=10) | 7,967.3 MB/s (worst 7,604.4, ±120.2, n=10) | 7,809.3 MB/s (worst 7,548.0, ±125.4, n=10) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| ping round trip by name (average of 20) | load 0.23, free 3054 MB, available 3487 MB, cached 0.4 GB, swap 0.0 GB (00:44:33) | load 0.94, free 2057 MB, available 3441 MB, cached 1.2 GB, swap 0.0 GB (01:33:51) | load 0.5, free 2781 MB, available 3404 MB, cached 0.5 GB, swap 0.0 GB (19:06:59) |
| TCP throughput, 1024 MiB container to container | load 0.11, free 3080 MB, available 3514 MB, cached 0.4 GB, swap 0.0 GB (00:45:12) | load 0.55, free 2084 MB, available 3469 MB, cached 1.2 GB, swap 0.0 GB (01:34:31) | load 0.25, free 2796 MB, available 3420 MB, cached 0.5 GB, swap 0.0 GB (19:07:39) |

</details>

## 7. Soak

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.22 / 0.1 | 0.5 / 0.14 | 0.14 / 0.31 |
| section took | 123 s | 125 s | 127 s |
| memory before | 8.40 MB; engine processes 8.4 MB (daemon 6.4, agent 2.0), containers 0 MB (0 cgroups) | 7.90 MB; engine processes 7.9 MB (daemon 6.6, agent 1.3), containers 0 MB (0 cgroups) | 151.1 MB; engine processes 151.1 MB (containerd 60.2, dockerd 90.9), containers 0 MB (0 cgroups) |
| 200 runs, 8 at once: time per run | 116.1 ms (worst 179.1, ±17.6, n=200) | 183.3 ms (worst 253.2, ±21.4, n=200) | 287.4 ms (worst 442.8, ±29.7, n=200) |
| failures | 0 runs | 0 runs | 0 runs |
| runs per second | 72.2 runs/s | 43.7 runs/s | 27.4 runs/s |
| memory right after | 8.80 MB; engine processes 8.8 MB (daemon 6.8, agent 2.0), containers 0 MB (0 cgroups) | 7.20 MB; engine processes 7.2 MB (daemon 5.9, agent 1.3), containers 0 MB (0 cgroups) | 158.0 MB; engine processes 158.0 MB (containerd 62.2, dockerd 95.8), containers 0 MB (0 cgroups) |
| memory after 120 s idle | 8.80 MB; agent awake; engine processes 8.8 MB (daemon 6.8, agent 2.0), containers 0 MB (0 cgroups) | 5.60 MB; agent asleep; engine processes 5.6 MB (daemon 5.6), containers 0 MB (0 cgroups) | 158.0 MB; agent awake (never sleeps); engine processes 158.0 MB (containerd 62.2, dockerd 95.8), con |
| containers left over | 0 containers | 0 containers | 0 containers |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| memory before | load 0.22, free 3573 MB, available 3551 MB, cached 0.1 GB, swap 0.0 GB (00:45:50) | load 0.46, free 3539 MB, available 3519 MB, cached 0.1 GB, swap 0.0 GB (01:35:08) | load 0.14, free 3410 MB, available 3467 MB, cached 0.2 GB, swap 0.0 GB (19:08:17) |
| 200 runs, 8 at once: time per run | load 0.77, free 3510 MB, available 3495 MB, cached 0.1 GB, swap 0.0 GB (00:45:53) | load 1.06, free 3480 MB, available 3466 MB, cached 0.1 GB, swap 0.0 GB (01:35:13) | load 2.31, free 3300 MB, available 3403 MB, cached 0.2 GB, swap 0.0 GB (19:08:24) |
| failures | load 0.77, free 3510 MB, available 3495 MB, cached 0.1 GB, swap 0.0 GB (00:45:53) | load 1.06, free 3480 MB, available 3466 MB, cached 0.1 GB, swap 0.0 GB (01:35:13) | load 2.31, free 3300 MB, available 3403 MB, cached 0.2 GB, swap 0.0 GB (19:08:24) |
| runs per second | load 0.77, free 3510 MB, available 3495 MB, cached 0.1 GB, swap 0.0 GB (00:45:53) | load 1.06, free 3480 MB, available 3466 MB, cached 0.1 GB, swap 0.0 GB (01:35:13) | load 2.31, free 3300 MB, available 3403 MB, cached 0.2 GB, swap 0.0 GB (19:08:24) |
| memory right after | load 0.77, free 3510 MB, available 3495 MB, cached 0.1 GB, swap 0.0 GB (00:45:53) | load 1.06, free 3498 MB, available 3484 MB, cached 0.1 GB, swap 0.0 GB (01:35:13) | load 2.31, free 3300 MB, available 3403 MB, cached 0.2 GB, swap 0.0 GB (19:08:24) |
| memory after 120 s idle | load 0.1, free 3573 MB, available 3558 MB, cached 0.1 GB, swap 0.0 GB (00:47:53) | load 0.14, free 3545 MB, available 3532 MB, cached 0.1 GB, swap 0.0 GB (01:37:13) | load 0.31, free 3350 MB, available 3457 MB, cached 0.2 GB, swap 0.0 GB (19:10:24) |
| containers left over | load 0.1, free 3573 MB, available 3559 MB, cached 0.1 GB, swap 0.0 GB (00:47:53) | load 0.14, free 3546 MB, available 3533 MB, cached 0.1 GB, swap 0.0 GB (01:37:13) | load 0.31, free 3351 MB, available 3458 MB, cached 0.2 GB, swap 0.0 GB (19:10:24) |

</details>

## 8. Correctness

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.06 / 0.18 | 0.08 / 0.29 | 0.19 / 0.06 |
| section took | 60 s | 76 s | 60 s |
| S2 battery: steps passed | 27 steps; of 28 | 27 steps; of 28 | 26 steps; of 28 |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| S2 battery: steps passed | load 0.2, free 230 MB, available 3409 MB, cached 3.0 GB, swap 0.0 GB (19:23:01) | load 0.32, free 2195 MB, available 3320 MB, cached 1.1 GB, swap 0.0 GB (01:38:59) | load 0.07, free 2906 MB, available 3411 MB, cached 0.6 GB, swap 0.0 GB (19:11:52) |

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
| build-legacy | pass | pass | FAIL:  / docker build --label dev.doze.h2h=1 -t h2h-s2/legacy:1 /home/srini.gue -> rc 1: the --m |
| build-buildkit-docker-driver | pass | pass | pass |
| build-output-local | pass | pass | pass |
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
| load at start / end (1 min) | 0.01 / 0.14 | 0.46 / 0.27 | 0.03 / 0.32 |
| section took | 44 s | 43 s | 56 s |
| pull postgres:16, cold image cache | 14,421.9 ms (worst 14,846.2, ±148.2, n=3); from public.ecr.aws: the registry and the network are in this number | 13,839.3 ms (worst 14,426.2, ±274.1, n=3); from public.ecr.aws: the registry and the network are in this number | 18,062.0 ms (worst 18,820.8, ±219.7, n=3); from public.ecr.aws: the registry and the network are in this number |
| first run of postgres:16 after the pull (postgres --version) | 53.3 ms (worst 65.9, ±11.8, n=3) | 23.1 ms (worst 1,246.4, ±2.06, n=3) | 220.7 ms (worst 266.3, ±22.8, n=3) |
| disk used on the host (du, allocated), images of the run present | 1,578.4 MB; /var/lib/doze-containers | 1,079.2 MB; /var/lib/kiri-h2h, /var/lib/kiri | 1,996.0 MB; /var/lib/docker, /var/lib/containerd |
| install size on the host | 8.60 MB | 7.50 MB | 139.9 MB |
| docker system df | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          8         0         1.652GB   1.652GB (100%) / Containers      0         0         0 | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          8         0         831.1MB   831.1MB (100%) / Containers      0         0         0 | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          12        0         2.089GB   575.6kB (0%) / Containers      0         0         0B  |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| pull postgres:16, cold image cache | load 0.14, free 1677 MB, available 3510 MB, cached 1.9 GB, swap 0.0 GB (18:31:40) | load 0.27, free 637 MB, available 3462 MB, cached 2.8 GB, swap 0.0 GB (18:34:35) | load 0.32, free 2146 MB, available 3346 MB, cached 1.2 GB, swap 0.0 GB (19:13:32) |
| first run of postgres:16 after the pull (postgres --version) | load 0.14, free 1677 MB, available 3510 MB, cached 1.9 GB, swap 0.0 GB (18:31:40) | load 0.27, free 637 MB, available 3462 MB, cached 2.8 GB, swap 0.0 GB (18:34:35) | load 0.32, free 2146 MB, available 3346 MB, cached 1.2 GB, swap 0.0 GB (19:13:32) |
| disk used on the host (du, allocated), images of the run present | load 0.14, free 1658 MB, available 3491 MB, cached 1.9 GB, swap 0.0 GB (18:31:40) | load 0.27, free 628 MB, available 3454 MB, cached 2.8 GB, swap 0.0 GB (18:34:35) | load 0.32, free 2069 MB, available 3304 MB, cached 1.2 GB, swap 0.0 GB (19:13:33) |
| install size on the host | load 0.14, free 1658 MB, available 3491 MB, cached 1.9 GB, swap 0.0 GB (18:31:40) | load 0.27, free 628 MB, available 3454 MB, cached 2.8 GB, swap 0.0 GB (18:34:35) | load 0.32, free 2069 MB, available 3304 MB, cached 1.2 GB, swap 0.0 GB (19:13:33) |
| docker system df | - | - | - |

</details>

## Engine and agent starts and stops caused by this run

'requested' = the harness asked; 'observed' = the product's agent process (doze-guest, kiri-init) appeared or went (includes a product's own idle sleep and a wake by `docker run`); dockerd has no agent, so only its requested starts and stops. 'VM' in the columns means the agent. Times in `vm_events.json`.

| product | requested | observed VM starts | observed VM stops |
|---|---|---|---|
| doze | VM stop 31, VM wake 1, engine+VM start 3, engine+VM stop 13 | 8 | 8 |
| kiri | VM stop 11, VM wake 3, engine+VM start 2, engine+VM stop 13 | 8 | 8 |
| dockerd | engine start 22, engine stop 22 | 0 | 0 |

First event 2026-12-02 00:07:02, last 2026-12-03 19:23:12.
