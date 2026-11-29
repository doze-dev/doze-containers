# The VM's memory: where it is, and what gives it back to macOS

2026-11-29, Apple silicon, macOS 27.0, a 2048 MB 4-CPU guest, kernel 6.18.58 built from `memory.config`
(`chosen.config` plus `VIRTIO_BALLOON`, `MEMORY_BALLOON`, `BALLOON_COMPACTION`, `COMPACTION`, `PAGE_REPORTING`).
Footprint is the helper's own report (itself plus the process that holds the guest's memory), which agrees with
`footprint`. **The machine's load average was 14 to 27 during all of this**, so the times are upper bounds.
Run again: `memory/measure.py` (output of the run below in `memory/measure.out`), and the loop whose output is in
`memory/policy.out`.

## Where the memory is

| Moment | Host footprint | Guest `MemFree` | Guest page cache | Guest slab |
|---|---|---|---|---|
| fresh VM, nothing running | 92 to 100 MB | 1,947 MB | 4 MB | 8 MB |
| postgres:16 running | 236 to 279 MB | 1,777 MB | 102 MB | 15 MB |
| postgres removed | the same as while it ran | 1,910 to 1,927 MB | 8 MB | 12 MB |
| then `echo 3 > drop_caches` in the guest | unchanged (254 MB in that run) | 1,919 MB | 3 MB | 12 MB |

**The guest is not holding the memory.** After the container is gone the guest has freed everything (page cache
back to 8 MB, 1.9 GB free). The host goes on holding every page the guest has ever touched, because nothing tells
it they are free again. So dropping caches does nothing here: there is nothing left to drop, and a freed page is
still the host's.

## The ways to give it back

| Way | Result |
|---|---|
| Drop caches in the guest | no change in the footprint |
| **Free page reporting** (`CONFIG_PAGE_REPORTING`, the guest tells the host about free pages by itself) | **not offered by Virtualization.framework's balloon.** The device's feature bits are 0 and 2 (`MUST_TELL_HOST`, `DEFLATE_ON_OOM`); bit 5 (`REPORTING`) is not set, so the kernel's reporting never starts |
| **The balloon, to a target near what is in use** (256 MB with about 100 MB in use) | 236 MB to 140 MB in about a second the first time; 268 MB to 243 MB the second. Uneven: the balloon takes whichever free pages the kernel hands it, and only those the guest had touched are worth anything to the host |
| **The balloon to the floor (128 MB) for a few seconds, then let go** | 273 to 133 MB, 261 to 156 MB, 264 to 126 MB. Letting go costs nothing: the guest gets pages back that the host has not allocated. Taking every free page is what makes it even |
| The balloon while postgres runs (target 512 MB) | 248 to 247 MB: what a running container uses is in use, and the balloon does not touch it. Postgres went on answering |
| A container started while the balloon is still inflated to 256 MB | postgres started in 91 ms and answered, with 20 MB free in the guest: it works, on the guest's last pages. Not something to rely on, so the policy lets the balloon go before any start |
| Stopping the VM | 0 MB. The next wake is a cold one |

## What the next start costs after a balloon cycle

`EXPERIMENTS.md` found a stall on the first allocation after a balloon had been in play (64 MB: 120 to 300 ms
against 16 to 22). Measured here, the same thing (a container that writes 64 MB to `/dev/shm`, whole `docker run`):

| | first | the next |
|---|---|---|
| fresh VM, no balloon ever | 81 ms | 101 ms |
| after inflate to 256 MB and deflate | 73 ms | 77 ms |

and `docker run --rm alpine echo hi`: 51 ms on the fresh VM, 40 ms after the cycle; in the policy's own runs below
94, 278 and 121 ms for the first run after a reclaim and 84, 188, 73 ms for the one after it. So there is a cost of
tens of milliseconds on the first start after a reclaim on this machine under this load, and no stall of the size
the earlier experiment saw (that one kept the balloon inflated while idle; this one lets it go after three
seconds, so the allocation meets free pages and not a balloon to deflate).

## The policy that was built

In the engine (`engine/vm.rs`, `schedule_reclaim`): when the VM has had nothing running for 10 seconds
(`Config::reclaim_idle_ms`) and something has run since the last time, the helper is told `balloon 128`, three
seconds later `balloon <all>`. A start that comes in between lets the balloon go first. The helper has the device
and the admin op (`vmm.swift`); a guest kernel without the driver ignores both.

Measured with the real engine (`policy.out`; postgres run for 6 s, removed, 16 s of nothing):

| Round | postgres running | removed | 16 s later | next `docker run` | the one after |
|---|---|---|---|---|---|
| 1 | 279 MB | 279 MB | **146 MB** | 94 ms | 84 ms |
| 2 | 259 MB | 259 MB | **133 MB** | 278 ms | 188 ms |
| 3 | 252 MB | 252 MB | **150 MB** | 121 ms | 73 ms |

So: **an idle-but-warm VM comes back to 133 to 150 MB** (the aim was under 150; a fresh VM is 92 to 100 MB, so some
40 to 50 MB of what was touched is not returned by one cycle), and **a VM with one postgres is 236 to 279 MB**
(under 300 with nothing done).

## What this does not do, plainly

- It does not reach the fresh VM's 92 MB. What stays is memory the guest's kernel still uses that it did not use
  at boot (slab went from 8 to 12 MB) and pages the balloon could not take.
