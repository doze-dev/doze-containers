# Doze Containers: experiments

Run 2026-11-26 and 27. One machine: Apple M5 Max, 18 cores, 36 GB, macOS 27.0, Apple silicon. The numbers are real but come from one
machine and small samples (2 to 3 repeats for the idle tests, 15 for the warm ones). Treat them as direction, not as a benchmark.

The question that started this: **would "dozing" a container be as cheap as dozing a module, without making the experience worse to
save resources?** Everything here is aimed at that. The short answer is in "The balance" below.

## What was run

The scripts, kernel configs, harness source and raw results are in [`spikes/e0-containers`](../../../spikes/e0-containers/REPORT.md); they were first written in a local clone of Kiri, and that copy minus the built kernels and binaries is what was committed. Kiri 0.2.2 (the signed arm64 release, SHA-256 checked) ran from that clone, on a branch holding the scripts, logs, raw results and one patch. No GitHub fork was created and
nothing was pushed. Kiri ran **isolated**, with its own HOME, data directory and socket, so it never touched `~/.docker`,
`/var/run/docker.sock` or your active Docker context. Baselines: Doze's own native Postgres 17.11 and Valkey 9.1.1 (the "module"
case), and your Colima (4 CPUs, 8 GB, vz, virtiofs) as an always-on VM. A Virtualization.framework harness
(`vz/vzharness.swift`) booted Kiri's kernel with a tiny Alpine initramfs to measure what a VM itself costs. Kiri was also **built
from source** at the v0.2.2 tag (25 s with the `fast` profile) and patched (`kiri-nat-experiment.patch`), reusing the release's guest
assets.

| # | Experiment | Script |
|---|---|---|
| X1 | Engine lifecycle: cold VM, warm container, idle sleep and wake | `x1_lifecycle.py` |
| X2 | Real services woken with the VM awake: Kiri, Colima, native | `x2_wake.py`, `native_wake.py` |
| X2b | The same services woken after the VM slept, and after a light sleep | `x2b_asleep.py` |
| X2c to X2h | Where the post-idle penalty comes from (see finding 3) | `x2c_cache.py`, `x2d_knee.py`, `x2e_native_gaps.py`, `x2f_where.py`, `x2g_layers.py`, `x2h_variants.py` |
| X3 | A 21,000-file start-up storm on a bind mount, a volume and the container layer | `x3_mounts.py` |
| X4 | Memory over time, as physical footprint | `x4_memory.py` |
| X5 | Published-port latency and throughput | `x5_ports.py` |
| V | VM boot, pause and resume, balloon, save and restore, idle then resume, memory allocation after idle | `vz/vzharness.swift` |
| B | Real idle gaps from Doze's journals, and a waiting-versus-memory simulation | `idle_gaps.py`, `balance_sim.py` |

## Corrections to earlier notes

- **Memory was first measured with `ps` resident size, which badly understates a VM.** macOS's `footprint` shows Colima's VM at
  2,430 MB where `ps` showed about 40 MB. Every memory figure below is physical footprint. The earlier claims "a paused VM with a balloon
  holds about 100 MB" and "the balloon returns 1 GB in 3 s" are withdrawn.
- **The first harness latencies were invalid.** The guest's console echoes the typed command line, and my marker text was in that line, so
  the parser matched the echo instead of the command finishing (a 768 MB write "took 0.8 ms"). Fixed, and every guest-side duration
  below was re-measured. Host-side timings (boot to READY, pause and resume calls, footprint, save and restore) were never affected.
- **The 300 ms idle penalty is not Kiri's NAT-connect timeout.** I first said it was. A patched build that skips the NAT connect did not
  remove it. See finding 3.

## Findings

### 1. With the VM awake and the container recently used, a container wakes as fast as a native module (on Kiri, not on Colima)

Time from the start call to the first protocol-level answer on the published port (median; a Valkey PONG, an nginx 200, a Postgres
authentication request, a Node 200), restarting a container stopped about 150 ms earlier:

| Service | Native process (a Doze module) | Container on Kiri | Container on Colima (always-on VM) |
|---|---|---|---|
| Valkey 9 | 15.3 ms | 15.8 ms | 78.8 ms |
| nginx | n/a | 14.8 ms | 89.7 ms |
| Postgres 17 (data already initialised) | 31.4 ms | 35.3 ms | 112.5 ms |
| Node 22 HTTP server | n/a | 39.4 ms | 108.7 ms |

