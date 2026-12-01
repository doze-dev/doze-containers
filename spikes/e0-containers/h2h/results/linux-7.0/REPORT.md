# Head-to-head: final

Every section ran with the machine idle (load below the threshold at its start and end, nothing else above 20% of a core) and names resolving.

Machine (Linux host): -, 4 cores, 3 GB, Ubuntu 26.04 LTS, kernel 7.0.0-28-generic (aarch64, apple); Docker version 29.1.3, build 29.1.3-0ubuntu4.1; Compose 2.40.3+ds1-0ubuntu1.

Each cell: median (worst, ± median absolute deviation, n runs). Memory on Linux: PSS of the product's processes (/proc/<pid>/smaps_rollup; Doze: daemon and agent; dockerd: dockerd, containerd, shims, docker-proxy; Kiri: kiri, kiri-init) plus memory.current of its containers' cgroups; each memory row's note gives the split. The agent (doze-guest, kiri-init) stands for the VM: 'agent stopped' is `dzc engine stop` (Doze), Kiri's sleep; dockerd never sleeps. CPU is utime+stime from /proc/<pid>/stat. Every row uses the docker CLI on each product's Docker API socket. Start rows through the timestamping proxy (`../idle/tsproxy.py` on CLOCK_MONOTONIC, about 1-2 ms) are split into the docker CLI's own launch and the engine's part (first connection to the last byte back). Every row records the host's load and memory (/proc/meminfo) beside it.

## Products

| | doze | kiri | dockerd |
|---|---|---|---|
| version | binaries sha256/16: {'doze-containersd': 'ab1a73248d47a2cd', 'doze-guest': '04596b8ac1671998', 'dzc': '8faa9f87df64b20e'}; installed: {'doze-containersd': '2026-12-01 18:03', 'doze-guest': '2026-12-01 18:03', 'dzc': '2026-12-01 18:03'}; repository HEAD (read-only mount): 848cc831f; run as: systemd socket activation; drop-in `--inherit --idle-exit-secs never` for the run; source: spikes/e0-containe | version: ?; binaries sha256/16: {'kiri': 'b39ee76b8765f772', 'kiri-init': '2713efacd7ec66a4'}; run as: `/opt/kiri-h2h/kiri daemon` as root, env {}; socket /run/kiri-h2h/kiri.sock; data /var/lib/kiri-h2h; source: Kiri 0.2.2 Linux release | docker engine: 29.1.3; packages: containerd 2.2.2-0ubuntu1.2, docker.io 29.1.3-0ubuntu4.1, runc 1.4.0-0ubuntu1; containerd: containerd github.com/containerd/containerd/v2 2.2.2; runc: runc version 1.4.0-0ubuntu1; cgroup driver: systemd; source: the distribution's docker.io package; run as: systemd: docker.socket, docker.service, containerd.service |

