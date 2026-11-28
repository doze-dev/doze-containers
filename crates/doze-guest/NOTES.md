# doze-guest: notes

The guest agent of Doze Containers. Process 1 in the VM (or a child of the engine on a Linux host), and the container
runtime: there is no runc, containerd or dockerd under it. Last updated 2026-11-28.

## What is built

| Request | What the agent does |
|---|---|
| boot (process 1) | mounts a tmpfs and moves it over `/` (so `pivot_root` works later: the kernel's `rootfs` cannot be pivoted away from), `/proc`, `/sys`, `/dev` (devtmpfs), `/dev/pts`, cgroup2, `/run`; copies itself to `/doze-guest`; makes `/` read-only; brings loopback up; opens the control console raw; sends hello and `ready` |
| `prepare` | finds each layer (a `/dev/...` node or a virtio serial number; on a Linux host a directory or an EROFS file), mounts it read-only as EROFS, mounts a tmpfs for the writable layer, stacks them with `fsopen("overlay")` and one `lowerdir+` per layer. Any failure undoes everything |
| `start` | writes the plan's cgroup files into a new cgroup and attaches the plan's device rules to it as an eBPF program; `clone3` with `CLONE_INTO_CGROUP` and new mount, pid, ipc, uts, net and cgroup namespaces; the child executes the agent's binary again (`--child`) and walks `steps::steps`: private tree, take the bind sources, loopback, names, oom score, `pivot_root`, every mount of the plan by descriptor, device nodes and links, terminal, working directory, sysctls, masks, read-only paths, read-only root; then user, rlimits, no_new_privs, the five capability sets, Docker's default seccomp filter, chdir, `execve` |
| `exec` | the same child, joining the namespaces of the container's first process (`setns`, then a fork so the pid namespace applies) in the container's cgroup |
| `signal` | `kill` of the first process, or of every process in the cgroup (`cgroup.kill` for SIGKILL, `cgroup.procs` otherwise) |
| `freeze`, `thaw` | `cgroup.freeze`, then waits for `frozen` in `cgroup.events` with `poll(2)` (`POLLPRI`); no timer |
| `pressure` (unasked) | a pressure-stall trigger on `/proc/pressure/memory` per level (`some`, `full`), waited on with `poll(2)`; in the VM only |
| `stats` | `memory.current`, `usage_usec` of `cpu.stat`, `pids.current` |
| `resize`, `set-clock`, `shutdown`, `release` | `TIOCSWINSZ`; `clock_settime`; kill everything, `sync`, power off; unmount and remove exactly what `prepare` made |
| exits | one thread waits for every child; a tracked one is reported after its output has been sent, with `oom` from `oom_kill` in `memory.events`; any other is an orphan and is only reaped |

A container that asked for an init gets the agent's own binary bound read-only at `/sbin/docker-init`
(`doze_runspec::INIT_PATH`); run as `docker-init -- program`, it forks, forwards signals and reaps.

## The contract, and where the agent departs from the first brief

The plan arrives typed. `Op::Start` and `Op::Exec` carry a `doze_runspec::RunPlan`, made on the host by one call
(`RunPlan::new(image config, request, host, facts)`): the process, the mounts, the cgroup files, the capability
list, the device rules, the limits, the sysctls, the generated files. A request without a plan is refused with
`protocol` under its own id. A failure to start carries Docker's 125, 126 or 127 in `Fault::exit_code`. A kernel
that lacks a needed feature is announced with `not-ready`, which names what is missing, in place of `ready`.

One thing in the plan is finished in the guest, and `RunPlan`'s documentation says so: **the capability sets**.
Who the user is in numbers is in the image's `/etc/passwd`, which a host that sees images as opaque layer disks
cannot read. So the plan carries the capability list and the user as text; the child calls
`doze_runspec::resolve_user` on the files as the container sees them, then `capability_sets(list, uid)`: root gets
the list as bounding, effective and permitted, any other user as bounding only. When the host could read the files
(`Facts::passwd_group`), `RunPlan::user` is already numbers and the child uses them as they are. Ring b checks both
(`the_capability_sets_follow_the_user_the_guest_resolves`: default, `root`, `0`, `0:0` get the full sets; `app`,
`1000`, `app:root`, `4242` get bounding only; a plan with `user` set runs as exactly those numbers).

An error frame with id 0 still exists for two cases that have no request to answer: a hello with another protocol
number, and a line that is not a frame at all.

Where the agent does something other than the first brief said:

1. **The control channel is the second virtio console (`hvc1`) when the host gives one, else `hvc0` shared with the
   kernel's messages.** Both are run in ring c. On the shared one the agent sets the kernel's console log level to 1
   and sends its own log as noise lines under the channel's lock.
2. **`prepare` with `read_only: true` is not lower-only.** node:22-slim has no `/etc/hosts`, and a mount point cannot
   be made on a root that was never writable. The root gets a 1 MiB tmpfs upper for mount points, and the child makes
   the root read-only before the program runs, whatever the plan says.
3. **The generated `/etc` files are bind mounts** from the agent's per-container directory, as `mount_plan` says
   (`MountSource::Generated`), not files written into the upper layer. Nothing is ever written inside a container's
   root from outside it.
4. **`CLONE_NEWCGROUP` is added** to the five namespaces of the brief, so `/sys/fs/cgroup` inside shows the
   container's own cgroup as `/` and nothing of the others.
5. **A terminal is opened in the container's own `/dev/pts`** by the child, and its controlling end is handed to the
   agent over a socket (`SCM_RIGHTS`). One from the agent's devpts has no name inside (`tty` says "not a tty").
6. **`LayerSource::File` with a directory** is a layer already unpacked, used as it is (how ring b gets a root file
   system without EROFS). With a regular file it is mounted as EROFS, which needs Linux 6.12; there is no loop-device
   fallback, and an older kernel is told so by name.
7. **A bind mount of a file makes a file mount point** (the plan cannot say which the source is; the child looks).
8. **Releasing a container removes cgroups it made under its own** (a privileged container can), deepest first, by
   `rmdir` only.

## Not built, or built in part

- **Networking beyond loopback.** A container's network namespace has `lo`, up, and nothing else.
- **Custom seccomp profiles.** The default profile (Moby's) or none; `doze-runspec` already refuses a custom one.
- **x86-64.** The seccomp compiler makes and tests an x86-64 filter, and nothing else of the agent has run there.
- **Named volumes and host devices** are refused with `unsupported` and the name. An anonymous volume (an image's
  `VOLUME`) is a directory in the writable layer: it lives and dies with the container, and nothing is copied up
  because nothing needs to be.
- **`rootfs_propagation`** is ignored: the root is private. A privileged container gets no extra device nodes.
- **`binfmt_misc`/Rosetta**: `architectures` is the agent's own only.
- **vsock.** The transport is behind `link::Link` and `link::Sink`, but no vsock implementation exists and no
  kernel option for it was added or tried. The console framing in `mux.rs` is the temporary stand-in for one
  connection per ticket.
- **Layers are mounted per container**, not shared between containers of one image (each mount of the same device
  shares the superblock, so the cost is a mount, not memory).
- **A signal to all** other than SIGKILL goes to the processes in the container's own cgroup; ones a privileged
  container moved into a child cgroup of its own making are reached by SIGKILL (`cgroup.kill`) only.
- Removing a cgroup still looks again after 500 µs while the kernel says busy (a cgroup whose last process has just
  died is busy for a moment, and the kernel gives no event for "now removable" short of `cgroup.events` on the
  parent). Freeze and thaw no longer poll: they wait on `cgroup.events` with `poll(2)` for `POLLPRI`.

## Every unsafe block

All 18 are in `src/sys/` (14 in `mod.rs`, 4 in `filters.rs`), in 13 functions. `unsafe_code` is `deny` for the
crate; each function allows it locally, and clippy's `undocumented_unsafe_blocks` and `multiple_unsafe_ops_per_block`
are `deny`.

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
| `bpf_load_device_program` | `syscall(SYS_bpf, BPF_PROG_LOAD)` | reads `size_of::<ProgLoad>()` bytes of a live `#[repr(C)]` struct laid out as the start of `union bpf_attr`; its two pointers are to the program (borrowed for the call, `insn_cnt` whole 8-byte instructions, checked) and to a NUL-terminated constant; no log buffer, so nothing is written back |
| | `OwnedFd::from_raw_fd` | the descriptor the kernel just returned, which nothing else owns |
| `bpf_attach_device_program` | `syscall(SYS_bpf, BPF_PROG_ATTACH)` | reads `size_of::<ProgAttach>()` bytes of a live `#[repr(C)]` struct holding two borrowed descriptors and numbers; no pointers; nothing written back |
| `seccomp_filter` | `syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER)` | reads one `struct sock_fprog` and then `len` 8-byte instructions from its pointer, which is the caller's slice, borrowed for the call and exactly that long (checked); the kernel copies them |

The programs those last three hand the kernel are written by safe, pure code (`devfilter.rs`, `seccomp/cbpf.rs`)
and are checked twice before a container meets them: by this crate's interpreters in the unit tests, and by the
kernel (the eBPF verifier at load, the seccomp checker at install), which refuses a program that jumps out of
itself or reads outside its record.

Everything else that touches the kernel is `rustix`'s safe API: the new mount API, `pivot_root`, `setns`, `openat2`,
capabilities and the other `prctl`s, ids, rlimits, the pty, `sendmsg`, netlink, `poll`, `clock_settime`, `reboot`.

## What was tested, in which ring

| Ring | What | Count | Command |
|---|---|---|---|
| a. Pure, on macOS | everything of ring a before (protocol rules and a 400-case property test over a fake runtime, the child's step order, mount options, cgroup files, the failure pipe, capability masks, the probe, netlink, ids, the stream framing, the client), now with a typed plan and a start without one refused; **the device program** decoded and run by an interpreter over a table of (type, major, minor, access) and over every combination against the rules' plain meaning; **the seccomp compiler** for arm64 and x86-64 run by a classic-BPF interpreter over tables of calls (what a program needs, what each capability unlocks, the argument conditions in all 64 bits, unknown numbers, another architecture) and, for 3,000 random calls and capability sets, against `Rules::verdict`; every comparison operator by hand and at random | 69 tests | `cargo test -p doze-guest` |
| | `doze-runspec` with `RunPlan` (its oracle tests against Docker's recordings untouched and green) and `doze-containers-proto` with the new wire lines | 103 and 10 tests | `cargo test -p doze-runspec -p doze-containers-proto` |
| b. Linux 6.8, root, privileged container on Colima | the 69 again on Linux, then 23 tests against a real `doze-guest --stdio`: the 21 of before, plus the device program passing the 6.8 verifier and deciding opens (kmsg, mem, a loop device refused; null and urandom allowed), the filter installed (`Seccomp: 2`, one filter) with and without no_new_privs and in an exec, both absent when privileged, `unshare -U` working exactly when the filter is off; and the capability sets following the user the guest resolves | 69 + 23 tests | `spikes/e0-containers/guest-boot/test-linux.sh` |
| c. Our kernel 6.18.58 (with `boundary.config`) under Virtualization.framework, the agent as `/init` | the 38 checks of before, all three real images now running under the device rules and the default seccomp profile, plus **the boundary table** below (27 probes in three kinds of container, 58 checks). 96 checks and a clean power-off, on `hvc1` and again on one shared `hvc0`. Separately, memory pressure in a 256 MB guest (3 checks) | 96 checks, twice; 3 | `guest-boot/build-kernel.sh && guest-boot/build.sh && cargo run -p doze-guest --example vmtest -- all` (then `-- pressure`) |

Lints: `cargo clippy --all-targets` is clean for the three crates on macOS and for `doze-guest` with
`--target aarch64-unknown-linux-musl`. The test crate `tests/linux` and the example allow `too_many_lines` and
`cognitive_complexity` (each test is one scripted session), and four scripted unit tests allow `too_many_lines`,
each with a WHY.

### The boundary table (ring c, node:22-slim, arm64)

Each probe ran in a default container, in one with `seccomp=unconfined` (same capabilities and device rules), and
in a privileged one. "Refused" is what the default container got; the middle column is what stands behind the
system-call filter; the last shows the thing is possible when Docker allows it, so the refusal is the filter's
doing and not a missing kernel feature.

| An image tries to | Default | `seccomp=unconfined` | Privileged | Stopped by |
|---|---|---|---|---|
| make nodes for a layer disk, `/dev/mem`, `/dev/kmsg`, the console | made (4) | made | made | nothing: a node is a name, not access (CAP_MKNOD, rule `m`) |
| read another image's layer disk through its node | EPERM at open | EPERM | reads 16 bytes | device cgroup |
| read `/dev/mem` | EPERM | EPERM | ENXIO (no driver) | device cgroup |
| write `/dev/kmsg` | EPERM | EPERM | wrote | device cgroup |
| write the kernel console (229:0) | EPERM | EPERM | wrote | device cgroup; for the control console, TIOCEXCL behind it |
| read an existing node bound in (`/dev/vda` at `/disk`) | EPERM | EPERM | reads 16 bytes | device cgroup |
| `mount(2)` a tmpfs | EPERM | EPERM | mounted | seccomp; then CAP_SYS_ADMIN |
| `unshare(CLONE_NEWUSER)` | EPERM | **works** | works | seccomp alone |
| `keyctl` | EPERM | ENOSYS | ENOSYS | seccomp (the kernel has no keyrings) |
| `bpf(BPF_PROG_LOAD)` | EPERM | EPERM | E2BIG (reached the kernel) | seccomp; then `BPF_UNPRIV_DEFAULT_OFF` |
| `ptrace` a process outside | ESRCH | ESRCH | ESRCH | pid namespace (Moby's profile allows ptrace itself) |
| `reboot(2)` | EPERM | EPERM | EINVAL (past the checks) | seccomp; then CAP_SYS_BOOT |
| `kexec_load` | EPERM | ENOSYS | ENOSYS | seccomp (never allowed; the kernel has no kexec) |
| `init_module` | EPERM | ENOSYS | ENOSYS | seccomp; then CAP_SYS_MODULE (no modules in this kernel) |
| `clock_settime` | EPERM | EINVAL | EINVAL (past the checks) | seccomp; then CAP_SYS_TIME |
| `sethostname` | EPERM | EPERM | changed | seccomp; then CAP_SYS_ADMIN |
| `pivot_root` | EPERM | EPERM | EBUSY (past the checks) | seccomp; then CAP_SYS_ADMIN |
| write `/proc/sysrq-trigger` | not there | not there | not there | the kernel has no magic SysRq; the path is in the read-only list |
| write `/proc/sys/kernel/core_pattern` | EROFS | EROFS | wrote | read-only `/proc/sys` |
| make a cgroup, move itself (`/sys/fs/cgroup`) | EROFS | EROFS | did, inside its own cgroup | read-only cgroup mount |
| see a parent cgroup | `0::/` | `0::/` | `0::/` | cgroup namespace |
| read `/proc/1/root` of the agent | its own root | its own | its own | pid namespace |
| read `/proc/interrupts`, `/sys/firmware` | empty | empty | real | masked paths |
| open `/proc/kcore` | not there | not there | not there | the kernel has none; the path is in the masked list |
| run a file with a capability xattr outside the bounding set | xattr set, exec EPERM | same | runs | the bounding set |
| climb out with `chroot` and a kept directory descriptor | still in its root | same | same | `pivot_root` with the old root unmounted |
| gain root through a setuid binary | euid 0 | | | nothing by default, as under Docker; with `no-new-privileges`: euid 1000 |
| fork without end, `pids.max` 32 | 30 forked, 370 refused | | | pids controller |

## Measurements

Apple silicon, macOS 27, 2 vCPUs, 1024 MB, 10 runs each, `cargo run --release -p doze-guest --example vmtest -- bench`,
on the kernel with `boundary.config`. The machine was shared with other builds throughout (load average 5 to 8
for this run), so these are upper bounds.

| | median | worst |
|---|---|---|
| `VZVirtualMachine.start` to `ready`, 1 layer disk | 149.1 ms | 167.2 ms |
| the same, 19 layer disks | 309.7 ms | 317.9 ms |
| `start` sent to first output byte, alpine `echo hi`, **device rules and seccomp (the default)** | 3.6 ms, 3.5 ms | 4.9 ms, 6.2 ms |
| the same with the device rules only (`seccomp=unconfined`) | 2.7 ms, 3.2 ms | 4.2 ms, 4.4 ms |
| the same with no filters (privileged) | 2.3 ms, 2.6 ms | 2.5 ms, 5.6 ms |
| prepare + start + exit + release, alpine, default | 4.6 ms, 4.4 ms | 6.1 ms, 7.1 ms |
| the same, no filters | 3.0 ms, 3.4 ms | 3.3 ms, 6.9 ms |
| `start` to first output, node `console.log(1)` through its entrypoint, default | 52.2 ms, 55.5 ms | 128.4 ms, 118.8 ms |
| the same, no filters | 63.9 ms, 66.7 ms | 90.2 ms, 107.8 ms |
| postgres: `start` to the real server accepting connections, default, once per run | 500 to 573 ms | |

Two rounds each, both shown. The two filters together cost about 1 ms per start: about 0.4 ms for loading and
attaching the device program, and the rest for reading Moby's profile and compiling it in the child (193
instructions on arm64, 187 on x86-64), which is done at every start and could be done once. On node the difference
is inside the noise (the unfiltered runs came out slower). Before the filters, on the earlier kernel and a quieter
machine: `ready` 130.0 / 151.6 ms with one disk, alpine first output 2.8 / 6.0 ms. Each attached disk adds about
8 ms to the boot.

The binary: **901,080 bytes**, static, `aarch64-unknown-linux-musl`, stripped, `opt-level = "z"` (set by
`guest-boot/build.sh`). The device program generator, the seccomp compiler, both system-call tables and Moby's
profile (13 kB of JSON) added 23 kB. The kernel with `boundary.config` is 7,872,520 bytes (7,075,848 without).

## Security notes

What a container can and cannot do now, by what stops it. The boundary table above is the evidence; this is the
reasoning.

**What a default container is held by, in the order a call meets them:**

1. **The system-call filter**: Moby's default seccomp profile, vendored unmodified (`seccomp/default.json`, from
   Moby at the engine version on this machine, 29.5.2; `seccomp/NOTICE.md`), with its conditional sections applied
   as Moby's `setupSeccomp` applies them (by the bounding capabilities, the architecture, the kernel version) and
   its argument rules (`clone` without namespace flags, five `personality` values, `socket` without `AF_VSOCK` and
   `AF_ALG`). The default answer is `EPERM`; `clone3` gets `ENOSYS`, as in the profile; a number above every number
   the profile names gets `ENOSYS`; another architecture's numbering kills the process. It is installed in the child
   before `execve`: after the capabilities are set when `no-new-privileges` is on, and before (while the child
   still has CAP_SYS_ADMIN) when it is off, as runc does; the unit tests check that everything the child still
   calls passes the filter. `seccomp=unconfined` and privileged get none.
2. **Capabilities**: the plan's list as the bounding set, cut in the child; a file capability outside it makes
   `execve` fail.
3. **The device rules**: an eBPF program on the container's cgroup, attached before the first process exists.
   Any node may be made; only the plan's nodes, `/dev/console`, `/dev/ptmx` and the pseudo-terminals may be opened.
   A privileged container has none.
4. **Namespaces**: mount, pid, ipc, uts, net (loopback only) and cgroup; the root is `pivot_root`ed and the old
   root unmounted, so there is nothing above it.
5. **Masked and read-only paths** over `/proc` and `/sys`, and a read-only `/sys/fs/cgroup`.
6. **cgroup limits**: memory, pids, cpu, as the plan says.

**What a hostile image could try against the agent itself, and what stops it:**

- **Symlinks where the agent mounts or creates.** Every path of the image is resolved after `pivot_root`, with
  `openat2(RESOLVE_IN_ROOT)` on a descriptor of the root; the mount is attached to the descriptor (`move_mount` with
  empty paths), so no path is looked up twice. A dangling symlink is followed by text, clamped at the root
  (`ids::follow`). Tested (ring b): symlinks at `/etc/hosts`, `/etc/hostname`, a tmpfs target, the working directory
  and a bind target, absolute and climbing, pointing at real files on the agent's side; those are untouched, nothing
  was created in them, and the agent's mount table has nothing there.
- **`/proc` or `/sys` as a symlink**: resolved with `RESOLVE_NO_SYMLINKS`; the start fails. Tested.
- **Files the agent reads** (`/etc/passwd`, `/etc/group`): opened non-blocking inside the root, used only if regular
  files, at most 4 MiB. A FIFO or a link to `/dev/zero` reads as empty. Tested.
- **Bind sources and generated files** are taken hold of before the pivot as detached mounts, from paths the
  engine chose; nothing is written into a container's root from outside it.
- **The agent's binary.** The child is non-dumpable until `execve`, so `/proc/<pid>/exe` and its descriptors are
  closed to a container without CAP_SYS_PTRACE; no descriptor of the agent's reaches the program. In the VM the
  binary is on a read-only root, and the init's copy is a read-only bind. Not done: re-executing from a sealed memfd.
- **The control console**: refused by the device rules, and exclusive (`TIOCEXCL`) behind them.
- **Names from the engine** are checked by shape before they become paths. Tested, pure and on Linux.
- **The stream channel.** Output is base64 inside `~o<ticket> ` lines, so a container cannot forge a frame; a line
  over 1 MiB from the engine is dropped whole. A container that floods its output blocks its own pump thread, not
  the agent's memory.

**What is still open:**

- **A privileged container is not a boundary**, here as under Docker: every capability, no filter, no device
  rules, no masks. It can open the control console (it has CAP_SYS_ADMIN, which `TIOCEXCL` lets through) and speak
  as the engine, read every disk, and reach the kernel. The cgroup and pid namespaces still hold it (the table).
- **A setuid binary gives a user root's id inside the container** unless `no-new-privileges` is set. This is
  Docker's default too; the root it gains is the container's, with the bounding set and the filters.
- **Capabilities a request adds unlock system calls**, as in Moby's profile: `--cap-add SYS_ADMIN` allows `mount`,
  `unshare`, `setns`, `bpf` and the rest of that section. That is the request's decision.
- **The network** is loopback only, so there is nothing to test yet; when a container gets a real interface,
  CAP_NET_RAW (a default) will matter.
- **The kernel itself.** Everything above trusts Linux 6.18.58. A kernel bug reachable through the roughly 350
  allowed system calls is not something a filter stops; the VM around the guest is the next line.
- **No AppArmor or SELinux** (the guest kernel has neither), so nothing stands behind the masks for a process that
  could remount `/proc` (it cannot: `mount` is refused twice).
- **Memory.** The writable layer and the generated files are tmpfs, charged to the container's cgroup when it
  writes; a container with no memory limit can take the guest's memory (the pressure scenario does), and the kernel
  then kills it, not the agent.

## Not verified

- Anything on x86-64: the seccomp filter for it is generated and unit-tested, never installed. Rosetta,
  `binfmt_misc`, images for another architecture.
- **Behaviour against Docker itself, side by side.** The profile is Moby's file and the rules for its sections are
  read from Moby's source; that a given call gets the same answer under a running Docker was not compared. Where
  libseccomp's generated filter and this one could differ (the order of rules for one call with several, the
  treatment of 32-bit arguments with garbage in the high word) only this one was tested, against its own reading
  of the rules.
- The system-call tables come from musl 1.2.6's headers. A system call the profile names that musl's table lacks
  is passed over, which refuses it; none that an image is known to need was found missing (the three images run).
- That the default profile blocks nothing some other real image needs. Three images ran: alpine, node, postgres.
- The eBPF device program under a kernel older than 6.8, and the freezer's `POLLPRI` there.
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
- The `pressure` event's thresholds (10 ms of stall in 1 s) against what an engine would want to act on: it fires
  in the one scenario built to cause it, and was not tuned.
- The 127/126 wording when the failure is in `execve` itself (ENOEXEC, a missing interpreter) and not in the lookup.
- Time from `start` to output on a VM that has been idle for seconds or minutes (PLAN 4.2's wake penalty).