Kiri's own start adds almost nothing; Colima's Docker Engine adds about 60 to 80 ms to every start. A trivial `alpine true` on Kiri took
31 ms at the median (min 3.8 ms), not the 2.5 ms in its README, which is probably measured without networking.

### 2. A VM that stops between uses makes the wake 20 to 40 times slower

Same services, started after Kiri's VM had been asleep (it stops the VM after 60 s with no container running):

| Service | First answer after the VM slept | Same, recently used |
|---|---|---|
| Valkey | 583 to 672 ms | 16 ms |
| nginx | 630 to 668 ms | 15 ms |
| Postgres | 659 to 735 ms | 35 ms |
| Node | 586 to 766 ms | 39 ms |

Parts: about **110 to 140 ms** is the VM boot (the harness: 103 ms with a 512 MB guest, 117 ms with 2 GB, 139 ms with 8 GB; Kiri's own
`kiri boot` agrees); about **100 to 230 ms** is the first container in a fresh guest plus cold caches (dropping the guest page cache on
an awake VM added 43 ms for Valkey, 38 ms for Postgres, 205 ms for Node); and about **300 ms** is the penalty in finding 3.

### 3. A start after 10 to 20 seconds idle costs 150 to 300 ms extra, on any guest: it is the platform, not Kiri

With the VM running throughout, restarting Valkey after a stop of 5 s or less answers in 15 to 25 ms. After 10 to 20 s or more it takes
240 to 380 ms (nginx the same), flat out to 75 s. The extra cost is in the **guest**, in the part where a real server starts (an `exec` or a
tiny Alpine container is not affected). It was chased through many causes; the useful result is where it is **not** and where it **is**.

**It is not** (each tested one at a time):

| Hypothesis | Result |
|---|---|
| The measuring client idling | native Valkey after the same gaps: no effect |
| Kiri's NAT-connect timeout | patched build that skips it: penalty stays (this was my first guess and it was wrong) |
| The host port relay | the guest itself is late; the host port is ready 1 to 2 ms after it |
| The balloon or free-page reporting | with the balloon off the penalty stays (318, 19, 310, 319, 17, 312, 312, 13 ms); see below for what the balloon does cost |
| Volume, published port, page cache, agent, exec | no effect |
| Kiri's kernel configuration (THP, zswap, `LRU_GEN`, page reporting) | **a minimal kernel we built from the same Linux 6.18.58 source with none of them shows it too** (170 to 680 ms vs 40 ms hot) |
| Kiri's container runtime | **a bare VM with no container, agent or vsock, booting Kiri's kernel and starting a real `valkey-server` from an initramfs, shows it** (160 to 470 ms after 25 s idle vs 37 to 57 ms hot, with and without a background tick that keeps the guest awake) |
| CPU speed of the guest right after idle | a guest-side CPU loop does not predict a slow start (10.6 ms then 58 ms; 14.1 ms then 313 ms) |
| Process priority of the daemon | zsh's `BG_NICE` had put my daemon at nice 5; at nice 0 the penalty is the same |
| A "poke" to wake the guest first | a trivial command, a CPU and memory burst, or reading the server's own binaries just before the start: the start still takes 150 to 295 ms |

**It is:** a property of Virtualization.framework and macOS. The only thing that varies is that a start is often either fast (about 15 to 40 ms) or
slow (about 310 ms) with little in between, and the share of slow ones grows with the idle gap. I did not find the exact mechanism (host
scheduling or memory handling of a quiet VM); finding it needs host-side tracing, which was not done.

**Two real effects that were found along the way:**

- With Kiri's balloon on, the first fresh allocation after 25 s idle stalls: 64 MB took 120 to 300 ms (11 to 15 ms warm) and again straight
  after took 15 to 33 ms. With the balloon off it took 16 to 22 ms. So the balloon makes the first use of memory after idle slower; it is a
  cost of returning memory to macOS, separate from the 310 ms.
- Re-reading memory the guest already holds (34 MB of cached binaries) takes 20 to 29 ms after 15 s idle against 0.4 ms hot, with or
  without the balloon.

**What this means for Doze:**

1. **A "warm" VM on macOS is not a fast wake.** After a few seconds idle it costs about the same as booting. A freshly booted bare VM took
   180 to 230 ms to READY and then 34 to 167 ms to answer (bimodal): **210 to 570 ms, typically about 330 ms**, against about 170 to 220 ms for a
   long-idle running VM and about 40 ms when hot. So the sleep ladder on macOS has really two states, *hot* (seconds) and *everything else*
   (about 200 to 350 ms), and stopping the VM to save memory costs little extra. (Those boot numbers include unpacking a 42 MB initramfs; a
   real root disk would be different.)