## Doze against Kiri

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | Kiri | tolerance |
|---|---|---|---|---|
| WORSE | 1. memory, agent stopped | 6.00 MB; engine processes 6.0 MB (daemon 6.0), containers 0 MB (0 cgroups) | 3.90 MB; engine processes 3.9 MB (daemon 3.9), containers 0 MB (0 cgroups) | ±0.39 |
| WORSE | 2. warm: docker run --rm alpine true | 22.3 ms (worst 29.1, ±0.99, n=10) | 16.3 ms (worst 20.6, ±2.21, n=10) | ±4.43 |
| WORSE | 2. warm: docker run --rm alpine true: engine, first connect -> last byte | 14.3 ms (worst 21.3, ±1.52, n=10) | 6.50 ms (worst 9.60, ±1.05, n=10) | ±3.04 |
| WORSE | 2. after 30 s idle | 45.7 ms (worst 53.8, ±2.10, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 32.7 ms (worst 42.2, ±1.08, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | ±4.19 |
| WORSE | 2. after 30 s idle: engine, first connect -> last byte | 27.0 ms (worst 34.7, ±2.04, n=10) | 12.8 ms (worst 15.2, ±0.54, n=10) | ±4.08 |
| WORSE | 2. after 120 s idle | 46.6 ms (worst 74.1, ±2.33, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 33.3 ms (worst 36.4, ±1.65, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | ±4.66 |
| WORSE | 2. after 120 s idle: engine, first connect -> last byte | 27.3 ms (worst 53.9, ±1.95, n=10) | 13.6 ms (worst 20.7, ±0.80, n=10) | ±3.90 |
| WORSE | 2. cold: agent stopped -> run exits: engine, first connect -> last byte | 35.4 ms (worst 40.4, ±1.92, n=10) | 23.7 ms (worst 35.0, ±1.91, n=10) | ±3.83 |
| WORSE | 2. cold: service stopped -> run exits: CLI launch -> first connect | 15.5 ms (worst 17.4, ±1.43, n=10) | 6.15 ms (worst 7.03, ±0.34, n=10) | ±2.87 |
| WORSE | 2. cold: service stopped -> run exits: engine, first connect -> last byte | 55.0 ms (worst 67.6, ±5.62, n=10) | 8.92 ms (worst 16.5, ±1.21, n=10) | ±11.2 |
| WORSE | 3. memory before (engine up, nothing running) | 8.00 MB; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.00 MB; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 0.3 MB (1 cgroups) | ±0.50 |
| WORSE | 3. memory 0 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.3 MB (1 cgroups | ±0.52 |
| WORSE | 3. memory 15 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.3 MB (1 cgroups | ±0.52 |
| WORSE | 3. memory 30 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.3 MB (1 cgroups | ±0.52 |
| WORSE | 3. memory 60 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.3 MB (1 cgroups | ±0.52 |
| WORSE | 4. 1024 MiB download through the port | 18,299.8 MB/s (worst 18,001.6, ±114.3, n=10) | 19,823.7 MB/s (worst 15,928.5, ±356.5, n=10) | ±991.2 |
| WORSE | 6. ping round trip by name (average of 20) | 0.13 ms (worst 0.14, ±0.01, n=10) | 0.11 ms (worst 0.12, ±0.00, n=10) | ±0.01 |
| WORSE | 7. memory right after | 8.60 MB; engine processes 8.6 MB (daemon 6.6, agent 2.0), containers 0 MB (0 cgroups) | 7.60 MB; engine processes 6.6 MB (daemon 5.8, agent 0.8), containers 1.0 MB (1 cgroups) | ±0.76 |
| WORSE | 9. pull postgres:16, cold image cache | 16,312.8 ms (worst 16,648.2, ±335.4, n=3); from public.ecr.aws: the registry and the network are in this numbe | 14,423.9 ms (worst 15,225.1, ±801.2, n=3); from public.ecr.aws: the registry and the network are in this numbe | ±1,602.4 |
| WORSE | 9. first run of postgres:16 after the pull (postgres --version) | 54.5 ms (worst 56.3, ±1.77, n=3) | 24.5 ms (worst 43.2, ±3.19, n=3) | ±6.38 |
| better | 1. memory, engine up, nothing running, 60 s settle | 7.70 MB; agent awake at measurement; engine processes 7.7 MB (daemon 6.1, agent 1.6), containers 0  | 9.30 MB; agent awake at measurement; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 4. | ±0.93 |
| better | 1. CPU, idle 60 s (% of one core) | 0.03 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.10 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | ±0.01 |
| better | 2. cold: service stopped -> run exits | 73.1 ms (worst 87.8, ±6.40, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socke | 120.5 ms (worst 129.0, ±2.79, n=10); the daemon stopped; timed from `kiri daemon` (nice 0) to its socket answe | ±12.8 |
| better | 3. memory 120 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 10.5 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 5.6 MB (1 cgroups | ±1.05 |
| better | 4. connect to first byte (100 connections) | 0.04 ms (worst 0.12, ±0.00, n=100) | 0.18 ms (worst 0.22, ±0.01, n=100) | ±0.02 |
| better | 4. requests/s (2000 requests, a connection each, 8 at once) | 15,418.4 req/s (worst 14,653.1, ±354.7, n=10) | 13,561.7 req/s (worst 13,412.5, ±129.0, n=10) | ±709.3 |
| better | 5. named volume: git status, 15,000 files | 10.5 ms (worst 55.7, ±0.45, n=10); the first run refreshes the index (stat data differ from the host's) | 11.9 ms (worst 58.6, ±0.52, n=10); the first run refreshes the index (stat data differ from the host's) | ±1.03 |
| better | 8. S2 battery: steps passed | 27 steps; of 28 | 24 steps; of 28 | ±0.00 |
| better | 8. battery step build-legacy | pass | FAIL |  |
| better | 8. battery step build-buildkit-docker-driver | pass | FAIL |  |
| better | 8. battery step build-output-local | pass | FAIL |  |
| better | 9. disk used on the host (du, allocated), images of the run present | 2,149.2 MB; /var/lib/doze-containers | 2,444.2 MB; /var/lib/kiri-h2h, /var/lib/kiri | ±244.4 |
| equal | 1. processes, agent stopped (count) | 1 processes; daemon 504712 | 1 processes; daemon 526167 | ±0.00 |
| equal | 1. processes, engine up, nothing running (count) | 2 processes; daemon 504712, agent 504879 | 2 processes; daemon 526167, agent 526424 | ±0.00 |
| equal | 2. warm: docker run --rm alpine true: CLI launch -> first connect | 5.33 ms (worst 6.02, ±0.13, n=10) | 6.32 ms (worst 8.44, ±0.70, n=10) | ±1.41 |
| equal | 2. after 30 s idle: CLI launch -> first connect | 16.6 ms (worst 17.3, ±0.57, n=10) | 15.7 ms (worst 16.6, ±0.65, n=10) | ±1.29 |
| equal | 2. after 120 s idle: CLI launch -> first connect | 16.3 ms (worst 17.5, ±0.30, n=10) | 16.1 ms (worst 17.3, ±0.75, n=10) | ±1.50 |
| equal | 2. cold: agent stopped -> run exits | 54.3 ms (worst 59.2, ±2.92, n=10); the run wakes the VM itself | 47.8 ms (worst 52.2, ±4.01, n=10); the run wakes the VM itself | ±8.01 |
| equal | 2. cold: agent stopped -> run exits: CLI launch -> first connect | 16.1 ms (worst 17.2, ±0.57, n=10) | 16.0 ms (worst 17.1, ±0.61, n=10) | ±1.22 |
| equal | 3. workload time (1,000,000 rows: create, index, query) | 1,791.2 ms (worst 1,825.3, ±16.5, n=10) | 1,775.9 ms (worst 1,818.0, ±11.9, n=10) | ±88.8 |
| equal | 3. memory, highest while the workload ran | 1,117.8 MB (worst 1,356.1, ±238.2, n=10); the highest: engine processes 8.2 MB (daemon 6.2, agent 2.0), contai | 1,208.0 MB (worst 1,446.7, ±238.7, n=10); the highest: engine processes 4.9 MB (daemon 4.2, agent 0.7), contai | ±477.4 |
| equal | 3. memory, postgres idle after the workload | 1,355.7 MB; engine processes 8.2 MB (daemon 6.2, agent 2.0), containers 1347.5 MB (1 cgroups) | 1,446.7 MB; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 1441.8 MB (2 cgroups) | ±144.7 |
| equal | 5. bind mount: stat walk of 20,000 files | 69.7 ms (worst 75.2, ±1.10, n=10) | 68.2 ms (worst 71.1, ±0.27, n=10) | ±3.41 |
| equal | 5. bind mount: read 20,000 files | 75.1 ms (worst 78.4, ±0.73, n=10) | 75.7 ms (worst 76.9, ±0.95, n=10) | ±3.78 |
| equal | 5. bind mount: write 5,000 small files | 39.7 ms (worst 41.7, ±0.60, n=10) | 40.5 ms (worst 42.7, ±0.83, n=10) | ±2.03 |
| equal | 5. bind mount: 1024 MiB sequential write (fsync) | 7,967.8 MiB/s (worst 2,139.3, ±2,054.1, n=10) | 6,825.3 MiB/s (worst 2,596.7, ±3,004.8, n=10) | ±6,009.5 |
| equal | 5. bind mount: 1024 MiB sequential read (just written: may be cached) | 33,930.1 MiB/s (worst 33,804.8, ±55.8, n=10) | 33,896.5 MiB/s (worst 33,362.7, ±53.9, n=10) | ±1,694.8 |
| equal | 5. named volume: stat walk of 20,000 files | 69.0 ms (worst 73.9, ±0.58, n=10) | 69.6 ms (worst 71.1, ±0.84, n=10) | ±3.48 |
| equal | 5. named volume: read 20,000 files | 75.3 ms (worst 77.7, ±1.22, n=10) | 75.8 ms (worst 77.4, ±0.72, n=10) | ±3.79 |
| equal | 5. named volume: write 5,000 small files | 39.7 ms (worst 44.2, ±0.82, n=10) | 39.5 ms (worst 40.9, ±0.31, n=10) | ±1.98 |
| equal | 5. named volume: 1024 MiB sequential write (fsync) | 9,440.3 MiB/s (worst 4,345.6, ±574.4, n=10) | 8,507.9 MiB/s (worst 4,390.8, ±2,270.9, n=10) | ±4,541.8 |
| equal | 5. named volume: 1024 MiB sequential read (just written: may be cached) | 33,840.3 MiB/s (worst 33,590.3, ±45.8, n=10) | 33,877.3 MiB/s (worst 33,788.8, ±67.1, n=10) | ±1,693.9 |
| equal | 5. container layer: stat walk of 20,000 files | 75.0 ms (worst 80.3, ±1.39, n=10) | 73.9 ms (worst 78.5, ±0.65, n=10) | ±3.70 |
| equal | 5. container layer: read 20,000 files | 84.2 ms (worst 92.7, ±1.05, n=10) | 83.5 ms (worst 90.3, ±0.41, n=10) | ±4.18 |
| equal | 5. container layer: write 5,000 small files | 51.3 ms (worst 53.3, ±0.79, n=10) | 50.4 ms (worst 51.7, ±0.38, n=10) | ±2.52 |
| equal | 5. container layer: 1024 MiB sequential write (fsync) | 9,088.4 MiB/s (worst 4,306.5, ±754.2, n=10) | 6,961.3 MiB/s (worst 4,486.0, ±2,272.4, n=10) | ±4,544.9 |
| equal | 5. container layer: 1024 MiB sequential read (just written: may be cached) | 33,917.1 MiB/s (worst 33,582.3, ±89.9, n=10) | 33,933.7 MiB/s (worst 33,455.9, ±40.3, n=10) | ±1,696.7 |
| equal | 5. bind mount: git status, 15,000 files | 11.0 ms (worst 19.9, ±0.56, n=10); the first run refreshes the index (stat data differ from the host's) | 11.0 ms (worst 16.2, ±0.38, n=10); the first run refreshes the index (stat data differ from the host's) | ±1.11 |
| equal | 5. container layer: git status, 15,000 files | 11.7 ms (worst 63.9, ±0.31, n=10); the first run refreshes the index (stat data differ from the host's) | 11.5 ms (worst 63.7, ±0.35, n=10); the first run refreshes the index (stat data differ from the host's) | ±0.71 |
| equal | 6. TCP throughput, 1024 MiB container to container | 6,700.9 MB/s (worst 6,475.1, ±32.1, n=10) | 6,605.0 MB/s (worst 6,443.2, ±63.2, n=10) | ±330.2 |
| equal | 7. memory before | 8.30 MB; engine processes 8.3 MB (daemon 6.3, agent 2.0), containers 0 MB (0 cgroups) | 8.20 MB; engine processes 7.2 MB (daemon 6.5, agent 0.7), containers 1.0 MB (1 cgroups) | ±0.82 |
| equal | 7. 200 runs, 8 at once: time per run | 105.2 ms (worst 174.5, ±15.1, n=200) | 104.7 ms (worst 172.3, ±10.8, n=200) | ±30.2 |
| equal | 7. failures | 0 runs | 0 runs | ±0.00 |
| equal | 7. runs per second | 74.3 runs/s | 75.5 runs/s | ±7.55 |
| equal | 7. memory after 120 s idle | 8.60 MB; agent awake; engine processes 8.6 MB (daemon 6.6, agent 2.0), containers 0 MB (0 cgroups) | 7.90 MB; agent awake; engine processes 6.6 MB (daemon 5.8, agent 0.8), containers 1.3 MB (1 cgroups | ±0.79 |
| equal | 7. containers left over | 0 containers | 0 containers | ±0.00 |
| equal | 8. differential: cases the same as Moby | 20 | 20 | exact |
| Doze only | 4. first byte, container asleep (Doze only) | 29.8 ms (worst 34.5, ±2.52, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep (Doze's dev.doze.sleep label) |  |
| Doze only | 4. first byte, container and agent asleep (Doze only) | 35.8 ms (worst 38.8, ±2.61, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep |  |

## Doze against dockerd

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | dockerd | tolerance |
|---|---|---|---|---|
| WORSE | 4. requests/s (2000 requests, a connection each, 8 at once) | 15,418.4 req/s (worst 14,653.1, ±354.7, n=10) | 19,402.9 req/s (worst 17,771.1, ±250.0, n=10) | ±970.1 |
| WORSE | 4. 1024 MiB download through the port | 18,299.8 MB/s (worst 18,001.6, ±114.3, n=10) | 19,751.7 MB/s (worst 18,434.0, ±689.7, n=10) | ±1,379.5 |
| better | 1. processes, agent stopped (count) | 1 processes; daemon 504712 | 2 processes; never sleeps: nothing was stopped; containerd 582241, dockerd 582264 | ±0.00 |
| better | 1. memory, agent stopped | 6.00 MB; engine processes 6.0 MB (daemon 6.0), containers 0 MB (0 cgroups) | 178.3 MB; never sleeps: nothing was stopped; engine processes 178.3 MB (containerd 74.5, dockerd 103 | ±17.8 |
| better | 1. memory, engine up, nothing running, 60 s settle | 7.70 MB; agent awake at measurement; engine processes 7.7 MB (daemon 6.1, agent 1.6), containers 0  | 178.3 MB; agent awake (never sleeps) at measurement; engine processes 178.3 MB (containerd 74.5, doc | ±17.8 |
| better | 1. CPU, idle 60 s (% of one core) | 0.03 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.12 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake (never sleeps) at | ±0.01 |
| better | 2. warm: docker run --rm alpine true | 22.3 ms (worst 29.1, ±0.99, n=10) | 105.1 ms (worst 131.6, ±1.75, n=10) | ±5.25 |
| better | 2. warm: docker run --rm alpine true: engine, first connect -> last byte | 14.3 ms (worst 21.3, ±1.52, n=10) | 97.5 ms (worst 122.9, ±1.96, n=10) | ±4.87 |
| better | 2. after 30 s idle | 45.7 ms (worst 53.8, ±2.10, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 138.4 ms (worst 148.6, ±6.58, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awak | ±13.2 |
| better | 2. after 30 s idle: engine, first connect -> last byte | 27.0 ms (worst 34.7, ±2.04, n=10) | 120.7 ms (worst 130.0, ±6.12, n=10) | ±12.2 |
| better | 2. after 120 s idle | 46.6 ms (worst 74.1, ±2.33, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, a | 137.8 ms (worst 157.7, ±4.19, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awak | ±8.38 |
| better | 2. after 120 s idle: engine, first connect -> last byte | 27.3 ms (worst 53.9, ±1.95, n=10) | 120.5 ms (worst 134.1, ±2.70, n=10) | ±6.02 |
| better | 2. cold: service stopped -> run exits | 73.1 ms (worst 87.8, ±6.40, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socke | 449.0 ms (worst 483.1, ±5.85, n=10); `systemctl stop docker.service docker.socket containerd.service`, then `s | ±22.4 |
| better | 2. cold: service stopped -> run exits: engine, first connect -> last byte | 55.0 ms (worst 67.6, ±5.62, n=10) | 431.6 ms (worst 465.1, ±5.47, n=10) | ±21.6 |
| better | 3. memory before (engine up, nothing running) | 8.00 MB; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 182.0 MB; engine processes 182.0 MB (containerd 75.9, dockerd 106.1), containers 0 MB (0 cgroups) | ±18.2 |
| better | 3. memory, postgres idle after the workload | 1,355.7 MB; engine processes 8.2 MB (daemon 6.2, agent 2.0), containers 1347.5 MB (1 cgroups) | 1,637.6 MB; engine processes 196.8 MB (containerd 76.9, dockerd 108.4, shim 11.5), containers 1440.8 M | ±163.8 |
| better | 3. memory 0 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 185.5 MB; agent awake (never sleeps); engine processes 185.5 MB (containerd 77.0, dockerd 108.5), co | ±18.6 |
| better | 3. memory 15 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 185.5 MB; agent awake (never sleeps); engine processes 185.5 MB (containerd 77.0, dockerd 108.5), co | ±18.6 |
| better | 3. memory 30 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 185.5 MB; agent awake (never sleeps); engine processes 185.5 MB (containerd 77.0, dockerd 108.5), co | ±18.6 |
| better | 3. memory 60 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 185.6 MB; agent awake (never sleeps); engine processes 185.6 MB (containerd 77.1, dockerd 108.5), co | ±18.6 |
| better | 3. memory 120 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 181.2 MB; agent awake (never sleeps); engine processes 181.2 MB (containerd 76.3, dockerd 104.9), co | ±18.1 |
| better | 4. connect to first byte (100 connections) | 0.04 ms (worst 0.12, ±0.00, n=100) | 0.14 ms (worst 0.19, ±0.01, n=100) | ±0.02 |
| better | 5. bind mount: stat walk of 20,000 files | 69.7 ms (worst 75.2, ±1.10, n=10) | 78.7 ms (worst 81.6, ±0.65, n=10) | ±3.93 |
| better | 5. bind mount: read 20,000 files | 75.1 ms (worst 78.4, ±0.73, n=10) | 86.0 ms (worst 87.2, ±0.24, n=10) | ±4.30 |
| better | 5. bind mount: write 5,000 small files | 39.7 ms (worst 41.7, ±0.60, n=10) | 42.5 ms (worst 43.1, ±0.33, n=10) | ±2.13 |
| better | 5. named volume: stat walk of 20,000 files | 69.0 ms (worst 73.9, ±0.58, n=10) | 78.7 ms (worst 80.0, ±0.37, n=10) | ±3.93 |
| better | 5. named volume: read 20,000 files | 75.3 ms (worst 77.7, ±1.22, n=10) | 87.2 ms (worst 88.6, ±0.24, n=10) | ±4.36 |
| better | 5. named volume: write 5,000 small files | 39.7 ms (worst 44.2, ±0.82, n=10) | 43.3 ms (worst 45.8, ±1.41, n=10) | ±2.82 |
| better | 5. container layer: stat walk of 20,000 files | 75.0 ms (worst 80.3, ±1.39, n=10) | 83.9 ms (worst 89.5, ±0.97, n=10) | ±4.19 |
| better | 5. container layer: read 20,000 files | 84.2 ms (worst 92.7, ±1.05, n=10) | 94.2 ms (worst 103.5, ±0.89, n=10) | ±4.71 |
| better | 5. bind mount: git status, 15,000 files | 11.0 ms (worst 19.9, ±0.56, n=10); the first run refreshes the index (stat data differ from the host's) | 15.4 ms (worst 20.3, ±1.09, n=10); the first run refreshes the index (stat data differ from the host's) | ±2.18 |
| better | 5. named volume: git status, 15,000 files | 10.5 ms (worst 55.7, ±0.45, n=10); the first run refreshes the index (stat data differ from the host's) | 14.6 ms (worst 66.2, ±0.47, n=10); the first run refreshes the index (stat data differ from the host's) | ±0.94 |
| better | 5. container layer: git status, 15,000 files | 11.7 ms (worst 63.9, ±0.31, n=10); the first run refreshes the index (stat data differ from the host's) | 15.8 ms (worst 74.3, ±0.28, n=10); the first run refreshes the index (stat data differ from the host's) | ±0.79 |
| better | 7. memory before | 8.30 MB; engine processes 8.3 MB (daemon 6.3, agent 2.0), containers 0 MB (0 cgroups) | 198.9 MB; engine processes 198.9 MB (containerd 80.8, dockerd 118.1), containers 0 MB (0 cgroups) | ±19.9 |
| better | 7. 200 runs, 8 at once: time per run | 105.2 ms (worst 174.5, ±15.1, n=200) | 325.5 ms (worst 432.8, ±25.9, n=200) | ±51.8 |
| better | 7. runs per second | 74.3 runs/s | 24.3 runs/s | ±2.43 |
| better | 7. memory right after | 8.60 MB; engine processes 8.6 MB (daemon 6.6, agent 2.0), containers 0 MB (0 cgroups) | 250.5 MB; engine processes 250.5 MB (containerd 92.1, dockerd 158.4), containers 0 MB (0 cgroups) | ±25.1 |
| better | 7. memory after 120 s idle | 8.60 MB; agent awake; engine processes 8.6 MB (daemon 6.6, agent 2.0), containers 0 MB (0 cgroups) | 250.5 MB; agent awake (never sleeps); engine processes 250.5 MB (containerd 92.1, dockerd 158.4), co | ±25.1 |
| better | 8. S2 battery: steps passed | 27 steps; of 28 | 26 steps; of 28 | ±0.00 |
| better | 8. battery step build-legacy | pass | FAIL |  |
| better | 9. pull postgres:16, cold image cache | 16,312.8 ms (worst 16,648.2, ±335.4, n=3); from public.ecr.aws: the registry and the network are in this numbe | 18,902.5 ms (worst 19,072.0, ±51.8, n=3); from public.ecr.aws: the registry and the network are in this number | ±945.1 |
| better | 9. first run of postgres:16 after the pull (postgres --version) | 54.5 ms (worst 56.3, ±1.77, n=3) | 194.2 ms (worst 196.2, ±1.99, n=3) | ±9.71 |
| equal | 1. processes, engine up, nothing running (count) | 2 processes; daemon 504712, agent 504879 | 2 processes; containerd 582241, dockerd 582264 | ±0.00 |
| equal | 2. warm: docker run --rm alpine true: CLI launch -> first connect | 5.33 ms (worst 6.02, ±0.13, n=10) | 5.37 ms (worst 6.50, ±0.08, n=10) | ±0.27 |
| equal | 2. after 30 s idle: CLI launch -> first connect | 16.6 ms (worst 17.3, ±0.57, n=10) | 16.2 ms (worst 17.4, ±0.87, n=10) | ±1.73 |
| equal | 2. after 120 s idle: CLI launch -> first connect | 16.3 ms (worst 17.5, ±0.30, n=10) | 16.0 ms (worst 21.4, ±2.24, n=10) | ±4.48 |
| equal | 2. cold: service stopped -> run exits: CLI launch -> first connect | 15.5 ms (worst 17.4, ±1.43, n=10) | 14.7 ms (worst 17.8, ±1.89, n=10) | ±3.79 |
| equal | 3. workload time (1,000,000 rows: create, index, query) | 1,791.2 ms (worst 1,825.3, ±16.5, n=10) | 1,828.8 ms (worst 1,908.8, ±15.4, n=10) | ±91.4 |
| equal | 3. memory, highest while the workload ran | 1,117.8 MB (worst 1,356.1, ±238.2, n=10); the highest: engine processes 8.2 MB (daemon 6.2, agent 2.0), contai | 1,399.5 MB (worst 1,638.5, ±238.7, n=10); the highest: engine processes 196.7 MB (containerd 76.9, dockerd 108 | ±477.4 |
| equal | 5. bind mount: 1024 MiB sequential write (fsync) | 7,967.8 MiB/s (worst 2,139.3, ±2,054.1, n=10) | 7,026.9 MiB/s (worst 2,377.9, ±2,830.0, n=10) | ±5,660.0 |
| equal | 5. bind mount: 1024 MiB sequential read (just written: may be cached) | 33,930.1 MiB/s (worst 33,804.8, ±55.8, n=10) | 33,926.6 MiB/s (worst 33,828.3, ±66.1, n=10) | ±1,696.3 |
| equal | 5. named volume: 1024 MiB sequential write (fsync) | 9,440.3 MiB/s (worst 4,345.6, ±574.4, n=10) | 8,694.2 MiB/s (worst 4,140.4, ±2,073.7, n=10) | ±4,147.4 |
| equal | 5. named volume: 1024 MiB sequential read (just written: may be cached) | 33,840.3 MiB/s (worst 33,590.3, ±45.8, n=10) | 33,861.3 MiB/s (worst 33,298.8, ±71.6, n=10) | ±1,693.1 |
| equal | 5. container layer: write 5,000 small files | 51.3 ms (worst 53.3, ±0.79, n=10) | 52.8 ms (worst 54.0, ±0.25, n=10) | ±2.64 |
| equal | 5. container layer: 1024 MiB sequential write (fsync) | 9,088.4 MiB/s (worst 4,306.5, ±754.2, n=10) | 9,775.9 MiB/s (worst 4,056.8, ±326.9, n=10) | ±1,508.4 |
| equal | 5. container layer: 1024 MiB sequential read (just written: may be cached) | 33,917.1 MiB/s (worst 33,582.3, ±89.9, n=10) | 33,798.4 MiB/s (worst 33,552.1, ±87.5, n=10) | ±1,689.9 |
| equal | 6. ping round trip by name (average of 20) | 0.13 ms (worst 0.14, ±0.01, n=10) | 0.13 ms (worst 0.14, ±0.01, n=10) | ±0.01 |
| equal | 6. TCP throughput, 1024 MiB container to container | 6,700.9 MB/s (worst 6,475.1, ±32.1, n=10) | 6,597.2 MB/s (worst 6,420.2, ±112.9, n=10) | ±329.9 |
| equal | 7. failures | 0 runs | 0 runs | ±0.00 |
| equal | 7. containers left over | 0 containers | 0 containers | ±0.00 |
| equal | 9. disk used on the host (du, allocated), images of the run present | 2,149.2 MB; /var/lib/doze-containers | 1,996.3 MB; /var/lib/docker, /var/lib/containerd | ±199.6 |
| Doze only | 2. cold: agent stopped -> run exits | 54.3 ms (worst 59.2, ±2.92, n=10); the run wakes the VM itself | not supported: never sleeps: no agent to stop (see 'cold: service stopped') |  |
| Doze only | 4. first byte, container asleep (Doze only) | 29.8 ms (worst 34.5, ±2.52, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep (Doze's dev.doze.sleep label) |  |
| Doze only | 4. first byte, container and agent asleep (Doze only) | 35.8 ms (worst 38.8, ±2.61, n=10); phase after each request: running, running, running, running, running, runn | not supported: no per-container sleep |  |

## 1. Idle

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.28 / 0.09 | 0.15 / 0.07 | 0.07 / 0.04 |
| section took | 125 s | 125 s | 125 s |
| processes, agent stopped (count) | 1 processes; daemon 504712 | 1 processes; daemon 526167 | 2 processes; never sleeps: nothing was stopped; containerd 582241, dockerd 582264 |
| memory, agent stopped | 6.00 MB; engine processes 6.0 MB (daemon 6.0), containers 0 MB (0 cgroups) | 3.90 MB; engine processes 3.9 MB (daemon 3.9), containers 0 MB (0 cgroups) | 178.3 MB; never sleeps: nothing was stopped; engine processes 178.3 MB (containerd 74.5, dockerd 103 |
| agent state at 'stopped' | asleep | asleep | awake (never sleeps) |
| processes, engine up, nothing running (count) | 2 processes; daemon 504712, agent 504879 | 2 processes; daemon 526167, agent 526424 | 2 processes; containerd 582241, dockerd 582264 |
| memory, engine up, nothing running, 60 s settle | 7.70 MB; agent awake at measurement; engine processes 7.7 MB (daemon 6.1, agent 1.6), containers 0  | 9.30 MB; agent awake at measurement; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 4. | 178.3 MB; agent awake (never sleeps) at measurement; engine processes 178.3 MB (containerd 74.5, doc |
| CPU, idle 60 s (% of one core) | 0.03 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.10 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake at the end | 0.12 % core; utime+stime from /proc/<pid>/stat of the engine's processes; agent awake (never sleeps) at |
| energy impact (top POWER, idle, summed) | not supported: not applicable on Linux | not supported: not applicable on Linux | not supported: not applicable on Linux |
| energy (powermetrics) | not supported: not applicable on Linux | not supported: not applicable on Linux | not supported: not applicable on Linux |
| background: default Colima (not ours) memory | not supported: not on Linux | not supported: not on Linux | not supported: not on Linux |
| background: default Colima CPU over 10 s (% core) | not supported: not on Linux | not supported: not on Linux | not supported: not on Linux |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| processes, agent stopped (count) | load 0.26, free 3354 MB, available 3369 MB, cached 0.1 GB, swap 0.0 GB (18:04:42) | load 0.14, free 3253 MB, available 3323 MB, cached 0.2 GB, swap 0.0 GB (18:48:28) | load 0.06, free 3146 MB, available 3258 MB, cached 0.2 GB, swap 0.0 GB (19:40:31) |
| memory, agent stopped | load 0.26, free 3354 MB, available 3369 MB, cached 0.1 GB, swap 0.0 GB (18:04:42) | load 0.14, free 3253 MB, available 3323 MB, cached 0.2 GB, swap 0.0 GB (18:48:28) | load 0.06, free 3146 MB, available 3258 MB, cached 0.2 GB, swap 0.0 GB (19:40:31) |
| agent state at 'stopped' | - | - | - |
| processes, engine up, nothing running (count) | load 0.09, free 3370 MB, available 3387 MB, cached 0.1 GB, swap 0.0 GB (18:05:42) | load 0.1, free 3247 MB, available 3344 MB, cached 0.2 GB, swap 0.0 GB (18:49:28) | load 0.02, free 3142 MB, available 3271 MB, cached 0.2 GB, swap 0.0 GB (19:41:31) |
| memory, engine up, nothing running, 60 s settle | load 0.09, free 3370 MB, available 3387 MB, cached 0.1 GB, swap 0.0 GB (18:05:42) | load 0.1, free 3247 MB, available 3344 MB, cached 0.2 GB, swap 0.0 GB (18:49:28) | load 0.02, free 3142 MB, available 3271 MB, cached 0.2 GB, swap 0.0 GB (19:41:31) |
| CPU, idle 60 s (% of one core) | load 0.09, free 3354 MB, available 3382 MB, cached 0.2 GB, swap 0.0 GB (18:06:42) | load 0.07, free 3266 MB, available 3365 MB, cached 0.2 GB, swap 0.0 GB (18:50:28) | load 0.04, free 3151 MB, available 3280 MB, cached 0.2 GB, swap 0.0 GB (19:42:31) |
| energy impact (top POWER, idle, summed) | - | - | - |
| energy (powermetrics) | - | - | - |
| background: default Colima (not ours) memory | - | - | - |
| background: default Colima CPU over 10 s (% core) | - | - | - |

</details>

## 2. Start

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.05 / 0.0 | 0.04 / 0.06 | 0.02 / 0.0 |
| section took | 1546 s | 2051 s | 1531 s |
| warm: docker run --rm alpine true | 22.3 ms (worst 29.1, ±0.99, n=10) | 16.3 ms (worst 20.6, ±2.21, n=10) | 105.1 ms (worst 131.6, ±1.75, n=10) |
| warm: docker run --rm alpine true: CLI launch -> first connect | 5.33 ms (worst 6.02, ±0.13, n=10) | 6.32 ms (worst 8.44, ±0.70, n=10) | 5.37 ms (worst 6.50, ±0.08, n=10) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | 14.3 ms (worst 21.3, ±1.52, n=10) | 6.50 ms (worst 9.60, ±1.05, n=10) | 97.5 ms (worst 122.9, ±1.96, n=10) |
| after 30 s idle | 45.7 ms (worst 53.8, ±2.10, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 32.7 ms (worst 42.2, ±1.08, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 138.4 ms (worst 148.6, ±6.58, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awake (never sleeps), |
| after 30 s idle: CLI launch -> first connect | 16.6 ms (worst 17.3, ±0.57, n=10) | 15.7 ms (worst 16.6, ±0.65, n=10) | 16.2 ms (worst 17.4, ±0.87, n=10) |
| after 30 s idle: engine, first connect -> last byte | 27.0 ms (worst 34.7, ±2.04, n=10) | 12.8 ms (worst 15.2, ±0.54, n=10) | 120.7 ms (worst 130.0, ±6.12, n=10) |
| after 120 s idle | 46.6 ms (worst 74.1, ±2.33, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 33.3 ms (worst 36.4, ±1.65, n=10); VM state after each run: awake, awake, awake, awake, awake, awake, awake, awake, awake, aw | 137.8 ms (worst 157.7, ±4.19, n=10); VM state after each run: awake (never sleeps), awake (never sleeps), awake (never sleeps), |
| after 120 s idle: CLI launch -> first connect | 16.3 ms (worst 17.5, ±0.30, n=10) | 16.1 ms (worst 17.3, ±0.75, n=10) | 16.0 ms (worst 21.4, ±2.24, n=10) |
| after 120 s idle: engine, first connect -> last byte | 27.3 ms (worst 53.9, ±1.95, n=10) | 13.6 ms (worst 20.7, ±0.80, n=10) | 120.5 ms (worst 134.1, ±2.70, n=10) |
| cold: agent stopped -> run exits | 54.3 ms (worst 59.2, ±2.92, n=10); the run wakes the VM itself | 47.8 ms (worst 52.2, ±4.01, n=10); the run wakes the VM itself | not supported: never sleeps: no agent to stop (see 'cold: service stopped') |
| cold: agent stopped -> run exits: CLI launch -> first connect | 16.1 ms (worst 17.2, ±0.57, n=10) | 16.0 ms (worst 17.1, ±0.61, n=10) | (not measured) |
| cold: agent stopped -> run exits: engine, first connect -> last byte | 35.4 ms (worst 40.4, ±1.92, n=10) | 23.7 ms (worst 35.0, ±1.91, n=10) | (not measured) |
| cold: service stopped -> run exits | 73.1 ms (worst 87.8, ±6.40, n=10); `dzc engine stop`, then `systemctl stop doze-containers.service` (the socket left listenin | 120.5 ms (worst 129.0, ±2.79, n=10); the daemon stopped; timed from `kiri daemon` (nice 0) to its socket answering, then the ru | 449.0 ms (worst 483.1, ±5.85, n=10); `systemctl stop docker.service docker.socket containerd.service`, then `systemctl start do |
| cold: service stopped -> run exits: CLI launch -> first connect | 15.5 ms (worst 17.4, ±1.43, n=10) | 6.15 ms (worst 7.03, ±0.34, n=10) | 14.7 ms (worst 17.8, ±1.89, n=10) |
| cold: service stopped -> run exits: engine, first connect -> last byte | 55.0 ms (worst 67.6, ±5.62, n=10) | 8.92 ms (worst 16.5, ±1.21, n=10) | 431.6 ms (worst 465.1, ±5.47, n=10) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| warm: docker run --rm alpine true | load 0.05, free 3347 MB, available 3378 MB, cached 0.2 GB, swap 0.0 GB (18:07:18) | load 0.03, free 3258 MB, available 3362 MB, cached 0.2 GB, swap 0.0 GB (18:51:04) | load 0.02, free 3149 MB, available 3282 MB, cached 0.3 GB, swap 0.0 GB (19:43:07) |
| warm: docker run --rm alpine true: CLI launch -> first connect | load 0.05, free 3301 MB, available 3353 MB, cached 0.2 GB, swap 0.0 GB (18:07:18) | load 0.03, free 3214 MB, available 3323 MB, cached 0.2 GB, swap 0.0 GB (18:51:04) | load 0.02, free 3074 MB, available 3246 MB, cached 0.3 GB, swap 0.0 GB (19:43:08) |
| warm: docker run --rm alpine true: engine, first connect -> last byte | load 0.05, free 3301 MB, available 3353 MB, cached 0.2 GB, swap 0.0 GB (18:07:18) | load 0.03, free 3214 MB, available 3323 MB, cached 0.2 GB, swap 0.0 GB (18:51:04) | load 0.02, free 3074 MB, available 3246 MB, cached 0.3 GB, swap 0.0 GB (19:43:08) |
| after 30 s idle | load 0.05, free 3301 MB, available 3353 MB, cached 0.2 GB, swap 0.0 GB (18:07:18) | load 0.03, free 3215 MB, available 3325 MB, cached 0.2 GB, swap 0.0 GB (18:51:04) | load 0.02, free 3074 MB, available 3246 MB, cached 0.3 GB, swap 0.0 GB (19:43:08) |
| after 30 s idle: CLI launch -> first connect | load 0.03, free 3334 MB, available 3388 MB, cached 0.2 GB, swap 0.0 GB (18:12:19) | load 0.0, free 3246 MB, available 3356 MB, cached 0.2 GB, swap 0.0 GB (18:56:05) | load 0.08, free 3074 MB, available 3251 MB, cached 0.3 GB, swap 0.0 GB (19:48:10) |
| after 30 s idle: engine, first connect -> last byte | load 0.03, free 3334 MB, available 3388 MB, cached 0.2 GB, swap 0.0 GB (18:12:19) | load 0.0, free 3246 MB, available 3356 MB, cached 0.2 GB, swap 0.0 GB (18:56:05) | load 0.08, free 3074 MB, available 3251 MB, cached 0.3 GB, swap 0.0 GB (19:48:10) |
| after 120 s idle | load 0.03, free 3330 MB, available 3384 MB, cached 0.2 GB, swap 0.0 GB (18:12:19) | load 0.0, free 3246 MB, available 3356 MB, cached 0.2 GB, swap 0.0 GB (18:56:05) | load 0.08, free 3074 MB, available 3251 MB, cached 0.3 GB, swap 0.0 GB (19:48:10) |
| after 120 s idle: CLI launch -> first connect | load 0.0, free 3312 MB, available 3367 MB, cached 0.2 GB, swap 0.0 GB (18:32:20) | load 0.11, free 3230 MB, available 3341 MB, cached 0.2 GB, swap 0.0 GB (19:16:06) | load 0.0, free 3046 MB, available 3273 MB, cached 0.3 GB, swap 0.0 GB (20:08:12) |
| after 120 s idle: engine, first connect -> last byte | load 0.0, free 3312 MB, available 3367 MB, cached 0.2 GB, swap 0.0 GB (18:32:20) | load 0.11, free 3230 MB, available 3341 MB, cached 0.2 GB, swap 0.0 GB (19:16:06) | load 0.0, free 3046 MB, available 3273 MB, cached 0.3 GB, swap 0.0 GB (20:08:12) |
| cold: agent stopped -> run exits | load 0.0, free 3312 MB, available 3367 MB, cached 0.2 GB, swap 0.0 GB (18:32:20) | load 0.11, free 3236 MB, available 3346 MB, cached 0.2 GB, swap 0.0 GB (19:16:06) | - |
| cold: agent stopped -> run exits: CLI launch -> first connect | load 0.0, free 3291 MB, available 3347 MB, cached 0.2 GB, swap 0.0 GB (18:32:41) | load 0.08, free 3227 MB, available 3338 MB, cached 0.2 GB, swap 0.0 GB (19:16:27) | - |
| cold: agent stopped -> run exits: engine, first connect -> last byte | load 0.0, free 3291 MB, available 3347 MB, cached 0.2 GB, swap 0.0 GB (18:32:41) | load 0.08, free 3227 MB, available 3338 MB, cached 0.2 GB, swap 0.0 GB (19:16:27) | - |
| cold: service stopped -> run exits | load 0.0, free 3287 MB, available 3342 MB, cached 0.2 GB, swap 0.0 GB (18:32:41) | load 0.08, free 3219 MB, available 3330 MB, cached 0.2 GB, swap 0.0 GB (19:16:27) | load 0.0, free 3046 MB, available 3273 MB, cached 0.3 GB, swap 0.0 GB (20:08:12) |
| cold: service stopped -> run exits: CLI launch -> first connect | load 0.0, free 3248 MB, available 3306 MB, cached 0.2 GB, swap 0.0 GB (18:33:03) | load 0.07, free 3232 MB, available 3350 MB, cached 0.2 GB, swap 0.0 GB (19:25:14) | load 0.0, free 2988 MB, available 3232 MB, cached 0.4 GB, swap 0.0 GB (20:08:37) |
| cold: service stopped -> run exits: engine, first connect -> last byte | load 0.0, free 3248 MB, available 3306 MB, cached 0.2 GB, swap 0.0 GB (18:33:03) | load 0.07, free 3232 MB, available 3350 MB, cached 0.2 GB, swap 0.0 GB (19:25:14) | load 0.0, free 2988 MB, available 3232 MB, cached 0.4 GB, swap 0.0 GB (20:08:37) |

</details>

## 3. Memory over a workload

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.15 / 0.05 | 0.04 / 0.12 | 0.0 / 0.06 |
| section took | 139 s | 139 s | 139 s |
| memory before (engine up, nothing running) | 8.00 MB; engine processes 8.0 MB (daemon 6.1, agent 1.9), containers 0 MB (0 cgroups) | 5.00 MB; engine processes 4.7 MB (daemon 4.0, agent 0.7), containers 0.3 MB (1 cgroups) | 182.0 MB; engine processes 182.0 MB (containerd 75.9, dockerd 106.1), containers 0 MB (0 cgroups) |
| workload time (1,000,000 rows: create, index, query) | 1,791.2 ms (worst 1,825.3, ±16.5, n=10) | 1,775.9 ms (worst 1,818.0, ±11.9, n=10) | 1,828.8 ms (worst 1,908.8, ±15.4, n=10) |
| memory, highest while the workload ran | 1,117.8 MB (worst 1,356.1, ±238.2, n=10); the highest: engine processes 8.2 MB (daemon 6.2, agent 2.0), containers 1347.9 MB (1 cgro | 1,208.0 MB (worst 1,446.7, ±238.7, n=10); the highest: engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 1441.8 MB (2 cgro | 1,399.5 MB (worst 1,638.5, ±238.7, n=10); the highest: engine processes 196.7 MB (containerd 76.9, dockerd 108.4, shim 11.4), contai |
| memory, postgres idle after the workload | 1,355.7 MB; engine processes 8.2 MB (daemon 6.2, agent 2.0), containers 1347.5 MB (1 cgroups) | 1,446.7 MB; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 1441.8 MB (2 cgroups) | 1,637.6 MB; engine processes 196.8 MB (containerd 76.9, dockerd 108.4, shim 11.5), containers 1440.8 M |
| memory 0 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.3 MB (1 cgroups | 185.5 MB; agent awake (never sleeps); engine processes 185.5 MB (containerd 77.0, dockerd 108.5), co |
| memory 15 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.3 MB (1 cgroups | 185.5 MB; agent awake (never sleeps); engine processes 185.5 MB (containerd 77.0, dockerd 108.5), co |
| memory 30 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.3 MB (1 cgroups | 185.5 MB; agent awake (never sleeps); engine processes 185.5 MB (containerd 77.0, dockerd 108.5), co |
| memory 60 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 5.20 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 0.3 MB (1 cgroups | 185.6 MB; agent awake (never sleeps); engine processes 185.6 MB (containerd 77.1, dockerd 108.5), co |
| memory 120 s after the container was removed | 8.10 MB; agent awake; engine processes 8.1 MB (daemon 6.2, agent 1.9), containers 0 MB (0 cgroups) | 10.5 MB; agent awake; engine processes 4.9 MB (daemon 4.2, agent 0.7), containers 5.6 MB (1 cgroups | 181.2 MB; agent awake (never sleeps); engine processes 181.2 MB (containerd 76.3, dockerd 104.9), co |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| memory before (engine up, nothing running) | load 0.13, free 3330 MB, available 3341 MB, cached 0.1 GB, swap 0.0 GB (18:33:40) | load 0.03, free 3286 MB, available 3336 MB, cached 0.2 GB, swap 0.0 GB (19:25:51) | load 0.0, free 3094 MB, available 3220 MB, cached 0.2 GB, swap 0.0 GB (20:09:14) |
| workload time (1,000,000 rows: create, index, query) | load 0.4, free 1912 MB, available 3219 MB, cached 1.4 GB, swap 0.0 GB (18:33:59) | load 0.37, free 1826 MB, available 3259 MB, cached 1.6 GB, swap 0.0 GB (19:26:10) | load 0.43, free 1600 MB, available 3121 MB, cached 1.6 GB, swap 0.0 GB (20:09:33) |
| memory, highest while the workload ran | load 0.4, free 1912 MB, available 3219 MB, cached 1.4 GB, swap 0.0 GB (18:33:59) | load 0.37, free 1826 MB, available 3259 MB, cached 1.6 GB, swap 0.0 GB (19:26:10) | load 0.43, free 1600 MB, available 3121 MB, cached 1.6 GB, swap 0.0 GB (20:09:33) |
| memory, postgres idle after the workload | load 0.4, free 1913 MB, available 3220 MB, cached 1.4 GB, swap 0.0 GB (18:33:59) | load 0.37, free 1835 MB, available 3268 MB, cached 1.6 GB, swap 0.0 GB (19:26:10) | load 0.43, free 1600 MB, available 3121 MB, cached 1.6 GB, swap 0.0 GB (20:09:33) |
| memory 0 s after the container was removed | load 0.4, free 3162 MB, available 3303 MB, cached 0.3 GB, swap 0.0 GB (18:33:59) | load 0.37, free 2299 MB, available 3328 MB, cached 1.1 GB, swap 0.0 GB (19:26:10) | load 0.43, free 2873 MB, available 3228 MB, cached 0.5 GB, swap 0.0 GB (20:09:33) |
| memory 15 s after the container was removed | load 0.31, free 3208 MB, available 3349 MB, cached 0.3 GB, swap 0.0 GB (18:34:14) | load 0.29, free 3100 MB, available 3368 MB, cached 0.4 GB, swap 0.0 GB (19:26:25) | load 0.33, free 2873 MB, available 3233 MB, cached 0.5 GB, swap 0.0 GB (20:09:48) |
| memory 30 s after the container was removed | load 0.24, free 3198 MB, available 3344 MB, cached 0.3 GB, swap 0.0 GB (18:34:29) | load 0.22, free 3089 MB, available 3362 MB, cached 0.4 GB, swap 0.0 GB (19:26:40) | load 0.26, free 2873 MB, available 3233 MB, cached 0.5 GB, swap 0.0 GB (20:10:03) |
| memory 60 s after the container was removed | load 0.15, free 3198 MB, available 3344 MB, cached 0.3 GB, swap 0.0 GB (18:34:59) | load 0.13, free 3095 MB, available 3368 MB, cached 0.4 GB, swap 0.0 GB (19:27:10) | load 0.15, free 2871 MB, available 3233 MB, cached 0.5 GB, swap 0.0 GB (20:10:33) |
| memory 120 s after the container was removed | load 0.05, free 3231 MB, available 3378 MB, cached 0.3 GB, swap 0.0 GB (18:35:59) | load 0.12, free 3073 MB, available 3352 MB, cached 0.4 GB, swap 0.0 GB (19:28:10) | load 0.06, free 2902 MB, available 3263 MB, cached 0.5 GB, swap 0.0 GB (20:11:33) |

</details>

Memory after the soak: see section 7 (footprint right after, and after the idle that follows).

## 4. Published ports

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.09 / 0.27 | 0.07 / 0.06 | 0.03 / 0.27 |
| section took | 204 s | 2 s | 2 s |
| connect to first byte (100 connections) | 0.04 ms (worst 0.12, ±0.00, n=100) | 0.18 ms (worst 0.22, ±0.01, n=100) | 0.14 ms (worst 0.19, ±0.01, n=100) |
| requests/s (2000 requests, a connection each, 8 at once) | 15,418.4 req/s (worst 14,653.1, ±354.7, n=10) | 13,561.7 req/s (worst 13,412.5, ±129.0, n=10) | 19,402.9 req/s (worst 17,771.1, ±250.0, n=10) |
| 1024 MiB download through the port | 18,299.8 MB/s (worst 18,001.6, ±114.3, n=10) | 19,823.7 MB/s (worst 15,928.5, ±356.5, n=10) | 19,751.7 MB/s (worst 18,434.0, ±689.7, n=10) |
| first byte, container asleep (Doze only) | 29.8 ms (worst 34.5, ±2.52, n=10); phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep (Doze's dev.doze.sleep label) | not supported: no per-container sleep (Doze's dev.doze.sleep label) |
| first byte, container and agent asleep (Doze only) | 35.8 ms (worst 38.8, ±2.61, n=10); phase after each request: running, running, running, running, running, running, running, r | not supported: no per-container sleep | not supported: no per-container sleep |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| connect to first byte (100 connections) | load 0.08, free 2057 MB, available 3296 MB, cached 1.3 GB, swap 0.0 GB (18:36:35) | load 0.06, free 2013 MB, available 3338 MB, cached 1.4 GB, swap 0.0 GB (19:28:46) | load 0.27, free 1787 MB, available 3205 MB, cached 1.5 GB, swap 0.0 GB (20:12:10) |
| requests/s (2000 requests, a connection each, 8 at once) | load 0.08, free 2057 MB, available 3296 MB, cached 1.3 GB, swap 0.0 GB (18:36:35) | load 0.06, free 2012 MB, available 3337 MB, cached 1.4 GB, swap 0.0 GB (19:28:46) | load 0.27, free 1787 MB, available 3205 MB, cached 1.5 GB, swap 0.0 GB (20:12:10) |
| 1024 MiB download through the port | load 0.08, free 2039 MB, available 3281 MB, cached 1.3 GB, swap 0.0 GB (18:36:36) | load 0.06, free 1743 MB, available 3069 MB, cached 1.4 GB, swap 0.0 GB (19:28:48) | load 0.27, free 1772 MB, available 3193 MB, cached 1.5 GB, swap 0.0 GB (20:12:11) |
| first byte, container asleep (Doze only) | load 0.08, free 3084 MB, available 3292 MB, cached 0.3 GB, swap 0.0 GB (18:36:37) | - | - |
| first byte, container and agent asleep (Doze only) | load 0.26, free 3116 MB, available 3325 MB, cached 0.3 GB, swap 0.0 GB (18:38:18) | - | - |

</details>

## 5. Files

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.16 / 0.71 | 0.03 / 0.38 | 0.16 / 0.97 |
| section took | 20 s | 19 s | 22 s |
| copy 20,000 files bind -> volume (once) | 1,755.7 ms | 1,361.6 ms | 1,371.5 ms |
| bind mount: stat walk of 20,000 files | 69.7 ms (worst 75.2, ±1.10, n=10) | 68.2 ms (worst 71.1, ±0.27, n=10) | 78.7 ms (worst 81.6, ±0.65, n=10) |
| bind mount: read 20,000 files | 75.1 ms (worst 78.4, ±0.73, n=10) | 75.7 ms (worst 76.9, ±0.95, n=10) | 86.0 ms (worst 87.2, ±0.24, n=10) |
| bind mount: write 5,000 small files | 39.7 ms (worst 41.7, ±0.60, n=10) | 40.5 ms (worst 42.7, ±0.83, n=10) | 42.5 ms (worst 43.1, ±0.33, n=10) |
| bind mount: 1024 MiB sequential write (fsync) | 7,967.8 MiB/s (worst 2,139.3, ±2,054.1, n=10) | 6,825.3 MiB/s (worst 2,596.7, ±3,004.8, n=10) | 7,026.9 MiB/s (worst 2,377.9, ±2,830.0, n=10) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | 33,930.1 MiB/s (worst 33,804.8, ±55.8, n=10) | 33,896.5 MiB/s (worst 33,362.7, ±53.9, n=10) | 33,926.6 MiB/s (worst 33,828.3, ±66.1, n=10) |
| named volume: stat walk of 20,000 files | 69.0 ms (worst 73.9, ±0.58, n=10) | 69.6 ms (worst 71.1, ±0.84, n=10) | 78.7 ms (worst 80.0, ±0.37, n=10) |
| named volume: read 20,000 files | 75.3 ms (worst 77.7, ±1.22, n=10) | 75.8 ms (worst 77.4, ±0.72, n=10) | 87.2 ms (worst 88.6, ±0.24, n=10) |
| named volume: write 5,000 small files | 39.7 ms (worst 44.2, ±0.82, n=10) | 39.5 ms (worst 40.9, ±0.31, n=10) | 43.3 ms (worst 45.8, ±1.41, n=10) |
| named volume: 1024 MiB sequential write (fsync) | 9,440.3 MiB/s (worst 4,345.6, ±574.4, n=10) | 8,507.9 MiB/s (worst 4,390.8, ±2,270.9, n=10) | 8,694.2 MiB/s (worst 4,140.4, ±2,073.7, n=10) |
| named volume: 1024 MiB sequential read (just written: may be cached) | 33,840.3 MiB/s (worst 33,590.3, ±45.8, n=10) | 33,877.3 MiB/s (worst 33,788.8, ±67.1, n=10) | 33,861.3 MiB/s (worst 33,298.8, ±71.6, n=10) |
| container layer: stat walk of 20,000 files | 75.0 ms (worst 80.3, ±1.39, n=10) | 73.9 ms (worst 78.5, ±0.65, n=10) | 83.9 ms (worst 89.5, ±0.97, n=10) |
| container layer: read 20,000 files | 84.2 ms (worst 92.7, ±1.05, n=10) | 83.5 ms (worst 90.3, ±0.41, n=10) | 94.2 ms (worst 103.5, ±0.89, n=10) |
| container layer: write 5,000 small files | 51.3 ms (worst 53.3, ±0.79, n=10) | 50.4 ms (worst 51.7, ±0.38, n=10) | 52.8 ms (worst 54.0, ±0.25, n=10) |
| container layer: 1024 MiB sequential write (fsync) | 9,088.4 MiB/s (worst 4,306.5, ±754.2, n=10) | 6,961.3 MiB/s (worst 4,486.0, ±2,272.4, n=10) | 9,775.9 MiB/s (worst 4,056.8, ±326.9, n=10) |
| container layer: 1024 MiB sequential read (just written: may be cached) | 33,917.1 MiB/s (worst 33,582.3, ±89.9, n=10) | 33,933.7 MiB/s (worst 33,455.9, ±40.3, n=10) | 33,798.4 MiB/s (worst 33,552.1, ±87.5, n=10) |
| bind mount: git status, 15,000 files | 11.0 ms (worst 19.9, ±0.56, n=10); the first run refreshes the index (stat data differ from the host's) | 11.0 ms (worst 16.2, ±0.38, n=10); the first run refreshes the index (stat data differ from the host's) | 15.4 ms (worst 20.3, ±1.09, n=10); the first run refreshes the index (stat data differ from the host's) |
| named volume: git status, 15,000 files | 10.5 ms (worst 55.7, ±0.45, n=10); the first run refreshes the index (stat data differ from the host's) | 11.9 ms (worst 58.6, ±0.52, n=10); the first run refreshes the index (stat data differ from the host's) | 14.6 ms (worst 66.2, ±0.47, n=10); the first run refreshes the index (stat data differ from the host's) |
| container layer: git status, 15,000 files | 11.7 ms (worst 63.9, ±0.31, n=10); the first run refreshes the index (stat data differ from the host's) | 11.5 ms (worst 63.7, ±0.35, n=10); the first run refreshes the index (stat data differ from the host's) | 15.8 ms (worst 74.3, ±0.28, n=10); the first run refreshes the index (stat data differ from the host's) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| copy 20,000 files bind -> volume (once) | load 0.15, free 2851 MB, available 3221 MB, cached 0.4 GB, swap 0.0 GB (18:40:37) | load 0.11, free 2729 MB, available 3281 MB, cached 0.6 GB, swap 0.0 GB (19:29:26) | load 0.15, free 2523 MB, available 3169 MB, cached 0.6 GB, swap 0.0 GB (20:12:49) |
| bind mount: stat walk of 20,000 files | load 0.54, free 2485 MB, available 3082 MB, cached 0.5 GB, swap 0.0 GB (18:40:39) | load 0.11, free 2320 MB, available 3137 MB, cached 0.7 GB, swap 0.0 GB (19:29:28) | load 0.22, free 2096 MB, available 3006 MB, cached 0.8 GB, swap 0.0 GB (20:12:52) |
| bind mount: read 20,000 files | load 0.54, free 2485 MB, available 3082 MB, cached 0.5 GB, swap 0.0 GB (18:40:39) | load 0.11, free 2320 MB, available 3137 MB, cached 0.7 GB, swap 0.0 GB (19:29:28) | load 0.22, free 2096 MB, available 3006 MB, cached 0.8 GB, swap 0.0 GB (20:12:52) |
| bind mount: write 5,000 small files | load 0.54, free 2486 MB, available 3083 MB, cached 0.5 GB, swap 0.0 GB (18:40:39) | load 0.11, free 2321 MB, available 3138 MB, cached 0.7 GB, swap 0.0 GB (19:29:28) | load 0.22, free 2099 MB, available 3009 MB, cached 0.8 GB, swap 0.0 GB (20:12:52) |
| bind mount: 1024 MiB sequential write (fsync) | load 0.54, free 2524 MB, available 3126 MB, cached 0.5 GB, swap 0.0 GB (18:40:43) | load 0.26, free 2321 MB, available 3143 MB, cached 0.7 GB, swap 0.0 GB (19:29:31) | load 0.28, free 2241 MB, available 3156 MB, cached 0.8 GB, swap 0.0 GB (20:12:56) |
| bind mount: 1024 MiB sequential read (just written: may be cached) | load 0.54, free 2524 MB, available 3126 MB, cached 0.5 GB, swap 0.0 GB (18:40:43) | load 0.26, free 2321 MB, available 3143 MB, cached 0.7 GB, swap 0.0 GB (19:29:31) | load 0.28, free 2241 MB, available 3156 MB, cached 0.8 GB, swap 0.0 GB (20:12:56) |
| named volume: stat walk of 20,000 files | load 0.66, free 2431 MB, available 3033 MB, cached 0.5 GB, swap 0.0 GB (18:40:45) | load 0.26, free 2258 MB, available 3079 MB, cached 0.7 GB, swap 0.0 GB (19:29:33) | load 0.28, free 2142 MB, available 3057 MB, cached 0.8 GB, swap 0.0 GB (20:12:58) |
| named volume: read 20,000 files | load 0.66, free 2431 MB, available 3033 MB, cached 0.5 GB, swap 0.0 GB (18:40:45) | load 0.26, free 2258 MB, available 3079 MB, cached 0.7 GB, swap 0.0 GB (19:29:33) | load 0.28, free 2142 MB, available 3057 MB, cached 0.8 GB, swap 0.0 GB (20:12:58) |
| named volume: write 5,000 small files | load 0.66, free 2431 MB, available 3033 MB, cached 0.5 GB, swap 0.0 GB (18:40:45) | load 0.26, free 2258 MB, available 3080 MB, cached 0.7 GB, swap 0.0 GB (19:29:33) | load 0.28, free 2163 MB, available 3078 MB, cached 0.8 GB, swap 0.0 GB (20:12:58) |
| named volume: 1024 MiB sequential write (fsync) | load 0.66, free 2484 MB, available 3086 MB, cached 0.5 GB, swap 0.0 GB (18:40:48) | load 0.32, free 2294 MB, available 3117 MB, cached 0.7 GB, swap 0.0 GB (19:29:36) | load 0.42, free 2212 MB, available 3128 MB, cached 0.8 GB, swap 0.0 GB (20:13:02) |
| named volume: 1024 MiB sequential read (just written: may be cached) | load 0.66, free 2484 MB, available 3086 MB, cached 0.5 GB, swap 0.0 GB (18:40:48) | load 0.32, free 2294 MB, available 3117 MB, cached 0.7 GB, swap 0.0 GB (19:29:36) | load 0.42, free 2212 MB, available 3128 MB, cached 0.8 GB, swap 0.0 GB (20:13:02) |
| container layer: stat walk of 20,000 files | load 0.68, free 2513 MB, available 3115 MB, cached 0.5 GB, swap 0.0 GB (18:40:50) | load 0.32, free 2297 MB, available 3120 MB, cached 0.7 GB, swap 0.0 GB (19:29:38) | load 0.42, free 2139 MB, available 3055 MB, cached 0.8 GB, swap 0.0 GB (20:13:04) |
| container layer: read 20,000 files | load 0.68, free 2513 MB, available 3115 MB, cached 0.5 GB, swap 0.0 GB (18:40:50) | load 0.32, free 2297 MB, available 3120 MB, cached 0.7 GB, swap 0.0 GB (19:29:38) | load 0.42, free 2139 MB, available 3055 MB, cached 0.8 GB, swap 0.0 GB (20:13:04) |
| container layer: write 5,000 small files | load 0.68, free 2513 MB, available 3115 MB, cached 0.5 GB, swap 0.0 GB (18:40:50) | load 0.32, free 2297 MB, available 3120 MB, cached 0.7 GB, swap 0.0 GB (19:29:38) | load 0.42, free 2139 MB, available 3055 MB, cached 0.8 GB, swap 0.0 GB (20:13:04) |
| container layer: 1024 MiB sequential write (fsync) | load 0.68, free 2580 MB, available 3183 MB, cached 0.5 GB, swap 0.0 GB (18:40:53) | load 0.38, free 2333 MB, available 3157 MB, cached 0.7 GB, swap 0.0 GB (19:29:42) | load 0.62, free 2221 MB, available 3140 MB, cached 0.8 GB, swap 0.0 GB (20:13:07) |
| container layer: 1024 MiB sequential read (just written: may be cached) | load 0.68, free 2580 MB, available 3183 MB, cached 0.5 GB, swap 0.0 GB (18:40:53) | load 0.38, free 2333 MB, available 3157 MB, cached 0.7 GB, swap 0.0 GB (19:29:42) | load 0.62, free 2221 MB, available 3140 MB, cached 0.8 GB, swap 0.0 GB (20:13:07) |
| bind mount: git status, 15,000 files | load 0.71, free 2462 MB, available 3203 MB, cached 0.6 GB, swap 0.0 GB (18:40:54) | load 0.38, free 2254 MB, available 3215 MB, cached 0.8 GB, swap 0.0 GB (19:29:43) | load 0.62, free 2073 MB, available 3129 MB, cached 0.9 GB, swap 0.0 GB (20:13:09) |
| named volume: git status, 15,000 files | load 0.71, free 2436 MB, available 3181 MB, cached 0.6 GB, swap 0.0 GB (18:40:54) | load 0.38, free 2208 MB, available 3176 MB, cached 0.8 GB, swap 0.0 GB (19:29:43) | load 0.62, free 2028 MB, available 3091 MB, cached 0.9 GB, swap 0.0 GB (20:13:09) |
| container layer: git status, 15,000 files | load 0.71, free 2432 MB, available 3178 MB, cached 0.6 GB, swap 0.0 GB (18:40:55) | load 0.38, free 2170 MB, available 3138 MB, cached 0.8 GB, swap 0.0 GB (19:29:43) | load 0.62, free 2011 MB, available 3075 MB, cached 0.9 GB, swap 0.0 GB (20:13:09) |

</details>

## 6. Network between containers

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.43 / 0.35 | 0.21 / 0.15 | 0.59 / 0.41 |
| section took | 44 s | 44 s | 44 s |
| ping round trip by name (average of 20) | 0.13 ms (worst 0.14, ±0.01, n=10) | 0.11 ms (worst 0.12, ±0.00, n=10) | 0.13 ms (worst 0.14, ±0.01, n=10) |
| TCP throughput, 1024 MiB container to container | 6,700.9 MB/s (worst 6,475.1, ±32.1, n=10) | 6,605.0 MB/s (worst 6,443.2, ±63.2, n=10) | 6,597.2 MB/s (worst 6,420.2, ±112.9, n=10) |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| ping round trip by name (average of 20) | load 0.39, free 2747 MB, available 3263 MB, cached 0.4 GB, swap 0.0 GB (18:41:33) | load 0.19, free 2514 MB, available 3267 MB, cached 0.7 GB, swap 0.0 GB (19:30:22) | load 0.54, free 2310 MB, available 3147 MB, cached 0.7 GB, swap 0.0 GB (20:13:49) |
| TCP throughput, 1024 MiB container to container | load 0.2, free 2792 MB, available 3308 MB, cached 0.4 GB, swap 0.0 GB (18:42:13) | load 0.15, free 2555 MB, available 3307 MB, cached 0.7 GB, swap 0.0 GB (19:31:01) | load 0.28, free 2361 MB, available 3197 MB, cached 0.7 GB, swap 0.0 GB (20:14:28) |

</details>

## 7. Soak

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.21 / 0.11 | 0.08 / 0.32 | 0.25 / 0.43 |
| section took | 123 s | 123 s | 128 s |
| memory before | 8.30 MB; engine processes 8.3 MB (daemon 6.3, agent 2.0), containers 0 MB (0 cgroups) | 8.20 MB; engine processes 7.2 MB (daemon 6.5, agent 0.7), containers 1.0 MB (1 cgroups) | 198.9 MB; engine processes 198.9 MB (containerd 80.8, dockerd 118.1), containers 0 MB (0 cgroups) |
| 200 runs, 8 at once: time per run | 105.2 ms (worst 174.5, ±15.1, n=200) | 104.7 ms (worst 172.3, ±10.8, n=200) | 325.5 ms (worst 432.8, ±25.9, n=200) |
| failures | 0 runs | 0 runs | 0 runs |
| runs per second | 74.3 runs/s | 75.5 runs/s | 24.3 runs/s |
| memory right after | 8.60 MB; engine processes 8.6 MB (daemon 6.6, agent 2.0), containers 0 MB (0 cgroups) | 7.60 MB; engine processes 6.6 MB (daemon 5.8, agent 0.8), containers 1.0 MB (1 cgroups) | 250.5 MB; engine processes 250.5 MB (containerd 92.1, dockerd 158.4), containers 0 MB (0 cgroups) |
| memory after 120 s idle | 8.60 MB; agent awake; engine processes 8.6 MB (daemon 6.6, agent 2.0), containers 0 MB (0 cgroups) | 7.90 MB; agent awake; engine processes 6.6 MB (daemon 5.8, agent 0.8), containers 1.3 MB (1 cgroups | 250.5 MB; agent awake (never sleeps); engine processes 250.5 MB (containerd 92.1, dockerd 158.4), co |
| containers left over | 0 containers | 0 containers | 0 containers |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| memory before | load 0.19, free 3323 MB, available 3339 MB, cached 0.1 GB, swap 0.0 GB (18:42:51) | load 0.08, free 3289 MB, available 3341 MB, cached 0.2 GB, swap 0.0 GB (19:31:39) | load 0.23, free 3136 MB, available 3252 MB, cached 0.2 GB, swap 0.0 GB (20:15:07) |
| 200 runs, 8 at once: time per run | load 0.82, free 3251 MB, available 3298 MB, cached 0.2 GB, swap 0.0 GB (18:42:54) | load 1.68, free 3246 MB, available 3338 MB, cached 0.2 GB, swap 0.0 GB (19:31:42) | load 2.21, free 2888 MB, available 3087 MB, cached 0.3 GB, swap 0.0 GB (20:15:15) |
| failures | load 0.82, free 3251 MB, available 3298 MB, cached 0.2 GB, swap 0.0 GB (18:42:54) | load 1.68, free 3246 MB, available 3338 MB, cached 0.2 GB, swap 0.0 GB (19:31:42) | load 2.21, free 2888 MB, available 3087 MB, cached 0.3 GB, swap 0.0 GB (20:15:15) |
| runs per second | load 0.82, free 3251 MB, available 3298 MB, cached 0.2 GB, swap 0.0 GB (18:42:54) | load 1.68, free 3246 MB, available 3338 MB, cached 0.2 GB, swap 0.0 GB (19:31:42) | load 2.21, free 2888 MB, available 3087 MB, cached 0.3 GB, swap 0.0 GB (20:15:15) |
| memory right after | load 0.82, free 3252 MB, available 3299 MB, cached 0.2 GB, swap 0.0 GB (18:42:54) | load 1.68, free 3237 MB, available 3329 MB, cached 0.2 GB, swap 0.0 GB (19:31:42) | load 2.21, free 2888 MB, available 3087 MB, cached 0.3 GB, swap 0.0 GB (20:15:15) |
| memory after 120 s idle | load 0.11, free 3322 MB, available 3374 MB, cached 0.2 GB, swap 0.0 GB (18:44:54) | load 0.32, free 3261 MB, available 3358 MB, cached 0.2 GB, swap 0.0 GB (19:33:42) | load 0.3, free 3004 MB, available 3208 MB, cached 0.3 GB, swap 0.0 GB (20:17:15) |
| containers left over | load 0.11, free 3323 MB, available 3375 MB, cached 0.2 GB, swap 0.0 GB (18:44:54) | load 0.32, free 3260 MB, available 3357 MB, cached 0.2 GB, swap 0.0 GB (19:33:42) | load 0.43, free 3015 MB, available 3218 MB, cached 0.3 GB, swap 0.0 GB (20:17:15) |

</details>

## 8. Correctness

| | doze | kiri | dockerd |
|---|---|---|---|
| load at start / end (1 min) | 0.06 / 0.12 | 0.17 / 0.1 | 0.26 / 0.38 |
| section took | 48 s | 198 s | 58 s |
| S2 battery: steps passed | 27 steps; of 28 | 24 steps; of 28 | 26 steps; of 28 |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| S2 battery: steps passed | load 0.13, free 2780 MB, available 3253 MB, cached 0.6 GB, swap 0.0 GB (18:46:12) | load 0.03, free 2627 MB, available 3254 MB, cached 0.7 GB, swap 0.0 GB (19:37:29) | load 0.42, free 2511 MB, available 3177 MB, cached 0.7 GB, swap 0.0 GB (20:18:41) |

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
| load at start / end (1 min) | 0.07 / 0.3 | 0.14 / 0.16 | 0.21 / 0.34 |
| section took | 49 s | 44 s | 58 s |
| pull postgres:16, cold image cache | 16,312.8 ms (worst 16,648.2, ±335.4, n=3); from public.ecr.aws: the registry and the network are in this number | 14,423.9 ms (worst 15,225.1, ±801.2, n=3); from public.ecr.aws: the registry and the network are in this number | 18,902.5 ms (worst 19,072.0, ±51.8, n=3); from public.ecr.aws: the registry and the network are in this number |
| first run of postgres:16 after the pull (postgres --version) | 54.5 ms (worst 56.3, ±1.77, n=3) | 24.5 ms (worst 43.2, ±3.19, n=3) | 194.2 ms (worst 196.2, ±1.99, n=3) |
| disk used on the host (du, allocated), images of the run present | 2,149.2 MB; /var/lib/doze-containers | 2,444.2 MB; /var/lib/kiri-h2h, /var/lib/kiri | 1,996.3 MB; /var/lib/docker, /var/lib/containerd |
| install size on the host | 8.50 MB | 7.50 MB | 140.2 MB |
| docker system df | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          13        1         2.006GB   1.651GB (82%) / Containers      1         1         0B | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          9         1         1.779GB   1.54GB (86%) / Containers      2         2         90. | TYPE            TOTAL     ACTIVE    SIZE      RECLAIMABLE / Images          11        0         2.089GB   4.672MB (0%) / Containers      0         0         0B  |

<details><summary>The host at each row: 1-min load at the row's start, free and available memory, page cache, swap in use</summary>

| row | doze | kiri | dockerd |
|---|---|---|---|
| pull postgres:16, cold image cache | load 0.3, free 2127 MB, available 3265 MB, cached 1.2 GB, swap 0.0 GB (18:47:43) | load 0.16, free 2428 MB, available 3261 MB, cached 0.9 GB, swap 0.0 GB (19:38:55) | load 0.34, free 1658 MB, available 3010 MB, cached 1.4 GB, swap 0.0 GB (20:20:23) |
| first run of postgres:16 after the pull (postgres --version) | load 0.3, free 2127 MB, available 3265 MB, cached 1.2 GB, swap 0.0 GB (18:47:43) | load 0.16, free 2427 MB, available 3261 MB, cached 0.9 GB, swap 0.0 GB (19:38:55) | load 0.34, free 1658 MB, available 3010 MB, cached 1.4 GB, swap 0.0 GB (20:20:23) |
| disk used on the host (du, allocated), images of the run present | load 0.3, free 2129 MB, available 3268 MB, cached 1.2 GB, swap 0.0 GB (18:47:43) | load 0.16, free 2410 MB, available 3245 MB, cached 0.9 GB, swap 0.0 GB (19:38:55) | load 0.34, free 1624 MB, available 3011 MB, cached 1.4 GB, swap 0.0 GB (20:20:23) |
| install size on the host | load 0.3, free 2129 MB, available 3268 MB, cached 1.2 GB, swap 0.0 GB (18:47:43) | load 0.16, free 2410 MB, available 3245 MB, cached 0.9 GB, swap 0.0 GB (19:38:55) | load 0.34, free 1624 MB, available 3011 MB, cached 1.4 GB, swap 0.0 GB (20:20:23) |
| docker system df | - | - | - |

</details>

## Engine and agent starts and stops caused by this run

'requested' = the harness asked; 'observed' = the product's agent process (doze-guest, kiri-init) appeared or went (includes a product's own idle sleep and a wake by `docker run`); dockerd has no agent, so only its requested starts and stops. 'VM' in the columns means the agent. Times in `vm_events.json`.

| product | requested | observed VM starts | observed VM stops |
|---|---|---|---|
| doze | VM stop 21, VM wake 1, engine+VM start 1, engine+VM stop 11 | 6 | 7 |
| kiri | VM stop 11, VM wake 1, engine+VM start 1, engine+VM stop 11 | 8 | 8 |
| dockerd | engine start 11, engine stop 11 | 0 | 0 |

First event 2026-12-01 18:04:03, last 2026-12-01 20:20:26.