- It does nothing while containers run: a long soak took the VM to 405 MB with containers coming and going and
  that memory is page cache and slab the guest is entitled to. A reclaim between bursts would return what was
  freed; the one under load that was built takes back 30 to 55 MB a time and the churn takes it again (below).
- It needs `CONFIG_VIRTIO_BALLOON` (and `MEMORY_BALLOON`) in the guest kernel. The engine's test assets now carry a
  kernel built from `memory.config`; the kernel's owner has to take the two options for this to be in the product.
- The three seconds and the 128 MB floor are first guesses that worked; neither was tuned.
- Not measured: a quiet machine; a guest larger than 2 GB (the balloon's pass is over all free memory, so it grows
  with the guest); many containers; what `DEFLATE_ON_OOM` does if a start races the inflate.

## Tuning (memory/tune.py; memory/tune.out)

Each row: a postgres with a 300,000-row table run and removed, then one way of reclaiming; the footprint before and
after, the time until the footprint stopped falling, and the CPU the VM's process spent. One run per row, at a
load average of 13 to 37 (the machine was shared), so the spread between rows is partly the machine's.

| Guest | fresh VM | floor 128, hold 1 s | hold 3 s | hold 6 s | floor 256, hold 3 s | compaction then hold 3 s | two inflates of 3 s |
|---|---|---|---|---|---|---|---|
| 2 GB | 99 MB | 311 → 252 | 381 → 245 | 322 → **157** | 312 → 209 | 312 → 236 | 289 → **156** |
| 4 GB | 198 MB | 417 → 323 | 393 → 280 | 397 → 251 | 413 → 340 | 410 → 341 | 402 → **226** |
| 8 GB | 288 MB | 479 → 405 | 481 → 337 | 501 → 342 | 508 → 391 | 488 → 425 | 501 → 460 |

VM CPU for one reclaim: 0.5 to 0.9 s at 2 GB, 0.6 to 1.4 s at 4 GB, 1.1 to 2.1 s at 8 GB. The next `docker run`
after the rows: 104 ms (2 GB), 52 ms (4 GB), 30 ms (8 GB): no stall.

What this says:

- **What matters is how long the balloon is held, and it is not the same on every run.** The guest fills the
  balloon at its own pace, slower on a busy Mac; a fixed 1 or 3 s returned a fifth to a half of what 6 s did. The
  engine therefore holds the balloon until the footprint has stopped falling for 1.5 s, for at most 12 s
  (`engine/reclaim.rs`), instead of a fixed time. Two inflates help for the same reason (more time inflated).
- **The floor matters**: 256 MB returned less than 128 at every size. 128 stays.
- **Compaction first does not help** (with `CONFIG_COMPACTION` in this kernel, `compact_memory` ran): no row got
  closer.
- **A fresh VM's footprint grows with the guest's size**: 99, 198, 288 MB at 2, 4 and 8 GB, before anything has
  run. A reclaim cannot go below it. So the 150 MB aim for an idle-warm VM is reachable at 2 GB (157 and 156 were
  reached) and not at 4 or 8 GB, where it should be read as "within 50 MB of the fresh VM". The engine's default
  guest stays 2 GB.
- **The leftover over a fresh VM** (35 to 60 MB at 2 GB): the guest's slab grows from 9 to 13 MB, page tables and
  kernel stacks do not; the rest is pages the balloon did not take within the hold (a longer hold or a second
  inflate takes most of it). Nothing cheap took it further.

## Reclaim under load (memory/soak-off.out, soak-on*.out)

Five minutes of `soak.py` (12 `docker run --rm` at a time, a published nginx hit all the while, no kills), 2 GB
guest. Each run's load average is in its file (8 to 45; the machine was shared).

| Run | reclaim | footprint every 15 s (MB), first → last | runs/s | median, 95th |
|---|---|---|---|---|
| soak-off | off | 222 → 326 (flat at 321–326 from minute 2) | 30.3 | 367, 544 ms |
| soak-on | on, first thresholds | 301 → 344 (peak 379) | 33.9 | 305, 450 ms |
| soak-on2 | on, never fired (thresholds too high) | 273 → 390 | 35.1 | 314, 501 ms |
| soak-on3 | on, waits for a gap between starts | 298 → 418 (peak 431, two falls of 35–40) | 36.3 | 313, 463 ms |
| soak-on4 | on, slack 48 MB | 289 → 374 (peak 398, falls of 30–40) | 31.3 | 320, 766 ms (load 45) |

What one reclaim under load did (engine.status `last_reclaim`, soak-on4): 418 → 365 MB in 2.3 s, while containers
started around it. The engine's load check logs what it saw every 30 s (`load check: footprint 342 MB, containers
use 22 MB, a fresh VM 102 MB`).

What this says:

- **It works and costs nothing visible**: no run failed, the run rate and median latency are the same with and
  without (the 95th moves with the machine's load more than with the reclaim), no start waited on it (it waits for a
  moment without a start in flight, for at most 10 s, and keeps 256 MB of headroom above what the containers use).
- **It does not lower the footprint under steady churn.** It takes back 30 to 55 MB each time, and the churn
  touches it again within a minute; every run ends at 325 to 420 MB. What churn holds is page cache and slab of
  containers that come and go, which the guest uses again at once. Reclaim under load is therefore kept, rate-limited
  to one a minute, as a ceiling-keeper, and the real return is the idle reclaim when the churn stops (133–157 MB).
- Not measured: the soak with 30 kills and the reclaim on for 10 minutes (that is in the final run, NOTES.md).
