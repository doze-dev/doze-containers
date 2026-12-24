# 0027. The engine says when a container is ready, and holds its connections until then

Status: taken while building (23 Dec 2026), for the owner to confirm.

## Context

A published port's listener on the Mac accepts from the moment its container is made, so a connection to it says nothing
about the program inside. doze's stack daemon probed that listener and called a database ready before it listened. The
engine held a connection for 30 s from the start, whatever the container needed: a first start slower than that gave
its clients a closed connection. A command could not be the probe at all, and three places (the daemon, the engine,
Docker's health) each had their own idea of ready.

## Decision

- The engine probes from inside the VM and owns the answer (`starting`, `ready`, `not-ready` and why). Clients read
  it from the view and its events, or wait with `container.ready`; none probes a published port.
- The default is one published TCP port listening, as the agent reads it from the container's own socket tables. It
  connects to nothing, so no server logs a probe. One and not all: `docker run -P` publishes every port an image exposes,
  and images expose ports they do not open. Such a container is up, and must not read as waking for two minutes.
  `dev.doze.ready=port` asks for all of them.
- An image's `HEALTHCHECK` is nobody's default probe, a doze stack's container included. It was written for Docker,
  which holds nothing back for it, so a broken one (a `curl` the image does not have, a wrong path) goes unnoticed for
  years: as a default it would stop a block that works. It is the probe where `dev.doze.ready=health` asks.
- Probes run only while a container starts. A late one is never stopped for being late: a database's first start that
  loads its data takes what it takes, and ended half way it finds its files the next time, skips the loading and comes
  up "ready" with a part of the data. It is looked at again every 30 s and when somebody connects, and its sleep rule
  leaves it alone for the first hour of its run, and after that for as long as it is at work: an hour is common enough
  for a large seed or a restore on a busy laptop. One that has had its hour and does nothing sleeps after its idle time
  like any other, so that a probe that can never pass does not keep the VM up for good. One that is kept awake for its
  work says so beside what its probe was missing.
- At work is 0.5 % of one CPU or more since the last look, or 32 KB written to the disk each second or more. The agent
  reads both from the container's cgroup for `stats`. The CPU alone does not do: a dump that comes over a slow line and is
  written as it comes uses 0.1 % of one for hours (measured below). The time the engine's own commands run in the
  container (a probe, a health check) is left out of both: one that costs a second of CPU would else keep it awake for
  ever.
- What is written is the kernel's `io.stat`, which needs `CONFIG_BLK_CGROUP`: the VM's kernel has it for this, for
  there is no other figure of a container's own (`/proc/<pid>/io` is off in it too, and would miss what a killed process
  wrote). It counts at the disk, so a write that waits in memory counts when the kernel writes it out, up to 35 s later
  and in one go. So what is written at once counts for as long as a writer of 32 KB/s would take over it, up to two
  minutes, and one look that falls between two bursts does not make a steady writer idle.
- A look that has one figure and not the other: work in the one is work. Quiet in the one with the other not said is not
  known, and not known is not idle. A guest that has never said what is written cannot (an agent or a kernel from before
  this, a Linux host that does not hand on the `io` controller): there the CPU time decides alone, or nothing would ever
  sleep.
- Bytes that go to a folder of the Mac are not the guest's disk's and are not counted: a load that only writes slowly,
  into such a folder, is told by its CPU time alone. So is one under 32 KB/s.
- The engine decides this, in one place (`doze-containers-policy`, `ready/late.rs`), and says the outcome in the
  container's view (`ready.setting_up`). The doze daemon puts a stack's containers to sleep by the stack's idle time and
  follows that word; it has no hour of its own.
- A connection waits for its own port, so a container with several serves each as it opens. Where a probe is named, it
  waits for the probe too: Postgres listens a moment before it takes a query and answers meanwhile that it is starting up.
- How a container is judged may be said after it was made, with `container.ready`, and changed while it lives. The doze
  daemon says it that way and puts no label: labels count for whether a container is still what its block asks for, and
  an upgrade or an edit of `ready` would have made the container again, a database with no named volume empty.
- What waits is bounded. At most 64 connections wait for one container; the rest are closed, and its log says so once.
  A client that has left gives its place back: at once if it had sent nothing, after 10 s if it had, since a client that
  is only done writing looks the same. A port that listens on the container's loopback alone for 5 s holds nobody any
  longer, and the log says why; the 5 s are for images that set themselves up on the loopback first.
- The default bound is 120 s: well past a first `initdb` or `mariadb-install-db` on a small VM, and still an end.

## Consequences

- A container none of whose published TCP ports ever listens reads `not-ready` after 120 s, and goes on running. A
  connection made at its start waits that long, where it was closed after 30 s; one to a dead port of a container that
  serves another waits as long too, for the port may still open.
- The default does not know that Postgres is still recovering when its port opens: a client that connects in that
  moment reads `the database system is starting up` (five of eight wakes of a sleeping one, on the Mac above). A Postgres
  container should name
  `exec:pg_isready -h 127.0.0.1`. Without `-h` it passes on the socket of the server `initdb` runs for itself.
- An `exec` that never ends is counted a miss after 10 s and killed, with its whole process group. One that cannot be
  killed is not run again beside itself, and no probe counts as a use of its container.

## Evidence

