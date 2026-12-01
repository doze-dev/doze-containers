# Head-to-head: final

Every section ran with the machine idle (load below the threshold at its start and end, nothing else above 20% of a core) and names resolving. Left out of the 20% check by --allow-busy: WindowServer, fseventsd.

Machine: Apple M5 Max, 18 cores, 36 GB, macOS 27.0; Docker version 29.7.1, build e9452d6e78; Compose 5.4.0.

Each cell: median (worst, ± median absolute deviation, n runs). Memory is macOS `footprint` of every process of the product. Podman's start and soak rows use the `podman` CLI; every other row uses the docker CLI on each product's Docker API socket. Start rows through the timestamping proxy (`../idle/tsproxy.py`, about 1-2 ms) are split into the docker CLI's own launch (launch to its first connection: the Mac's cost, the same for every product) and the engine's part (first connection to the last byte back). Every row records the Mac's load and memory (free, compressor, swap) beside it: on a Mac short of memory that dominates after-idle timings.

## Products

| | doze |
|---|---|
| version | older than their sources: none; assets dated: {'doze-vmm': '12-01 07:43', 'Image': '12-01 07:43', 'initramfs.cpio': '12-01 10:44'}; git: 02ddc9222; working tree has uncommitted changes in the engine crates: False; daemon built: 2026-12-01 12:05; assets sha256/16: {'doze-vmm': '78892b43666e2eed', 'Image': 'f1574419e6f436b9', 'initramfs.cpio': '37b8320edad36b35'}; guest: 4 CPUs, 2048 MiB (--cpus 4 - |

## Doze against Kiri

Equal means within the noise: twice the larger median absolute deviation of the two, at least 5% (10% for single measurements; exact for counts). WORSE rows first.

| verdict | row | Doze | Kiri | tolerance |
|---|---|---|---|---|


## 3. Memory over a workload

| | doze |
|---|---|
| load at start / end (1 min) | 2.72 / 2.63 |
| section took | 139 s |
| footprint before (VM up, nothing running) | 104.6 MB |
| workload time (1,000,000 rows: create, index, query) | 1,644.1 ms (worst 1,752.6, ±21.6, n=10) |
| footprint, highest while the workload ran | 1,512.1 MB (worst 1,792.1, ±255.5, n=10) |
| footprint, postgres idle after the workload | 1,792.1 MB |
| footprint 0 s after the container was removed | 1,792.1 MB; VM awake |
| footprint 15 s after the container was removed | 1,792.1 MB; VM awake |
| footprint 30 s after the container was removed | 1,790.5 MB; VM awake |
| footprint 60 s after the container was removed | 1,790.4 MB; VM stopping |
| footprint 120 s after the container was removed | 5.20 MB; VM asleep |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| footprint before (VM up, nothing running) | load 2.72, free 1648 MB, compr. 6.7 GB, swap 8.1 GB (12:08:16) |
| workload time (1,000,000 rows: create, index, query) | load 2.59, free 168 MB, compr. 6.7 GB, swap 8.1 GB (12:08:34) |
| footprint, highest while the workload ran | load 2.59, free 168 MB, compr. 6.7 GB, swap 8.1 GB (12:08:34) |
| footprint, postgres idle after the workload | load 2.59, free 137 MB, compr. 6.7 GB, swap 8.1 GB (12:08:34) |
| footprint 0 s after the container was removed | load 2.59, free 151 MB, compr. 6.7 GB, swap 8.1 GB (12:08:35) |
| footprint 15 s after the container was removed | load 2.59, free 273 MB, compr. 6.7 GB, swap 8.1 GB (12:08:50) |
| footprint 30 s after the container was removed | load 2.45, free 483 MB, compr. 6.8 GB, swap 8.1 GB (12:09:05) |
| footprint 60 s after the container was removed | load 2.33, free 480 MB, compr. 6.8 GB, swap 8.1 GB (12:09:35) |
| footprint 120 s after the container was removed | load 2.63, free 2068 MB, compr. 6.7 GB, swap 8.1 GB (12:10:35) |

</details>

Memory after the soak: see section 7 (footprint right after, and after the idle that follows).

## 7. Soak

| | doze |
|---|---|
| load at start / end (1 min) | 2.15 / 2.03 |
| section took | 122 s |
| footprint before | 97.5 MB |
| 200 runs, 8 at once: time per run | 32.0 ms (worst 59.0, ±1.60, n=200) |
| failures | 0 runs |
| runs per second | 240.3 runs/s |
| footprint right after | 200.6 MB |
| footprint after 120 s idle | 201.6 MB; VM awake |
| containers left over | 0 containers |

<details><summary>The Mac at each row: 1-min load at the row's start, free memory, compressor, swap in use</summary>

| row | doze |
|---|---|
| footprint before | load 2.3, free 1585 MB, compr. 6.6 GB, swap 8.1 GB (12:11:11) |
| 200 runs, 8 at once: time per run | load 2.3, free 1563 MB, compr. 6.6 GB, swap 8.1 GB (12:11:12) |
| failures | load 2.3, free 1564 MB, compr. 6.6 GB, swap 8.1 GB (12:11:12) |
| runs per second | load 2.3, free 1564 MB, compr. 6.6 GB, swap 8.1 GB (12:11:12) |
| footprint right after | load 2.3, free 1565 MB, compr. 6.6 GB, swap 8.1 GB (12:11:12) |
| footprint after 120 s idle | load 2.03, free 1789 MB, compr. 6.6 GB, swap 8.1 GB (12:13:13) |
| containers left over | load 2.03, free 1789 MB, compr. 6.6 GB, swap 8.1 GB (12:13:13) |

</details>

## VM starts and stops caused by this run

Starting and stopping VMs reconfigures the Mac's network. 'requested' = the harness asked; 'observed' = the product's VM process appeared or went (includes a product's own idle sleep and a wake by `docker run`). Times in `vm_events.json`.

| product | requested | observed VM starts | observed VM stops |
|---|---|---|---|
| doze | VM wake 1, engine+VM start 1, engine+VM stop 1 | 2 | 2 |

First event 2026-12-01 12:05:41, last 2026-12-01 12:13:17.
