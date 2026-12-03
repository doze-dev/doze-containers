# The start penalty after 10–20 s of idle: where it goes, Doze against Kiri

30 Nov 2026, 15:05–17:00, this Mac (Apple M5 Pro, 36 GiB, macOS 27.0). The question was why
`docker run --rm alpine true` took 95–150 ms after 12 s of idle on our engine but 37–39 ms on Kiri 0.2.2.

## Answer in four lines

1. **The gap with Kiri does not reproduce under equal conditions.** Same hour, same CLI, same proxy, load under 4, 10 warm
   and 10 after-idle runs each: Doze **111 ms** after 12 s, Kiri **98 ms**. Warm, Doze is faster: 29 ms against 44 ms. The
   "Kiri 37 ms" figure came from the head-to-head dry run: n=2, a load average of 16–25, an hour apart from Doze's rows.
2. **For both products, about 70–85 ms of the after-idle time is spent inside the docker CLI before it opens the socket.**
   Warm, that takes 9 ms. It is the launch of a large Go binary on a Mac under heavy memory pressure (64 of 66 GiB swap in
   use). Within 6–12 s the CLI's file pages are evicted from the page cache (shown with `mincore`: 1,010 of 1,705 pages
   resident right after a launch, 0 after 12 s). Pinning the binary in memory cuts that part from 92 to 53 ms.
3. **Our engine's own part is 25–29 ms after idle against Kiri's 10 ms.** About 12 ms of it is two full disk flushes
   (`F_FULLFSYNC`) that a `--rm` run waits for, idle or not: the container record at create (8 ms) and the directory flush at
   removal (~4 ms). The remaining after-idle loss is ~5–9 ms in the guest's ops. The extra process (the helper) costs under 1 ms.
4. **Nice 15, QoS user-interactive and a 1 s tick in the daemon do not change the total.** A 1 s tick (heartbeat `stats`, or
   a bare syscall) takes ~4 ms off the engine part after idle; nothing in the engine touches the CLI's part.

## Setup

- Our engine: `target-idle` (built from this worktree, 15:07, including the engine author's uncommitted changes then on
  disk), its own `DOZE_CONTAINERS_DATA` (`work/doze/data`) and run directory `/tmp/dzi-501`, assets copied from
  `engine/out/assets`, NAT on, `--idle-exit-secs never --memory 2048 --cpus 4`, default reclaim. The engine author's
  instance (`/tmp/dze-501`) was never touched.
- Kiri: `/Applications/Kiri.app/Contents/MacOS/kiri daemon`, headless, own HOME/data/socket (`/tmp/kri-501/kiri.sock`),
  `KIRI_CPUS=4 KIRI_MEMORY_MIB=2048`, as `h2h/products.py` runs it.
- One product's VM at a time; at most one VM start per 10 s; image `public.ecr.aws/docker/library/alpine:3.20`; docker CLI
  29.7.1 (Homebrew), private `DOCKER_CONFIG`.
- Every measurement waited for a 1-minute load average under 4 before each run (`bench.py`, `probe.py`). The machine is
  shared: load ran 4–10 from 15:07 to 16:25 (other sessions compiling; fseventsd at ~95 % CPU), so the first hour went on
  waiting. Load at each run is in `work/runs.jsonl`.
- The Mac's memory throughout: 36 GiB RAM, ~7,700 free 16 KiB pages (~120 MB), 29 GiB of pages held in the compressor,
  **swap 65.9 of 67.6 GB used**, uptime 75 days. This matters more than anything else below.

## How the time was split

`tsproxy.py` is a Unix-socket proxy that timestamps every chunk with `CLOCK_UPTIME_RAW`. For our engine there are three of
them (`proxies.sh on`): the CLI → `front.sock` → `docker.sock`, and the daemon → `agent-control.sock` / `agent-streams.sock`
→ the helper's real sockets. They are put in place by stopping the daemon, renaming the helper's sockets and letting a new
daemon take the VM over through the proxies. For Kiri there is one, in front of its socket (its daemon-to-VM path is
in-process). `bench.py` records each run's launch and exit on the same clock; `split.py` and `hops.py` cut the logs per
run. The proxy adds about 1–2 ms warm (29 ms proxied against 27 ms direct).

