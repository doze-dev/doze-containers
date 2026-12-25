# 0020. Memory and CPUs on demand: a high ceiling, memory added as containers need it, every core

Changed 2026-12-23 (owner): with no CPU count set, the VM gets four fifths of the Mac's cores, rounded down and never
less than 1 (`vmsize::auto_cpus`: 18 give 14, 8 give 6), not every core, so that a container using every CPU it has
leaves macOS a fifth. A person may still set any count from 1 to every core. Where this record says "every core"
below, read the engine's own count. The measurements below were made with every core.

Status: built for the go-live item "resources on demand" (owner, 7 Dec: "yes"; `briefs/containers-build.md`); the
way memory grows (added blocks, not a balloon alone) is for the owner to confirm.

## Context

The VM's memory and CPUs were fixed at boot: 2 GiB and 4 CPUs (`--memory`, `--cpus`). A container that needed more
than the VM had was killed for memory; a build could use 4 of the Mac's cores. Colima and Docker Desktop are the
same; OrbStack grows memory on demand.

The obvious way, a high ceiling with the virtio balloon holding the guest down to what containers use, was measured
first, and it does not keep an idle VM light:

- **The kernel pays for its ceiling at boot.** It keeps a 64-byte `struct page` for every 4 KiB it knows of (16 MiB
  a GiB) and writes all of them as it starts. A fresh VM's footprint on this Mac (M5 Max, 36 GiB, macOS 27), the
  release kernel, one container run, idle: **93 MiB at 2 GiB, 220 at 8, 381 at 16, 563 at 24**. The guest itself
  used 69 MiB at 16 GiB; the rest is that array. `rodata=on` changed nothing (399.9 vs 399.5 MB at 16 GiB).
- **The balloon cannot give it back.** It takes free pages, not the kernel's own, and Virtualization.framework
  frees a ballooned page only once macOS has compressed it (memory/REPORT.md, "1 Dec"). Inflating a fresh 24 GiB
  guest to 2 GiB took 0.82 s of the VM's CPU and moved the footprint from 563 to 591 MiB (up: the balloon's own
  bookkeeping).
- Free page reporting is still not offered by the framework's balloon; there is no virtio-mem device and no ACPI
  memory hotplug for a Linux guest. macOS 27 adds custom virtio devices (`VZCustomVirtioDevice` with shared memory
  regions), on which a virtio-mem could be built; not for a macOS 15 floor, and not tonight.

## Decision

- **The ceiling is most of the Mac's memory**: all but a quarter, and at least 4 GiB left to macOS and the person's
  programs, in whole 128 MiB blocks (`vmsize::ceiling_mb`: 27 GiB on a 36 GiB Mac, 12 on 16, 4 on 8). `--memory MB`
  still sets it.
- **The kernel starts with 2 GiB of it** (`--boot-memory MB`, the helper's `mem=`), what the VM had before, so a fresh
  VM costs what it did.
- **The agent adds the rest in 128 MiB blocks as containers need it** (`doze-guest`'s `memgrow`, `linux/memwatch.rs`)
  through the kernel's memory `probe` file. Upstream offers that file on x86 and powerpc only; the kernel build
  appends the same option for arm64 (`assets/kernel/arm64.Kconfig`, two lines; nothing else of the source changes)
  and turns on `MEMORY_HOTPLUG`, with each block online for the kernel's use at once.
  - **When**: the containers' cgroup (`/sys/fs/cgroup/doze`) has `memory.high` 256 MiB under what the kernel has.
    Crossing it makes the kernel reclaim their page cache and count a `high` event, whose change notice wakes the
    agent (`poll` on `memory.events`, no sampling). The agent adds blocks only if what the containers hold that
    reclaim cannot take (`anon` + `shmem` + `kernel` of `memory.stat`) leaves less than half of 1 GiB of headroom,
    and then enough for the whole 1 GiB. Page cache alone never grows the VM. A container that allocates faster than
    the agent answers is slowed at `memory.high`, not killed. Once nothing is left to add, `memory.high` is `max`
    and the ceiling is the kernel's out-of-memory limit, which the engine says in words (`out-of-memory`).
  - **Never back.** An added block stays until the VM sleeps: taking it offline would not give the Mac its pages.
- **Memory goes back to macOS as before** (decision 0008, `engine/reclaim.rs`): the heavy VM sleeps after 60 s idle,
  which returns all of it; the balloon returns what macOS has compressed. A fresh VM's size for those rules is now
  its boot memory's (`reclaim::fresh_mb`).
- **Every core**: `--cpus` defaults to the Mac's logical CPUs (18 here); the helper clamps to the framework's
  maximum. The kernel's `NR_CPUS` goes from 8 to 64 (it was 8, so a 10th core would not have come up).
- **CPUs on demand** (added 8 Dec, after the idle measurement in STATUS.md): an online vCPU that idles still wakes
  for the kernel's per-CPU work (18 of them cost an idle VM 22% more instructions and wakeups than 4). So the kernel
  brings up 4 (`--boot-cpus`, the helper's `maxcpus=`; `HOTPLUG_CPU` in the kernel) and the agent puts every other
  CPU online when the containers' tasks wait for one (a trigger on their cgroup's `cpu.pressure`, 150 ms in a second) and takes them offline
  when the containers' cgroup empties (`cgroup.events`, `populated 0`). Both are change notices; nothing samples
  (`doze-guest`'s `cpugrow`, `linux/cpuwatch.rs`). A container pinned with `--cpuset-cpus` to a CPU that is offline
  at its start is refused by the kernel; that is not handled yet.

## Consequences

- Measured on this Mac (8 Dec): a fresh VM with the 27 GiB ceiling and 18 CPUs: **104 MiB** (93 before, 2 GiB and
  4 CPUs; 563 with a 24 GiB ceiling and no hotplug). A container that wrote 3 GiB to `/dev/shm` got it in 0.69 s
  with no restart (two steps: 1,739 MiB held, +1 GiB; 2,798 held, +1.1 GiB; 4,173 MiB then). After it exited the
  VM held 3,229 MiB until it slept 60 s later (0 MiB). Idle CPU: STATUS.md, "Resources on demand".
- **The platform's limit, plainly**: memory a container used and freed stays the VM's while the VM is up (a running
  container keeps it up), until macOS compresses those pages (it does so when it needs memory) and the next balloon
  look (every 30 s) gives them back, or until the VM sleeps. On a Mac with free memory that is the heavy sleep, 60 s
  after the last container. Nothing in the framework frees a page the guest has touched and macOS has not compressed.
- `docker info` says the ceiling and every core; a container's `/proc/meminfo` says what the kernel has now (it grows).
- The reclaim under load still aims at "what containers use plus 256 MiB" of the ceiling; with memory added on
  demand that means every free page for at most 12 s, and only when macOS has compressed at least 128 MiB of the VM.
  The guest's pressure event lets it go at once, as before. The continuous balloon (`--balloon-continuous`, off) was
  not changed and does not know about added memory.
- Not measured: a ceiling past 27 GiB; a Mac at memory pressure with the new kernel; Intel Macs (no build).
- The kernel is 71,680 B larger (9,699,336 B; its line in `containers-asset-limits.txt` has room).
