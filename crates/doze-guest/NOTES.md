# doze-guest: notes

The guest agent of Doze Containers. Process 1 in the VM (or a child of the engine on a Linux host), and the container
runtime: there is no runc, containerd or dockerd under it. Last updated 2026-11-28.

## What is built

| Request | What the agent does |
|---|---|
| boot (process 1) | mounts a tmpfs and moves it over `/` (so `pivot_root` works later: the kernel's `rootfs` cannot be pivoted away from), `/proc`, `/sys`, `/dev` (devtmpfs), `/dev/pts`, cgroup2, `/run`; copies itself to `/doze-guest`; makes `/` read-only; brings loopback up; opens the control console raw; sends hello and `ready` |
| `prepare` | finds each layer (a `/dev/...` node or a virtio serial number; on a Linux host a directory or an EROFS file), mounts it read-only as EROFS, mounts a tmpfs for the writable layer, stacks them with `fsopen("overlay")` and one `lowerdir+` per layer. Any failure undoes everything |
| `start` | writes the plan's cgroup files into a new cgroup; `clone3` with `CLONE_INTO_CGROUP` and new mount, pid, ipc, uts, net and cgroup namespaces; the child executes the agent's binary again (`--child`) and walks `steps::steps`: private tree, take the bind sources, loopback, names, oom score, `pivot_root`, every mount of the plan by descriptor, device nodes and links, terminal, working directory, sysctls, masks, read-only paths, read-only root; then user, rlimits, no_new_privs, the five capability sets, chdir, `execve` |
| `exec` | the same child, joining the namespaces of the container's first process (`setns`, then a fork so the pid namespace applies) in the container's cgroup |
| `signal` | `kill` of the first process, or of every process in the cgroup (`cgroup.kill` for SIGKILL, `cgroup.procs` otherwise) |
| `freeze`, `thaw` | `cgroup.freeze`, then waits for `frozen` in `cgroup.events` |
| `stats` | `memory.current`, `usage_usec` of `cpu.stat`, `pids.current` |
| `resize`, `set-clock`, `shutdown`, `release` | `TIOCSWINSZ`; `clock_settime`; kill everything, `sync`, power off; unmount and remove exactly what `prepare` made |
| exits | one thread waits for every child; a tracked one is reported after its output has been sent, with `oom` from `oom_kill` in `memory.events`; any other is an orphan and is only reaped |

A container that asked for an init gets the agent's own binary bound read-only at `/sbin/docker-init`
(`doze_runspec::INIT_PATH`); run as `docker-init -- program`, it forks, forwards signals and reaps.

## Where it departs from the brief or from the two crates it uses

These are the places a reader would otherwise be surprised. The first four are gaps in `doze-containers-proto` and
`doze-runspec` that were worked around, not changed.

1. **`Op::Start` carries a `ProcessSpec`, which has no mount plan, cgroup plan, capabilities, rlimits, sysctls or
   generated files.** The engine puts a `plan::RunPlan` (those plans, made by `doze-runspec`'s own functions) as JSON
   in the spec's label `dev.doze.guest.plan`; the agent takes it out before the container sees the labels. A spec
   without the label gets the plan of `ContainerRequest::default()`. The protocol needs a field.
2. **A `Fault` has no exit code.** A failure to start carries Docker's 127 or 126 as `hint: "exit-code=127"`, with
   the error code `not-found` or `invalid`.
3. **There is no frame for "not ready".** A kernel that lacks a needed feature is refused as
   `{"err":{"id":0,"fault":...}}` in place of `ready`, and every request after it gets the same fault.
4. **`ExecUser`'s uid is only known in the guest** (the image's `/etc/passwd` is read after the pivot), so the
   capability sets are `doze_runspec::capability_sets(plan.capabilities, uid)` called in the child, unless the plan
   carries explicit sets (`RunPlan::capability_sets`).
5. **The control channel is the second virtio console (`hvc1`) when the host gives one, else `hvc0` shared with the
   kernel's messages.** Both were run (ring c). On the shared one the agent sets the kernel's console log level to 1
   and sends its own log as noise lines under the channel's lock.
6. **`prepare` with `read_only: true` is not lower-only.** node:22-slim has no `/etc/hosts`, and a mount point cannot
   be made on a root that was never writable. The root gets a 1 MiB tmpfs upper for mount points, and the child makes
   the root read-only before the program runs, whatever the plan says.
7. **The generated `/etc` files are bind mounts** from the agent's per-container directory, as `mount_plan` says
   (`MountSource::Generated`), not files written into the upper layer. Nothing is ever written inside a container's
   root from outside it.
8. **`CLONE_NEWCGROUP` is added** to the five namespaces of the brief, so `/sys/fs/cgroup` inside shows the
   container's own cgroup as `/` and nothing of the others.
9. **A terminal is opened in the container's own `/dev/pts`** by the child, and its controlling end is handed to the
   agent over a socket (`SCM_RIGHTS`). One from the agent's devpts has no name inside (`tty` says "not a tty").
10. **`LayerSource::File` with a directory** is a layer already unpacked, used as it is (how ring b gets a root file
    system without EROFS). With a regular file it is mounted as EROFS, which needs Linux 6.12; there is no loop-device
    fallback, and an older kernel is told so by name.

## Not built, or built in part

- **Networking beyond loopback.** A container's network namespace has `lo`, up, and nothing else.
- **Seccomp.** `spec.security.seccomp` is ignored: no filter is installed, default or otherwise.
- **The device cgroup.** See the security notes: this is the largest hole.
- **Named volumes and host devices** are refused with `unsupported` and the name. An anonymous volume (an image's
  `VOLUME`) is a directory in the writable layer: it lives and dies with the container, and nothing is copied up
  because nothing needs to be.
- **`all_host_devices`** (privileged) adds no device nodes. **`rootfs_propagation`** is ignored: the root is private.
- **`Event::Pressure`** is never sent (the kernel has no PSI). **`binfmt_misc`/Rosetta**: `architectures` is the
  agent's own only.
- **vsock.** The transport is behind `link::Link` and `link::Sink`, but no vsock implementation exists and no
  kernel fragment was made or tried. The console framing in `mux.rs` is the temporary stand-in for one connection
  per ticket.
- **Layers are mounted per container**, not shared between containers of one image (each mount of the same device
  shares the superblock, so the cost is a mount, not memory).
- **The 1 s bound** on `freeze` and on removing a cgroup (2,000 looks, 500 µs apart) is a poll, not an inotify wait.

## Every unsafe block

All 14 are in `src/sys/mod.rs`, in 10 functions. `unsafe_code` is `deny` for the crate; each function allows it
locally, and clippy's `undocumented_unsafe_blocks` and `multiple_unsafe_ops_per_block` are `deny`.

| Function | Unsafe operation | Why it is sound |
|---|---|---|
| `become_program` (child of `spawn`) | `dup2` | two integers, no memory; the source is open (borrowed by the caller) and every target is numbered below every source, checked in `spawn`, so no source is overwritten first |
| | `_exit` (twice) | ends the process only; runs no destructors, takes no locks |
| | `execve` | NUL-terminated `exe`; `argv` and `envp` are null-terminated arrays of pointers to NUL-terminated strings that live in the caller's frame, which this copy of the address space keeps until `execve` replaces it |
| `spawn` | `syscall(SYS_clone3)` | reads `size_of::<CloneArgs>()` bytes of a live `#[repr(C)]` struct laid out as `struct clone_args`; no `CLONE_VM`, no stack, no pointer fields set, so the child is a fork and the kernel writes nothing back. The child calls only the three functions above and allocates nothing, because it is one thread of a process with several |
| `exec` | `execve` | as above, with strings borrowed for the call |
| `fork` | `fork` | called only by the `--child` program and the init, which have one thread |
| `take_fd` | `OwnedFd::from_raw_fd` | called once each for descriptors 3, 4 and 5 at the start of `--child`, where `spawn`'s `dup2` put them and nothing else owns them |
| `kill` | `kill` | two integers; a pid of 0 or less (a process group) is refused before the call |
| `every_signal` | `sigfillset`, `assume_init` | writes a whole `sigset_t` through a pointer to room for one; then it is initialised |
| `block_signals` | `sigprocmask` | reads one initialised `sigset_t`; the old-set pointer is null |
| `wait_signal` | `sigwaitinfo` | reads one initialised `sigset_t`; the info pointer is null |
| `mount_setattr` | `syscall(SYS_mount_setattr)` | empty NUL-terminated path with `AT_EMPTY_PATH`; reads `size_of::<MountAttr>()` bytes of a live `#[repr(C)]` struct laid out as `struct mount_attr`; writes nothing back |

Everything else that touches the kernel is `rustix`'s safe API: the new mount API, `pivot_root`, `setns`, `openat2`,
capabilities and the other `prctl`s, ids, rlimits, the pty, `sendmsg`, netlink, `clock_settime`, `reboot`.

## What was tested, in which ring

| Ring | What | Count | Command |
|---|---|---|---|
| a. Pure, on macOS | protocol rules against a fake runtime; a property test (400 cases of up to 60 requests, exits, orphans and runtime refusals: one answer per request, the agent's table equals what is mounted and running after every move, and everything can always be torn down); the child's step order; mount options; cgroup files in a temp dir; the failure pipe and Docker's wording; capability masks (`a80425fb`); the kernel probe; the netlink bytes; ids and paths; the stream framing at every split point and under random cutting; the client against a recorded conversation | 56 tests | `cargo test -p doze-guest` |
| b. Linux 6.8, root, privileged container on Colima | the same 56 again on Linux, then 21 tests that each start a real `doze-guest --stdio` and check FROM INSIDE a container: process 1, alone, own names and namespaces; uid, gid, groups, the five capability masks, no_new_privs, umask, HOME; masked and read-only paths, and their absence when privileged; cgroup limits, rlimits and a sysctl read back; pids limit enforced; device nodes by number, links, every standard mount; overlay writes stay off the layer; binds read-write, read-only and shared; tmpfs options; read-only root; working directory made; exit codes, 127 and 126 in Docker's words; signals to one and to all; init; OOM with `oom: true` and not on the next run; freeze and thaw by CPU time; exec; 200 kB of every byte value through stdin and back; a terminal with resize and `/dev/console`; shutdown and channel-close both leave nothing running; `prepare` undone exactly and half-failed `prepare` leaving nothing; 300 layers; **200 start/stop cycles** (plain, terminal, init as a user, and failed start + exec + kill) with the agent's mounts, descriptors, threads, children, cgroups and state directory identical before and after; four hostile-image tests (below); the `sys` wrappers through the binary | 56 + 21 tests | `spikes/e0-containers/guest-boot/test-linux.sh` |
| c. Our kernel 6.18.58 under Virtualization.framework, the agent as `/init` | alpine, node (5 layers) and postgres (13 layers) from their EROFS disks, found by virtio serial, with specs from `doze_runspec::resolve` on each image's real config: 38 checks, then a clean power-off on `shutdown`. Run twice: control on `hvc1`, and on the one shared `hvc0` (`DOZE_ONE_CONSOLE=1`) | 38 checks, twice | `spikes/e0-containers/guest-boot/build.sh && cargo run -p doze-guest --example vmtest -- all` |

Ring c in detail: alpine's file and exit code; process 1 alone, names, default capabilities, loopback only, read-only
`/proc/sys`, masks; a user from the image's passwd; 127 and 126; a start after failed starts; stdin, 300 kB of
output, stderr apart; a terminal resized; freeze (CPU time 205112 µs before and after 400 ms frozen) and thaw; exec
(same host name, sees the container's process 1, exit code, 127); SIGTERM ignored by a process 1 with no handler,
SIGKILL 137, a handler's code, init and 143, signal to all; `memory.max` 16 MiB exceeded: 137 with `oom: true`;
read-only root; the clock set; node through `docker-entrypoint.sh`; a root prepared read-only; postgres through its
own entrypoint (initdb, temporary server, real server), `select version(), 6*7` through `exec` of `psql` answering
42, at least 6 processes in its cgroup, and the image's stop signal (SIGINT) giving exit 0.

Lints: `cargo clippy -p doze-guest --all-targets` is clean for macOS and for `--target aarch64-unknown-linux-musl`.
The test crate `tests/linux` and the example allow `too_many_lines` and `cognitive_complexity` (each test is one
scripted session), and four scripted unit tests allow `too_many_lines`, each with a WHY.

## Measurements

Apple silicon, macOS 27, 2 vCPUs, 1024 MB, 10 runs each, `cargo run --release -p doze-guest --example vmtest -- bench`.
The machine was shared with other builds throughout (load average 8 to 22), so these are upper bounds.

| | median | worst | best |
|---|---|---|---|
| `VZVirtualMachine.start` to `ready`, 1 layer disk | 130.0 ms | 151.6 ms | 124.5 ms |
| the same, 19 layer disks | 290.5 ms | 302.2 ms | 275.8 ms |
| `start` sent to first output byte received, alpine `echo hi` | 2.8 ms | 6.0 ms | 2.6 ms |
| prepare + start + exit + release, alpine | 3.6 ms | 7.1 ms | 3.4 ms |
| `start` to first output, node `console.log(1)` through its entrypoint | 40.5 ms | 113.4 ms (the first, cold) | 39.5 ms |
| postgres: `start` to the real server accepting connections (initdb included), once per run | 514 to 531 ms | | |

Two other runs of the same benchmark, under heavier load: `ready` at 138.8 / 153.8 ms and 224.7 / 367.9 ms (1 disk),
287.9 / 306.9 and 410.0 / 637.2 ms (19 disks); alpine first output at 27.9 / 44.9 ms (bimodal: four runs at 3 ms, six
at 26 to 45 ms) and 3.3 / 4.3 ms. The 30 ms mode appeared in one run only and was not explained. Each attached disk
adds about 8 ms to the boot.

The binary: **877,672 bytes**, static, `aarch64-unknown-linux-musl`, stripped, `opt-level = "z"` (set by
`guest-boot/build.sh` through `CARGO_PROFILE_RELEASE_OPT_LEVEL`; with the workspace's default 3 it is 1,109,464).

## Security notes

What a hostile image, or the program in it, could try against the agent, and what stops it.

- **Symlinks where the agent mounts or creates.** Every path of the image is resolved after `pivot_root`, when the
  container's root is the process's root, and with `openat2(RESOLVE_IN_ROOT)` on a descriptor of that root; the mount
  is then attached to the descriptor (`move_mount` with empty paths), so no path is looked up twice. A dangling
  symlink is followed by text, clamped at the root (`ids::follow`). Tested (ring b): symlinks at `/etc/hosts`,
  `/etc/hostname`, a tmpfs target, the working directory and a bind target, absolute and climbing with `..`, pointing
  at real files and directories on the agent's side; afterwards those are byte for byte untouched, nothing was
  created in them and the agent's mount table has nothing there.
- **`/proc` or `/sys` as a symlink** (so that the masks land elsewhere): those two are resolved with
  `RESOLVE_NO_SYMLINKS` and the start fails. Tested.
- **Files the agent reads** (`/etc/passwd`, `/etc/group`): opened non-blocking inside the root, used only if regular
  files, at most 4 MiB. A FIFO or a link to `/dev/zero` reads as empty. Tested.
- **Bind sources and generated files** are taken hold of before the pivot as detached mounts (`open_tree`), from
  paths the engine chose; nothing is written into a container's root from outside it, so there is no write to race.
- **The agent's binary.** The child sets itself non-dumpable before it enters anything, so `/proc/<pid>/exe` and its
  descriptors are closed to a container without `CAP_SYS_PTRACE` (tested: `/proc/1/exe` inside is the program, and
  no descriptor of the agent's reaches the program: `ls /proc/self/fd` shows 0 to 2 and its own). In the VM the binary is on a
  read-only root, and the init's copy is a read-only bind. Not done: re-executing from a sealed memfd, as runc does.
- **Names from the engine** (container ids, tickets, devices, cgroup file names) are checked by shape before they
  become paths, although the engine is trusted. Tested, pure and on Linux.
- **The stream channel.** Output is base64 inside `~o<ticket> ` lines, so a container cannot forge a frame; a line
  over 1 MiB from the engine is dropped whole. A container that floods its output blocks its own pump thread, not
  the agent's memory. Input from the engine is queued without bound (the engine is trusted).
- **Device nodes: only half stopped.** `/dev` is a tmpfs without `nodev` and the default capabilities include
  `CAP_MKNOD`. There is no device cgroup (it needs a BPF program on cgroup v2, and `CONFIG_CGROUP_BPF`), so a
  container can `mknod` and open any device. Shown in ring c before the fix below: a default alpine container made a
  node for the control console and wrote a line onto the channel, and made a node for another image's layer disk
  and read it. The console is now closed to it: the agent puts its control console in exclusive mode (`TIOCEXCL`),
  so an open without `CAP_SYS_ADMIN` fails with EBUSY (ring c checks this on both console arrangements). **The
  disks are not closed**: a container can still read every attached layer disk (they are attached read-only, so
  it cannot change them), and reach any other device the kernel has. Docker closes all of this with the device
  cgroup. Until the agent has one, a container is not a boundary against a program that makes device nodes.
- **No seccomp filter**, so the only limits on system calls are the capability sets.
- **A privileged container** has every capability and no masks, here as under Docker; it can reboot the VM.
- **Memory.** The writable layer and the generated files are tmpfs, charged to the container's cgroup when it writes.

## Not verified

- Anything on x86-64. Rosetta, `binfmt_misc`, images for another architecture.
- The agent as a child of an engine on a real Linux host with systemd (ring b is a privileged container with its own
  cgroup namespace), and rootless.
- File-backed EROFS (`LayerSource::File` with an image file): Colima's kernel is 6.8, so only the refusal path ran.
- EROFS layers with extended attributes, device nodes or whiteouts of directories (`doze-oci` lists these too).
- Process 1's reaping of orphans in the VM. The same loop is exercised in ring b (no zombie children after 200
  cycles with failed starts), but an orphan reparented to the VM's process 1 was not produced on purpose.
- The power-cut case: the agent dying with containers running, and a new agent being told everything again.
  `prepare` clears what a dead agent left, but nothing tested it.
- More than a few containers at once; many output streams at once on the one console; fairness between them.
- `memory.swap.max` (the VM kernel has no swap; the file is passed over, as runc does), `cpuset`, `cpu.weight`.
- Ambient and inheritable capabilities (the plans never ask for them; the code path exists and has not run).
- Bind mounts of virtio-fs paths, and `rshared`/`rslave` propagation beyond one `shared` bind in ring b.
- `set-clock` after a real host sleep; `resize` under a real terminal client; a pty's flow control.
- Behaviour against Docker itself, side by side. The wording of the two exec failures and the default capability
  mask are Docker's; everything else was checked against what the kernel reports, not against a running Docker.
- The 127/126 wording when the failure is in `execve` itself (ENOEXEC, a missing interpreter) and not in the lookup.
- Time from `start` to output on a VM that has been idle for seconds or minutes (PLAN 4.2's wake penalty).