2. **The experience budget should be set on the 200 to 350 ms case**, not the 15 to 40 ms case, and the DNS-prewarm idea only helps if it starts
   the work early enough to finish before the request, because a generic warm-up does not remove the cost.
3. **Our own runtime must be gated on starting real images after 25 s, 5 min and 30 min idle**, on each platform. Kiri's own guest shows what
   the gate should have caught, but so would any Doze build on macOS unless the cause is found and removed.
4. **Linux and Windows are different and need their own numbers.** On Linux a container is a process on the host kernel, with no VM, so
   none of this applies. On Windows, WSL2 runs a Hyper-V utility VM with its own idle behaviour. Do not assume the macOS result.

(In v0.2.2 the NAT connect has no check for `KIRI_SHARED_NAT`, which a later commit added; that is why the switch did nothing. Kiri also logs
"the VM's NAT network is unreachable" here although my own client reaches the same address in 2 ms.)

### 4. Pause and resume are free, and a paused VM keeps what it holds

From the harness (Kiri's kernel, Alpine initramfs), with the corrected parser:

| | Result |
|---|---|
| `vm.pause()` / `vm.resume()` | 0.2 to 0.5 ms / 0.2 ms |
| Trivial command in the guest after resuming | 21 to 33 ms, the same as with no pause (21 to 22 ms) |
| Reading 256 MB of guest data after resuming | 24 to 30 ms (35 to 38 ms with a balloon) after 0 to 120 s paused; at most +10 ms |
| Memory while paused (physical footprint) | does **not** shrink: 326 to 349 MB for a 1 GB guest holding 256 MB, flat over 120 s |
| Freed guest memory | macOS does **not** take it back by itself: after the guest freed 1 GB the host still held 1,138 MB |
| A one-shot balloon inflate (256 MB target on a 2 GB guest) | footprint only 1,138 MB to 912 MB; without a controller the guest does not hand pages back |

So a paused VM resumes with no penalty, but keeps its working set: pause saves CPU, not memory.

### 5. Kiri's memory controller does give memory back, to about 280 MB

Physical footprint of Kiri's VM with its normal policy (idle sleep after 60 s):

| Step | VM footprint | Daemon resident |
|---|---|---|
| Nothing running, VM not started | 0 | 11.6 MB |
| 10 idle alpine containers | 251 MB | 21.3 MB |
| + one container holding 1.5 GB | 1,787 MB | 13.2 MB |
| That container stopped, +3 s | 1,048 MB | 13.8 MB |
| +30 s and +60 s | **281 MB** | 13.4 MB |
| After the VM sleeps | **0** | 14.1 MB |

Colima's VM holds **2,430 MB** all the time. Kiri's controller shrinks toward an idle floor of 256 MB with a 60 s cooldown
(`daemon/engine.rs`).

### 6. Snapshot restore is slower than booting

| Guest RAM | Cold boot | Restore from a saved state |
|---|---|---|
| 512 MB | 103 ms | 145 to 185 ms |
| 2 GB | 117 ms | 260 to 330 ms |
| 8 GB | 139 ms | 1,240 to 1,360 ms |

Restore scales with the configured RAM. (The footprint after a restore was not re-measured.) A restore also fails unless the new VM uses
the same generic machine identifier as the saved one. Do not build a sleep mode on snapshots.

Re-measured 1 Dec on macOS 27 with the engine's own helper and configuration (2 GB, balloon inflated before the save):
restore to the agent's answer 264-301 ms against a cold boot's 183-227, and the restored VM holds **2,116 MB** (88 MB
after a cold boot), flat for 2 minutes, not given back by the balloon (`crates/doze-containers/notes/HISTORY.md`, "1 Dec, 12:15-12:35: saving the VM to disk").

### 7. A bind-mounted source tree is 20 to 35 times slower, on Kiri and on Colima

A synthetic Node-style tree of 21,000 small files (38 MB), walked, read and `require`d 3,000 times in a Node container:

| Where the files live | Kiri | Colima |
|---|---|---|
| Bind mount from the Mac (virtiofs): walk, read, require | 1.0 to 1.6 s, 2.7 to 3.7 s, 0.95 to 1.4 s (**5 to 6 s**) | 1.0 to 1.4 s, 3.5 to 4.0 s, 1.5 to 1.8 s (**6 to 7 s**) |
| Named volume, warm | 37, 67, 70 ms (**0.17 s**) | 63 to 113, 120 to 153, 116 to 168 ms (**0.3 to 0.4 s**) |
| Container layer, warm | 40, 82, 80 ms (0.2 s) | 59 to 217, 111 to 191, 112 to 151 ms (0.3 to 0.5 s) |

Bind-mount reads did not get faster on repeat runs on either engine, so this is virtiofs, not one engine.

### 8. Published ports

| | Kiri | Colima |
|---|---|---|
| New connection per request, median (max over 1,500) | 0.3 ms (3.1 ms) | 0.8 ms (7.1 ms) |
| Keep-alive, median | 0.1 ms | 0.4 ms |
| 400 MB download through the port | 1.0 to 2.0 GB/s | 0.37 to 0.43 GB/s |

Ports are not the problem on macOS.

## The balance

The goal: **saving resources must not make the experience worse.** That needs three things: a budget for what "not worse" means, a view of
how people actually use the machine, and a sleep policy that keeps the cheap wins and avoids the expensive losses.

### The experience budget

Wake time for the first request after a gap, by how it feels (the usual rule of thumb: about 0.1 s feels instant, about 1 s is noticed
but the flow continues, beyond that people need feedback):

| Tier | First request | What to do |
|---|---|---|
| Instant | at most 100 ms | nothing |
| Noticeable | 100 ms to 1 s | acceptable if rare, and predictable |
| Needs feedback | over 1 s | show the waking page; offer to keep the service warm |

### The sleep ladder, with what each rung costs

| Rung | Memory held (footprint) | Wake, measured | Notes |
|---|---|---|---|
| Hot: containers running | their working set | n/a | |
| Warm: VM up, containers stopped | about 280 MB (Kiri's idle floor) | 15 to 40 ms within seconds; **about 200 to 350 ms after 10 to 20 s idle, on any macOS guest** (finding 3) | on macOS this rung is barely faster than cold after the first seconds |
| Paused VM | about the same as warm (does not shrink) | warm plus at most 10 ms | saves CPU only, so it is not a memory rung |
| Cold: VM stopped | 0 | 580 to 770 ms on Kiri today; about 300 to 400 ms is the floor (110 to 140 ms boot plus the first container and cold caches) | |
| Always-on VM (Colima) | 2,430 MB | 80 to 110 ms | for comparison |

### How Maya's machine is actually used (Doze's own journals)

From 34 days and two stacks on this machine: **733 returns, about 22 a day**. 27% come within 5 s of the service stopping, 49% within 1 min,
the median gap is 1.2 min, but the 75th percentile is 2.5 hours and the 90th is 38 hours: bursts of work and long absences. (Caveats:
this is Doze development usage of native modules under Doze's own idle policy, two projects, mostly CLI-driven. Re-measure with real
container traffic once there is a prototype.)

Combining those gaps with wake costs, per day, for a warm window T after the last service stops. "Kiri today" uses 0.03 s within 5 s, 0.30 s warm
after longer gaps, and 0.65 s cold. **"Target runtime" assumed the penalty could be engineered away (0.04 s warm); finding 3 shows that is not
true on macOS, so treat that column as a best case that needs a found cause to reach.** On macOS, read the "Kiri today" column and note that a
fresh VM boot is about 0.33 s, so the cold figure there is probably pessimistic:

| Warm window | Kiri today: waiting per day, waits over 0.3 s | Target runtime: waiting per day, waits over 0.3 s | Memory held, average over the day |
|---|---|---|---|
| none (stop at once) | 10.5 s, 15.9 | 7.6 s, 21.8 | 0 |
| 1 min | 8.8 s, 11.1 | 4.3 s, 11.1 | at most 3 MB |
| 5 min | 8.1 s, 9.1 | 3.7 s, 9.1 | at most 10 MB |
| 15 min | 7.6 s, 7.6 | 3.2 s, 7.6 | at most 26 MB |
| 30 min | 7.3 s, 6.6 | 2.9 s, 6.6 | at most 47 MB |
| 60 min | 7.0 s, 5.7 | 2.7 s, 5.7 | at most 82 MB |
| 4 hours | 6.6 s, 4.8 | 2.4 s, 4.8 | at most 270 MB |
| always warm | 5.0 s, 0 | 0.9 s, 0 | 280 MB all day |

(The memory column sums per-service gaps, so it overstates the machine's real warm time; overlapping services share one VM.)

Reading it: the whole day's waiting is a few seconds, so the cost of stopping is not total time but **a handful of noticeable stalls**. A
window of 15 to 30 minutes removes roughly two thirds of them (21.8 to 7.6 or 6.6 a day) for under 50 MB averaged; going from 30 to 60
minutes removes under one more stall a day; "always warm" removes the rest but holds 280 MB around the clock, which is exactly the idle
cost Doze sells against. And on Kiri today the warm rung is worth far less than it should be (finding 3), so fixing that comes first.

### Recommended balance

1. **Default: warm for 30 minutes after the last activity, then fully stopped.** Zero idle cost when you are away, instant when you are
   working. This keeps the brand promise and removes about two thirds of the noticeable stalls.
2. **Make the window adaptive, not fixed.** Learn each person's own gaps and choose the shortest window that lands at least 70% of returns
   warm, between 5 and 60 minutes. Shorten it when macOS reports memory pressure. Optionally stay warm while the person is at the
   keyboard even if no container is running (a system "user idle" signal).
3. **Hide the cold wake.** Start waking on the `.doze` DNS lookup (Doze owns the resolver), which hides most of the boot, and on the
   obvious signals: `doze up`, opening the Containers tab, opening a stack. Serve the waking page when a service takes over a second.
4. **Make wake time visible and per-service.** Show the measured wake on each tile and in Activity. If a service wakes slower than a second,
   offer "keep this one warm" for that service only, not for the whole machine.
5. **Give people one honest switch.** Off / 5 min / 30 min (default) / 60 min / Always, each showing its real cost ("holds about 280 MB",
   "wakes in about 40 ms") and what it measured on this machine.
6. **Gate the runtime on the experience, not on a quick restart.** Before it ships:

   | Gate | Limit |
   |---|---|
   | Start a real image (Valkey, nginx, Postgres, Node) after 25 s, 5 min and 30 min idle | within 50 ms of the native process |
   | Cold wake from a stopped VM | at most 400 ms |
   | Warm footprint | at most 300 MB |
   | Engine daemon resident | at most 20 MB |
   | Anything on the wake path with a timeout and a retry | none |
   | Memory | measured as physical footprint, never `ps` resident size |

   The "after 25 s idle" gate is the one that would have caught Kiri's penalty.

## What else this means for Doze

- **Warn about bind mounts.** A declared container whose source tree is bind-mounted should say "this mount is about 30 times slower than
  a volume"; prefer volumes or a copy-in step for dependency folders.
- **Do not build on snapshot restore.** It loses to a cold boot.
- **Keep the guest's configured RAM modest.** Boot and restore both grow with it.
- **The runtime inside the guest is where Doze can win.** Kiri's start is about 5 ms over the VM; Colima's is 60 to 80 ms; and the
  post-idle penalty shows start-up work worth preparing ahead of time.

## What was not done, and caveats

- **The exact mechanism of the post-idle penalty is not found** (finding 3), but it is located: it reproduces on a minimal kernel we built and
  on a bare VM with no Kiri code. Kiri's NAT-connect timeout, the hypothesis I was asked to confirm, is **refuted**. Host-side tracing is the way
  forward; nothing here was run on Linux or Windows.
- Experiment kernels: `kernel/mini.config` and `kernel/mem.config` (built with `build.sh` in a temporary Colima container, since removed; Colima's
  containers were not touched). The `Image-mini` kernel is 6.5 MB against Kiri's 19.3 MB, which also carries WireGuard, IPVS, IPsec, GRE and USB serial.
- The pause results use a toy guest (an Alpine initramfs), not a container runtime; the Kiri memory numbers use its real engine.
- **Kiri 0.2.2 only**, on macOS 27.0, one machine, 2 to 3 repeats for the idle tests. Colima's numbers include whatever else your VM was
  doing (it had one container running).
- **JVM and other slow-starting services were not tested.** A service that takes seconds to start natively takes the same here.
- The balance simulation uses Doze development usage and per-service gaps; both bias it. It is a guide for the first defaults, not a
  prediction.
- **Side effects on this machine:** Homebrew's auto-update ran once during a dry run (it updated its own taps; nothing was installed with
  brew). Building Kiri added its dependency crates to `~/.cargo`'s registry cache and put build output in the session's scratch folder.
  Three images pulled into your Colima for the baseline (nginx, node, valkey) were removed, and Colima's images, containers and volumes
  match what they were before. The Kiri clone's source is unchanged (the patch is saved as a file). A temporary symlink in `~` was
  removed each time.