- What containers use of one CPU, four samples of 30 s each (24 Dec 2026, a throwaway engine on a Mac, 4 CPUs, 2 GiB, all
  eight side by side, the Mac's load about 10):

  | Container | Share of one CPU |
  |---|---|
  | `postgres:17`, idle | 0.00 to 0.02 % |
  | `valkey/valkey:8`, idle | 0.06 to 0.08 % |
  | `mariadb:11`, idle | 0.00 to 0.01 % |
  | `sleep` | 0.00 % |
  | `dd`, 1 MB and an `fsync` each second | 0.06 to 0.09 % |
  | `dd`, 1 MB and an `fsync` ten times a second at most | 0.53 to 0.85 % |
  | `dd` with `oflag=direct`, all the time | 11 to 26 % |
  | `dd` of 4 KiB with `oflag=dsync`, all the time | 93 to 98 % |
- What the kernel says they write, fourteen looks 30 s apart on the kernel with `BLK_CGROUP` (24 Dec 2026, the same Mac and
  sizes, all side by side):

  | Container | KB in each look | Share of one CPU |
  |---|---|---|
  | `postgres:17`, idle | 0 in nine, 8 to 389 in five | 0.01 to 0.03 % |
  | `valkey/valkey:8`, idle | 0 | 0.07 to 0.12 % |
  | `valkey/valkey:8` that saves each minute, a key set every 10 s | 0 or 4 | not taken |
  | `mariadb:11`, idle | 0 | 0.00 to 0.01 % |
  | 100 KB each second, to a volume | 3,002 to 3,105 | 0.06 to 0.10 % |
  | 100 KB each second, to its own layer | 3,002 to 3,105 | 0.06 to 0.10 % |
  | 1 MB each second, to a volume | 20,972 to 44,040 | 0.07 to 0.11 % |
  | 1 MB each second with an `fsync` | 30,409 to 31,457 | 0.08 to 0.12 % |
  | 1 MB each second, to a folder of the Mac | 0 | 0.08 to 0.12 % |

  32 KB/s is 983 KB in a look: two and a half times the most an idle server wrote in one, a third of what 100 KB/s does.
  Buffered writes are the writer's own in the kernel's count, on a volume and on a layer (both ext4; overlayfs writes to
  the file below): 46.4 MB were counted of a 47.9 MB file.
- The hour, on the same Mac with an hour of 40 s (a debug build's `DOZE_TEST_SETTING_UP_MS`; no release reads it) and a
  stack whose idle time is 2 s (`doze-daemon`, `ready_by_hand.rs`): a Postgres whose seed is at work for 84 s, given 5 s
  to be ready, was said to be kept awake for its work at 66.6 s, was ready at 90.3 s with all 700 rows, and slept 2 s
  later. Beside it a Valkey probed on a port it does not open slept at 68.7 s. A container that did nothing, with a
  probe and a health check that used 2.3 % of a CPU between them, was said to do nothing at 63.4 s.
- One that only writes, past an hour of 40 s (the same Mac, 30 s looks): 100 KB each second for eight minutes, then
  nothing. It was kept at every look from 65 s to 605 s, was said to do nothing at 636 s, about two minutes after its
  last write, and never in between. Beside it a container that did nothing was said to at 96 s and slept at 115 s.
- `doze-containers-policy/src/ready/late.rs` and `work.rs`: every state of a late run looked at in every way, and what
  counts as work, with bursts that fall anywhere between the looks. `doze-containers/src/tests/settingup.rs`: the same through the engine and its sleep rule.

- `doze-containers-policy/src/ready.rs`: every phase fed everything, feeding twice, the pauses and the bound.
- `doze-containers/src/tests/ready.rs`: the bound, each probe, a sleeping VM, a crash, a takeover, a Linux host's
  kernel, and probes counted after each outcome. `held.rs`: who waits, how many, over both roads into the VM, and what
  ends a wait. `judged.rs`: a container judged another way while it lives.
- A real Mac (23 Dec 2026, a throwaway engine, 4 CPUs, 2 GiB, the Mac's load 4.0 to 4.5), ten starts each with the VM
  off and a fresh volume, five clients connecting the moment `start` answers. No client of the 150 saw an error.
  Milliseconds from the start's request:

  | Image | First query answered, median (worst) | Ready, median (worst) |
  |---|---|---|
  | `postgres:17` | 929 (1,269) | 988 (1,322) |
  | `valkey/valkey:8` | 210 (708) | 228 (709) |
  | `mariadb:11` | 3,064 (4,215) | 3,200 (4,198) |

  The same on a Linux host (Ubuntu 24.04, Linux 6.8, a 4-CPU VM, its load under 1): 686 (805) and 767 (913); 61 (77)
  and 92 (105); 3,241 (5,680) and 3,317 (5,741). No client of that run saw an error either; in another run of the ten
  Postgres starts, two clients of one start read `the database system is starting up` (above).

- On the same Mac, a program that listens after 40 s: engine 0.1.10 closed the client at 30.0 s, and this answers it at
  40.1 s.
- The same Mac, 24 Dec 2026, a throwaway engine (load 5 to 12, another build running):
  - `postgres:17` with a seed of 40 s and `ready_timeout = "8s"`, through doze's stack engine: its clients heard why at 8.3 s,
    it ran on, and was ready at 60.4 s with all of its 1,000 rows. After a sleep and an edited `ready` it was the same
    container with the same rows, though it names no volume.
  - 100 clients of a container that never listens, the daemon allowed 256 descriptors: 64 waited, 36 read an end, none a
    reset; 168 descriptors. With five such containers it raised its own soft limit of 256: 320 waited, on 700 descriptors.
  - 25 stops of the VM, each with a wake by a query: 9 threads in the daemon after the first and 10 after the last, 4 asleep.