## Results (medians of 10, worst in brackets, ms)

| Configuration | warm total | after 12 s total | after 12 s: CLI launch → first connect | after 12 s: engine (first connect → last byte) | warm: CLI / engine |
|---|---|---|---|---|---|
| Doze, nice 0 (baseline) | 29 (33) | **111 (131)** | 79.5 (92) | **29.1 (40)** | 8.8 / 19.6 |
| Kiri, nice 0 | 44 (55) | **98 (126)** | 86.8 (108) | **9.8 (18)** | 9.6 / 33.0 |
| Doze, daemon + helper at nice 15 | 26 (28) | 120 (126) | 95.1 (102) | 23.8 (26) | 8.2 / 18.0 |
| Doze, every daemon and helper thread at QoS user-interactive | 28 (29) | 104 (125) | 77.1 (100) | 26.8 (32) | 9.1 / 18.6 |
| Doze, daemon heartbeat: agent `stats` every 1 s (as Kiri's balloon loop) | 29 (31) | 120 (130) | 95.9 (105) | 24.9 (30) | 9.2 / 19.4 |
| Doze, a thread in the daemon doing a syscall every 1 s | 28 (35) | 118 (130) | 92.3 (104) | 24.5 (29) | 8.8 / 19.0 |
| the same, with the docker binary pinned in memory (`pin.py`) | 32 (36) | **80 (97)** | **53.0 (65)** | 29.6 (38) | 14.1 / 18.8 |
| Doze direct, no proxy (stopped early for load) | 27 (n=10) | 135 (n=1) | | | |

The CLI's launch varies between batches by ±10 ms (77–96 ms) and so does the total. Engine-part differences under ~4 ms
are within that noise.

### Our engine, hop by hop (`hops.py`, baseline)

| | warm | after 12 s |
|---|---|---|
| `POST /containers/create` → answer (one `write_durably`: 2 × `F_FULLFSYNC`) | 7.7 | 8.8 |
| start request → first agent op (daemon) | 0.3 | 0.2 |
| agent ops before `start` (`set-clock` after idle, `prepare`) | 0.4 | 2.6 |
| agent `start` round trip | 2.1 | 5.5 |
| stream dial: connect → agent's hello (helper accept, VZ connect, guest accept) | 0.3 | 0.7 |
| `start` sent → `exited` event | 3.3 | 7.1 |
| `exited` → wait answered (`release` ~1.1, then the record's removal with `sync_dir`) | 6.1 | 6.4 |

Kiri: create answers in 0.5 ms (1.0 after idle), start → 204 in 3.5 ms after idle. Its warm start → 204 takes 29 ms
(probably the previous container's cleanup; not looked into).

### Process launch alone, warm → after 12 s (`probe.py`, medians of 8–10)

| Launched | warm | after 12 s |
|---|---|---|
| `/usr/bin/true` | 2.9 | 7.2 |
| a 17 KB ad-hoc C binary | 3.4 | 10.1 |
| our `dzc --help` (Rust, 0.85 MB, ad-hoc) | 3.5 | 18.8 |
| `docker --version` (Go, 28 MB), our engine up | 9.7 | 79.2 |
| `docker --version`, Kiri up | 9.2 | 88.6 |
| `docker --version`, `GOMAXPROCS=1` / and `GOGC=off` | 8.7 / 9.3 | 84.3 / 87.3 |
| `gh --version` (Go, Homebrew) | 19.1 | 143.5 |

With `GODEBUG=inittrace=1` (`inittrace.py`), docker's 275 package inits take 1.7 ms warm and 39.6 ms after 12 s, spread
thinly over many packages. The rest (exec, runtime start, main) goes 8.1 → 41.8 ms: no single slow call, page faults all
over. `resident.py`: docker's pages in the page cache right after a launch, then after a gap with nothing launched:
1 s 997 → 997 (next launch 24 ms); 3 s 1020 → 1020 (31 ms); 6 s 1023 → 757 (46 ms); 12 s 1010 → **0** (84 ms);
20 s 924 → **0** (69 ms). Pages of running processes stay put: our daemon 183/288 and the helper 7/10 before and after 12 s,
Kiri's binary 919/919. Their written memory does not: our daemon had 1.9 of 2.9 MB written "swapped_out" 90 s after it
started (`vmmap -summary`).

## What is shown and what is inferred

Shown:
- Under equal conditions the after-idle totals of Doze and Kiri are within 13 ms (111 vs 98, spreads overlapping:
  101–131 vs 58–126). Warm, Doze is 15 ms faster.
- 70–85 ms of the after-idle total is the docker CLI's own time before it connects, for both products. Neither engine is
  involved (no byte reaches either socket), and nothing either engine does at 1 Hz changes it: Kiri polls its VM every
  second and still pays it, and so does our engine with a heartbeat or a tick.
- The CLI binary's file pages are fully evicted within 12 s on this Mac, and keeping them resident removes ~40 ms of the
  penalty (92 → 53 ms) with nothing else changed.
- It scales with binary size and is far larger for Go binaries (gh +125 ms, docker +70 ms, a Rust CLI +15 ms,
  `/usr/bin/true` +4 ms). It is not Go's thread fan-out (`GOMAXPROCS=1` does nothing) or its GC.
- Our daemon's priority (nice 0 or 15) and its threads' QoS make no measurable difference at load < 4.
- The helper hop costs < 1 ms per connection after idle.
- Each durable write costs 8.0 ms on this disk (`fullfsync.py`; 0.1 ms with plain `fsync`), and create pays exactly one.

Inferred, not shown:
- The remaining ~40 ms of the CLI's after-idle launch (with the binary pinned) is the same memory pressure acting on the
  shared libraries (`vmmap`: 90 % of the read-only library mappings "swapped_out_or_unallocated") and on fresh pages for the
  Go heap when the free list is empty. Splitting that needs `fs_usage`/`dtrace` (root).
- The guest-side after-idle slowdown (agent ops 2–4 ms each slower) is the same thing on the VM's memory (the guest's RAM
  is anonymous memory of the Virtualization XPC service, and the system compresses or swaps idle anonymous pages). This
  also explains EXPERIMENTS.md finding 3 better than "the platform": re-reading 34 MB the guest holds took 20–29 ms after
  15 s, about the speed of decompression. It was measured on this same Mac, already under pressure.
- On a Mac with free memory the penalty should mostly vanish, for both products. I could not test that here (the memory
  is not mine to free).
- The older result in the engine's notes (`crates/doze-containers/notes/HISTORY.md`, "2. Heartbeat: what removes the
  start penalty after 10-20 s of idle") that a `docker version` loop every second brings the after-idle run to 45 ms fits: launching
  docker every second keeps its pages in the page cache. The `-H nowhere` loop that "did not help" (100 ms) was measured at
  load 10–12 and probably did not either way.

## What I propose for the engine (for the engine author; nothing in crates/ was changed)

1. **Take the two flushes off a `--rm` run's critical path** (−8 ms at create, about −4 ms at removal, warm and after idle;
   our engine part would go from ~29 to ~17 ms after idle and from ~20 to ~8 ms warm). In `state/mod.rs`:
   - `put_container`: a new record is always written durably (`if durable || !known`). For a container with
     `AutoRemove` (`--rm`), losing the record in a power cut means losing a container that was going to remove itself, so
     write it the unflushed way (`<id>.run`) on create. Precisely: give `put_container` the record's auto-remove flag (or
     a `Durability::{Flush, Soft}` the caller picks) and use `write_durably` only when `durable || (!known && !auto_remove)`.
     The open path must then accept a container that exists only as `<id>.run` (today it reads the flushed one first).
   - `remove_container`: skip `sync_dir` when the container was never written durably (track it in memory). For one
     that was, the removal could be flushed by a background thread (a lost removal after a power cut brings back a stopped
     `--rm` container, which the next start's reconcile can remove).
   - The wider alternative: a group-commit flusher thread for every durable write, answering the client before the flush.
     That is a durability decision for the owner. Kiri answers create in 0.5 ms, so it does not flush there.
   Cost: none at idle. Risk: a `--rm` container's record can be lost or torn in a power cut (it is then simply gone).
2. **Optional: a 1 Hz heartbeat while containers may be started soon** (`--heartbeat-ms 1000` exists; Kiri does the same
   with its balloon poll). Measured gain: ~4 ms of the engine part after idle (29.1 → 24.9), no effect on the total here.
   Measured cost (`crates/doze-containers/notes/HISTORY.md`, "2. Heartbeat", 2 s probe): about 0.02 % helper CPU and 0.15 % VM CPU, top power 0.1. At 1 s roughly double,
   and the VM never idles fully. Only the tick on the Mac side (24.5 ms) did as well as the heartbeat; it keeps the
   daemon's pages referenced. I would not ship it for 4 ms; if anything, tie it to the warm window's first minute.
3. **No change for priority or QoS.** Launching the daemon at nice 0 (not inheriting a shell's 10 + BG_NICE 5) is still
   right but did not show in these numbers.
4. **Do not merge the helper into the daemon for latency.** Its hop is under 1 ms after idle.
5. **Not for the engine, but the claim depends on it:** the CLI's ~70–85 ms is outside every engine. An engine could only
   hide it by keeping the user's docker binary resident (mlock ~16–28 MB, or touching its pages every few seconds). That
   fights the OS's memory manager on exactly the Macs that are short of memory, so I do not propose it. `pin.py` is the
   causal test, not a product feature.

## For the head-to-head harness (`h2h/sections.py`, `s2_start`)

- `after()` calls `p.vm_state()` between the sleep and the timed run. For Kiri that is one HTTP request from Python; for
  Doze it launches `dzc engine status`, which wakes the daemon and the helper. Both are activity inside the "idle" gap,
  and they differ. Read the state after the timed run instead.
- n=2 at a load of 16–25 cannot rank products on a 10 ms difference. Use n ≥ 10 with a load gate, record each product's
  hour, and record the memory state (`vm_stat`, `sysctl vm.swapusage`) beside each row.
- Report the CLI-launch and engine parts separately (a front proxy as here, or the CLI's `--debug` timestamps), so a
  Mac-side cost shared by all products is not read as one product's.

## What I could not measure

- Anything needing root: `fs_usage`, `dtrace`, `spindump`, `taskinfo` (says "must be run as root"), `powermetrics`.
  So no split of the CLI's remaining ~40 ms between shared-library faults, zero-fill under pressure and SSD reads.
- The same rows on a Mac with free memory, which would show whether the penalty is about memory pressure alone.
- Kiri's split inside its daemon (one process, hardened runtime: no injection).
- Thread QoS was checked on a test program (`inject/qoscheck.c`: default 0x15 → user-interactive 0x21 with the dylib), not
  read back from the daemon itself (`ps` shows 31 either way; `taskinfo` needs root).
- Longer idle gaps (60 s, 5 min) and real images; the 10 warm runs are back to back, so "warm" means about 0.2 s apart.

## Files

| File | What |
|---|---|
| `env.sh` | This investigation's instance: paths, socket, image |
| `ctl.py` | Start and stop our engine and Kiri headless at a given nice, optionally with the dylib (`IDLE_DYLD`); `ps` shows nice and priority |
| `tsproxy.py`, `proxies.sh` | The timestamping proxy; putting it on every hop of our engine (`on`, `off`, `kill`) |
| `bench.py` | `docker run --rm alpine true`, 10 warm and 10 after 12 s, gated on load; appends to `work/runs.jsonl` |
| `split.py`, `hops.py` | Per-run timelines and medians from the proxy logs |
| `probe.py` | One hop or one launch at a time (`cliver`, `true`, `exec:CMD` were run; `echo`, `dial`, `ping`, `version` are written but were not needed once the proxies gave the split) |
| `inittrace.py` | Go package-init timing of `docker --version`, warm and after idle |
| `resident.py` | Page-cache residency of a file over idle gaps (`mincore`), with `vm_stat` changes; `--now` for a snapshot |
| `pin.py` | Keeps a file resident (mlock or touch) for the causal test |
| `fullfsync.py` | What one durable write costs on this disk |
| `inject/idleinject.c` | `DYLD_INSERT_LIBRARIES` dylib: a 1 Hz tick of several kinds, and every thread's QoS, without editing the crate |
| `inject/qoscheck.c` | Shows the dylib's QoS change |
| `work/` (ignored) | Data, logs, `runs.jsonl`, `probes.jsonl`, `bench.out`, `probe.out`, `resident.out`, `inittrace.out`, proxy logs |
