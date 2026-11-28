# doze-guest: notes

The guest agent of Doze Containers. Process 1 in the VM (or a child of the engine on a Linux host), and the container
runtime: there is no runc, containerd or dockerd under it. Last updated 2026-11-29.

## What is built

| Request | What the agent does |
|---|---|
| boot (process 1) | mounts a tmpfs and moves it over `/` (so `pivot_root` works later: the kernel's `rootfs` cannot be pivoted away from), `/proc`, `/sys`, `/dev` (devtmpfs), `/dev/pts`, cgroup2, `/run`; copies itself to `/doze-guest`; makes `/` read-only; brings loopback up; finds the data disk by its virtio serial, checks its superblock and mounts it at `/data`; listens on two vsock ports (control 10240, streams 10241); greets every control connection with hello and `ready` (or `not-ready` and why). The console carries the kernel's messages and the agent's log, nothing else |
| `prepare` | finds each layer (a `/dev/...` node or a virtio serial number; on a Linux host a directory or an EROFS file), mounts it read-only as EROFS, makes the writable layer (`containers/<id>/{upper,work}` on the data disk; a tmpfs when there is no data disk or the container is `read_only`), stacks them with `fsopen("overlay")` and one `lowerdir+` per layer. Any failure undoes everything |
| `start` | writes the plan's cgroup files into a new cgroup and attaches the plan's device rules to it as an eBPF program; `clone3` with `CLONE_INTO_CGROUP` and new mount, pid, ipc, uts, net and cgroup namespaces; the child executes the agent's binary again (`--child`) and walks `steps::steps`: private tree, take the bind sources, loopback, names, oom score, `pivot_root`, every mount of the plan by descriptor, device nodes and links, terminal, working directory, sysctls, masks, read-only paths, read-only root; then user, rlimits, no_new_privs, the five capability sets, Docker's default seccomp filter, chdir, `execve` |
| `exec` | the same child, joining the namespaces of the container's first process (`setns`, then a fork so the pid namespace applies) in the container's cgroup |
| `signal` | `kill` of the first process, or of every process in the cgroup (`cgroup.kill` for SIGKILL, `cgroup.procs` otherwise) |
| `freeze`, `thaw` | `cgroup.freeze`, then waits for `frozen` in `cgroup.events` with `poll(2)` (`POLLPRI`); no timer |
| `pressure` (unasked) | a pressure-stall trigger on `/proc/pressure/memory` per level (`some`, `full`), waited on with `poll(2)`; in the VM only |
| `list` | every container held, its state and last exit, each process's ticket, pid, bytes of output held and bytes thrown away |
| `volume-create`, `-remove`, `-prune`, `-list` | directories on the data disk; see "The data disk and volumes" |
| `uplink`, `network-*`, `dns-replace`, `firewall`, `dial` | see "Networking" |
| `stats` | `memory.current`, `usage_usec` of `cpu.stat`, `pids.current` |
| `resize`, `set-clock`, `shutdown`, `release` | `TIOCSWINSZ`; `clock_settime`; kill everything, wait for the cgroups to empty, unmount every container's root and then the data disk (so it is marked clean), power off; unmount and remove exactly what `prepare` made |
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

1. **The control channel is vsock** (see "The transport"). The console (`hvc0`) carries the kernel's messages and
   the agent's log and is never read. The console framing of before (`mux.rs`) is deleted.
2. **`prepare` with `read_only: true` is not lower-only.** node:22-slim has no `/etc/hosts`, and a mount point cannot
   be made on a root that was never writable. The root gets a 1 MiB tmpfs upper for mount points (also when there is a data disk), and the child makes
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

- **Networking**: see "Networking". Not built there: published UDP by `dial`; ports published on a loopback
  address or reached at 127.0.0.1 from inside the VM; a port published across address families; SCTP;
  per-port filtering against a container using a neighbour's address on its own network (ARP spoofing), as
  under Docker's bridge; a lease kept across boots (INIT-REBOOT), which would not help while the host's first
  answer is the slow part.
- **Custom seccomp profiles.** The default profile (Moby's) or none; `doze-runspec` already refuses a custom one.
- **x86-64.** The seccomp compiler makes and tests an x86-64 filter, and nothing else of the agent has run there.
- **Host devices** are refused with `unsupported` and the name.
- **Volume labels, drivers and options** are the engine's: the agent knows a volume as a name and a directory.
  An anonymous volume is named by the agent (`_anon.<container>.<index of the mount>`), filled like a named one,
  not listed, and removed at `release`. Docker's anonymous volumes have random 64-hex names and survive `rm`
  without `-v`; if the engine wants that, it creates a named volume and puts the name in the plan.
- **`rootfs_propagation`** is ignored: the root is private. A privileged container gets no extra device nodes.
- **`binfmt_misc`/Rosetta**: `architectures` is the agent's own only.
- **One engine at a time.** A second control connection waits until the first has closed.
- **Layers are mounted per container**, not shared between containers of one image (each mount of the same device
  shares the superblock, so the cost is a mount, not memory).
- **A signal to all** other than SIGKILL goes to the processes in the container's own cgroup; ones a privileged
  container moved into a child cgroup of its own making are reached by SIGKILL (`cgroup.kill`) only.
- **A full disk stops new containers.** overlayfs makes mount points and copies files up with the container's
  credentials, so the ext4 reserve (kept for `CAP_SYS_RESOURCE`) does not help it: on a disk a container has
  filled, `start` of another container that needs a mount point made fails with "no space left on device" (125).
  The agent itself still answers, lists, creates and removes volumes, and running containers keep running.
- **Disk-full in ring c.** The scenario runs in ring b (a 96 MiB ext4 loop device) only.
- Removing a cgroup still looks again after 500 µs while the kernel says busy. Freeze and thaw wait on
  `cgroup.events` with `poll(2)`. The stream bridge in `boot.swift` dials the guest's port every 2 ms until the
  agent listens (Virtualization.framework gives no event for "the guest now listens").

## The transport

Two listeners behind `link::Link`, the same code over three transports: vsock (process 1 in the VM), two Unix
sockets (`--listen DIR`, how ring b and an engine on a Linux host reach it), and standard input and output
(`--stdio --streams PATH`).

- **Control, vsock port 10240**: the NDJSON protocol as it was. The connection may close and open again. The agent
  keeps every container, greets each new connection with `ready` again, then sends the events that happened
  while nobody was there (at most 4096 are kept; past that the oldest go, and `list` still says each held container's last exit). `list`
  says what is held.
- **Streams, vsock port 10241**: one connection per process. The engine sends a hello line carrying the ticket;
  the agent answers one line (its hello, or an `err` frame with id 0 and then closes); after that the connection
  is the process's bytes. The engine's half-close is the end of standard input, and output goes on. An unknown
  ticket, one already connected, one whose process is gone and released, and a hello that is not a hello are
  each refused on that connection and disturb nothing else.

**Non-tty output: Docker's 8-byte framing on one connection, not two tickets.** `[stream, 0, 0, 0, length as
u32 big-endian]` then the bytes, stream 1 for standard output and 2 for standard error (`stdcopy.rs`). This is
byte for byte what `docker attach`, `logs` and `exec` send to a client for a container without a terminal, so
the Docker socket shim hands the hijacked connection the agent's bytes unchanged, in both directions; with two
tickets the shim would have to read two connections and write the frames itself, and would have to invent an
order between them, which one connection already has. A terminal is one raw stream. Standard input is raw in
both cases, as Docker's is.

**What is kept while nobody is connected**: per stream, the newest 1 MiB of output (`backlog::BOUND`), in whole
frames; older frames are thrown away and counted, and the count is in `list` (`dropped_bytes`) and in the
process's `exited` event. With a connection attached nothing is thrown away and nothing accumulates: the process
is held back by its pipe.

**When the control connection closes, every stream connection is closed by the agent.** Under
Virtualization.framework the guest is not told that a vsock peer has gone until a write to it is lost, so the
streams of an engine that died would otherwise look alive and swallow output.

**What the real engine needs of `boot.swift`'s part** (the harness is the model for it, about 150 lines):

1. A `VZVirtioSocketDeviceConfiguration` on the VM, and for each connection the engine wants,
   `VZVirtioSocketDevice.connect(toPort:)` on the VM's queue; the returned connection's file descriptor is an
   ordinary socket. The harness exposes ports 10240 and 10241 as Unix sockets and copies both ways; an engine
   in the same process as the VM can use the descriptor directly and needs no copy.
2. Retry the first connect until the agent listens (it does about 200 ms after `VZVirtualMachine.start`); there is no event.
3. Pass half-close through in both directions (`shutdown(SHUT_WR)` on one side when the other reads end of
   file), and close the vsock connection when the client has gone. On macOS `poll` reports a hung-up Unix peer
   only when asked for `POLLOUT`.
4. Keep the `VZVirtioSocketConnection` object alive for as long as its descriptor is used.
5. Attach the data disk with `VZDiskImageStorageDeviceAttachment(url:readOnly:false, cachingMode: .cached,
   synchronizationMode: .fsync)` and the serial `doze-data` (`VZVirtioBlockDeviceConfiguration.blockDeviceIdentifier`).
   With `.fsync` a guest `fsync` reaches the host's disk, which the power-cut tests depend on.
6. Send `set-clock` right after `ready`. The guest has no clock of its own; the agent moves it up to the data
   disk's last write time before mounting (ext4 marks a deleted inode with the time, and a deletion "at 0" is
   what `e2fsck` calls damage), but only the engine knows the real time.

## What the data disk must be

One raw image file, sparse, attached read-write with virtio serial `doze-data`, already holding an empty ext4
file system. **The agent never formats and carries no mke2fs.** It reads the superblock, and a disk that is blank,
is not ext4, or has a feature outside its lists is refused in `not-ready` (code `host`) with the reason by name
("the data disk is not formatted; ...", "has features this agent does not use: encrypt", "has 1024-byte blocks;
the agent expects 4096"); nothing is written to it.

What the tests use until `doze-ext4` exists (`guest-boot/mkdata.sh`, mke2fs 1.47.4 from Alpine, in a container):

```
mke2fs -q -t ext4 -L doze-data -b 4096 -I 256 -m 1 -J size=64 \
  -O none,has_journal,ext_attr,dir_index,filetype,extent,64bit,flex_bg,sparse_super,large_file,huge_file,dir_nlink,extra_isize,metadata_csum \
  -E lazy_itable_init=1,lazy_journal_init=1,nodiscard IMAGE
```

| Choice | Why |
|---|---|
| `-O none,...` (the list in full) | the result does not depend on anyone's `mke2fs.conf` |
| `has_journal` | **required by the agent.** A power cut is then a replay at mount (measured: the mount after a cut with postgres writing takes no visible time) and never a full check, which nothing in the guest can do |
| `extent`, `filetype` | **required by the agent.** Extents for large files and for `fallocate`/hole punching; `filetype` so `readdir` needs no `stat` (overlayfs requires it) |
| `ext_attr` | overlayfs keeps its marks in `trusted.overlay.*`; images carry `security.capability` |
| `dir_index`, `dir_nlink` | directories with tens of thousands of entries (`node_modules`), and more than 65,000 subdirectories |
| `64bit`, `flex_bg`, `sparse_super` | the usual layout; `flex_bg` keeps the metadata of 16 groups together, so a new image touches few host blocks (a 64 GiB image is 1.3 MB on the host) |
| `large_file`, `huge_file` | files over 2 GiB and over 2 TiB of blocks |
| `extra_isize` with `-I 256` | nanosecond times and times after 2038, and room in the inode for small xattrs. **The agent refuses inodes under 256 bytes** |
| `metadata_csum` | a torn or rotten metadata block is detected and not believed |
| `-b 4096` | **the agent refuses any other block size**: the guest's page size on every platform we run, and what discard granularity and overlayfs expect |
| `-m 1` | 1% reserve (655 MiB of 64 GiB). The mount gives it to `CAP_SYS_RESOURCE` only (`resuid`/`resgid` = 65533, an id nobody has), so a container that fills the disk leaves the agent room to work. 0 would also mount; the agent does not check it |
| `-J size=64` | 64 MiB journal: enough that postgres and a copy-up of 4,500 files never wait on it, small on the host because of `lazy_journal_init` (it need not be zeroed; the journal's own superblock says where it starts) |
| `lazy_itable_init=1` | inode tables are not written at format; with the mount option `noinit_itable` they never are (the sparse file reads as zeros there, which is what an unused inode table is, and `uninit` group flags plus checksums say so) |
| `nodiscard` | do not discard the device at format: the file is new and sparse already |
| `-L doze-data`, UUID | **neither is relied on.** The disk is found by virtio serial. The label is logged. A random UUID is right (it seeds the checksums; `csum_seed` is accepted too) |

Not used, and refused if present, because the guest kernel is built without them or nothing here needs them:
`encrypt`, `verity`, `casefold`, `quota`, `project`, `bigalloc`, `mmp`, `journal_dev`, `compression`, `dirdata`,
`btree_dir`, `readonly` (these are refused by name; any other unknown bit by its number). Accepted beyond the mke2fs line, should
the formatter prefer them: `resize_inode`, `dir_prealloc`, `sparse_super2`, `fast_commit`, `orphan_file` (and
`orphan_present`), `meta_bg`, `ea_inode`, `csum_seed`, `large_dir`, `inline_data`, `uninit_bg`; and
`needs_recovery`, which is what a disk after a power cut has. The exact lists are in `src/ext4sb.rs`.

Mounted with `discard,noinit_itable,resuid=65533,resgid=65533` and `MS_NOSUID|MS_NODEV` (reasons at the top of
`src/linux/datadisk.rs`). An empty file system needs nothing in it: the agent makes `containers/`, `volumes/` and
`agent/` at the root itself. A `lost+found` is neither needed nor in the way.

A formatter's output can be checked without the agent: `mkdata.sh --fsck IMAGE` (`e2fsck -fn`, on a clone of the
file, because the Docker engine's VM caches a shared file it has read), and then
`cargo run --release -p doze-guest --example vmtest -- clean-stop` with the image in place of `mkdata.sh`'s.

## The data disk and volumes

```
/data/containers/<id>/{upper,work}   a writable layer: made at prepare, removed at release; survives stop,
                                     start, an agent that restarts, and a power cut
/data/volumes/<name>/_data           a volume, as a container sees it
/data/volumes/<name>/.copying        present only while the image's content is being copied in
/data/volumes/.new.<name>            a volume being made;   /data/volumes/.del.<pid>.<n>  one being removed
/data/agent/                         the agent's own; nothing yet
```

**Crash safety.** Create is: make under `.new.`, set owner and mode, flush, one `rename`. Remove is: one `rename`
to `.del.`, then delete. Copy-up is: make and flush `.copying`, copy, flush everything, remove the marker. A
volume found with the marker at the next mount is emptied and filled again (it was empty when the copy began);
`.new.` and `.del.` leftovers are removed when the agent starts. So a power cut leaves a volume absent, or
whole, or marked, never something that looks whole and is not.

**Copy-up** follows Docker: when a volume is mounted with nothing in it and without `nocopy`, what the image has
at the mount's path is copied in, with owners, modes, times, extended attributes, hard links (as links), sparse
files (holes kept, by `SEEK_DATA`/`SEEK_HOLE`), symlinks and special files; the volume's own directory takes the
image directory's owner and mode, also when that directory is empty; a volume with anything in it is never
touched; a read-only mount is still filled. One thing was found only by comparing: Docker copies from under its
"init layer", so a volume at `/etc` gets empty 0755 `hosts`, `hostname` and `resolv.conf` and `mtab` as a link to
`/proc/mounts`, not the image's files. The agent does the same (`volume.rs`, `INIT_LAYER`).

**Subpaths** are opened inside the volume with `openat2(RESOLVE_IN_ROOT)`: a symlink in the volume that points to
`/` or `../..` resolves inside the volume. **Names** are checked in the agent against Docker's
`[a-zA-Z0-9][a-zA-Z0-9_.-]*` (and a length of 255), whatever the engine checked.

**`volume-list`** answers the disk's size and free space from one `statvfs`. With `sizes: true` each volume's
size is the allocated blocks of everything in it, by walking it with `lstat` (hard links counted once), stopping
after 200,000 entries, in which case `complete` is false and the number is a lower bound. Cost, from the cold
`stat` measurement below (50,000 files in 0.11 to 0.15 s): about 0.5 s for a volume at the cap, with the tree
not in memory; so a volume of a million files costs the same 0.5 s and is reported as incomplete. Without
`sizes` the answer costs one `readdir`. The walk of a million files to the end was not run.

## Networking

Everything is decided on the host by `doze_runspec::net` and arrives as data: addresses, Ethernet addresses,
interface names and their order, routes, `/etc/hosts` and `resolv.conf`, what each container's DNS server
answers, what may talk to what, which ports are published. The agent makes it so and decides nothing.

**The VM's own interface.** A thread started at the first moment of the boot finds the virtio-net device,
brings it up and runs a DHCP client of the agent's own (`dhcp.rs`, pure; `linux/uplink.rs`): DISCOVER, OFFER,
REQUEST, ACK over a UDP socket bound to the device (`SO_BINDTODEVICE`), asking for broadcast replies, which an
interface with no address accepts; no packet socket is needed. The address, the default route and the MTU are
set by route-netlink. The lease is renewed at T1 by a unicast REQUEST; a NAK or an expiry starts again. The
resolvers of the lease are where containers' questions go when a plan names none. `ready` does not wait for
any of this; `uplink` says what is known.

Under Virtualization.framework's NAT device the VM gets an address in 192.168.64.0/24 from the Mac (router
and resolver 192.168.64.1, lease one hour). **The Mac reaches the VM's address and the VM reaches the Mac
and the internet.** The first OFFER is slow and it is the host's doing: it came 120 to 490 ms after the
first DISCOVER over a dozen boots (the ACK after the REQUEST took about 1 ms every time), and sending the
DISCOVER more often did not bring it sooner. So the lease is known about 280 to 310 ms after the VM starts,
on a thread that holds nothing up.

**Networks and interfaces.** `network-create` makes a bridge with the name, addresses and MTU given, and a
fixed random Ethernet address (left alone, a bridge takes the lowest address among its ports and every
container's memory of its gateway would go stale as containers come and go). An internal network's bridge
has its address too, so that the VM reaches its containers; they get no route through it and the firewall
drops what they send to it. A container's interface is one end of a veth pair, created by one request
directly inside the container's network namespace under its final name, with its Ethernet address and MTU
(it never exists in the VM's namespace); the other end, `vd<n>`, is a port of the bridge. Addresses, routes,
loopback and the plan's settings are set by a thread that joins the namespace for that and ends
(`linux/net/mod.rs`, `inside`). All of it happens between `clone3` and the program: the child waits for its
configuration, which it is sent only after its network is whole. `host` clones without a new network
namespace; `container:X` clones without one and joins X's as its first act; `none` gets loopback.
`network-connect` and `network-disconnect` do the same on a running container and replace its default
routes and its `/etc/hosts` (a file of the agent's, bound in: written in place). A network with
inter-container traffic off has every port isolated (`IFLA_BRPORT_ISOLATED`): its containers reach the
bridge and nothing else on it. Everything is route-netlink built in `netlink/` and decoded again in its
tests; no program is run.

**Names.** Each container on a user-defined network has a DNS server at 127.0.0.11:53, UDP and TCP. The two
sockets are opened inside the container's namespace by a thread that joins it for that, and served by
threads of the agent; no process runs in the container and nothing is redirected. (Docker listens on a
random port there and adds NAT rules inside the container to move port 53 to it; as root on port 53 itself
no rules are needed, and the container cannot take the port, which is taken.) The answers are
`doze_runspec::net::answer`. A question it does not answer goes to the view's resolvers, or the lease's
when it names none, each tried for 4 s (Moby's `extIOTimeout`), then SERVFAIL. Each forward has its own
socket in the AGENT's namespace, connected to the resolver (the kernel takes replies from that address and
port only), with a source port the kernel picks at random and a query id picked at random here; the reply is
matched on that id and returned under the client's own. At most 100 forwards are open per container and 16
TCP clients; past that the answer is SERVFAIL at once (UDP) or the connection is closed (TCP). A packet
marked as a response is dropped without a reply. `dns-replace` swaps a container's view between two
questions; a forward on its way finishes as it was asked.

**The firewall** is nftables, built by hand as netlink batches (`nft/`): no `nft`, no iptables. One `inet`
table `doze` with six chains: `guard` (raw prerouting: a packet from a bridge whose source is not that
network's subnet is dropped, and so is one claiming a network's subnet from anywhere else), `dnat_in` and
`dnat_out` (published ports, one rule each), `input` (established; nothing from an internal network;
nothing new from the uplink but ICMP and the DHCP client's broadcasts), `forward` (policy drop; established;
nothing in or out of an internal network; connections a published port rewrote; a bridge to the uplink),
`masq_out` (masquerade leaving by the uplink for networks that have it on, and the hairpin case).
`firewall` carries the whole `Policy`; the rules are generated from it as descriptions
(`nft::ruleset`), which a pure evaluator walks as netfilter would and which is tested against
`doze_runspec::net::allowed` packet by packet; the descriptions become one batch that keeps the table and
chains, flushes them and fills them again, and the kernel commits it as one generation: there is no moment
without rules. One replacement takes about 20 ms on this kernel (the commit waits for the kernel to let go of
the old rules), so an engine should send `firewall` only when the policy has changed: a container without
published ports coming or going does not change it.

**Published ports, two ways.** (a) In the guest: DNAT at the VM's address and at every bridge's gateway
address, TCP and UDP, reached from the Mac, from other containers (other networks included) and from the
publishing container itself. (b) `dial`: the agent connects to the container's address and port from its own
namespace and hands the connection to the engine as a stream under a ticket; the engine can then serve the
Mac's `localhost:PORT` with no address of the guest being reachable. The connection is copied both ways with
nothing held (TCP's flow control end to end), half-close is passed on in both directions, and all dialled
connections are closed when the control connection closes. A connection waits 30 s for the engine to come
for it. **UDP by this road is not built.** It would need: a `dial` variant that makes a UDP socket connected
to the container's port, a framing on the stream for datagram boundaries (two bytes of length before each),
and on the engine side a table from the Mac-side sender to its stream, with an idle timeout, since UDP has
no end.

**What the engine must do** (the tests' engine, `client::engine::Networks`, is the model): create the
default bridge like any other network; send `firewall` when the policy changes; after any change of names
send `dns-replace` to every running container that has a DNS server; connect networks one at a time when it
wants a fixed interface order; pass the VM's lease (`uplink`) into its own state as the host's address,
routes and resolvers.

## Every unsafe block

All 22 are in `src/sys/` (18 in `mod.rs`, 4 in `filters.rs`), in 16 functions. `unsafe_code` is `deny` for the
crate; each function allows it locally, and clippy's `undocumented_unsafe_blocks` and `multiple_unsafe_ops_per_block`
are `deny`. Three came with the transport (two in `vsock_bind`, one in `default_sigpipe`) and one with networking (`bind_to_device`).

| Function | Unsafe operation | Why it is sound |
|---|---|---|
| `become_program` (child of `spawn`) | `dup2` | two integers, no memory; the source is open (borrowed by the caller) and every target is numbered below every source, checked in `spawn`, so no source is overwritten |
| | `_exit` (twice) | ends the process only; runs no destructors, takes no locks |
| | `execve` | NUL-terminated `exe`; `argv` and `envp` are null-terminated arrays of pointers to NUL-terminated strings that live in the caller's frame, which this copy of the address space keeps until the call replaces it |
| `spawn` | `syscall(SYS_clone3)` | reads `size_of::<CloneArgs>()` bytes of a live `#[repr(C)]` struct laid out as `struct clone_args`; no `CLONE_VM`, no stack, no pointer fields set, so the child is a copy as after `fork` |
| `exec` | `execve` | as above, with strings borrowed for the call |
| `fork` | `fork` | called only by the `--child` program and the init, which have one thread |
| `take_fd` | `OwnedFd::from_raw_fd` | called once each for descriptors 3, 4 and 5 at the start of `--child`, where `spawn`'s `dup2` put them and nothing else owns them |
| `kill` | `kill` | two integers; a pid of 0 or less (a process group) is refused before the call |
| `every_signal` | `sigfillset`, `assume_init` | writes a whole `sigset_t` through a pointer to room for one; then it is initialised |
| `block_signals` | `sigprocmask` | reads one initialised `sigset_t`; the old-set pointer is null |
| `wait_signal` | `sigwaitinfo` | reads one initialised `sigset_t`; the info pointer is null |
| `mount_setattr` | `syscall(SYS_mount_setattr)` | empty NUL-terminated path with `AT_EMPTY_PATH`; reads `size_of::<MountAttr>()` bytes of a live `#[repr(C)]` struct laid out as `struct mount_attr` |
| `vsock_bind` | `mem::zeroed::<sockaddr_vm>()` | an all-zero `sockaddr_vm` is a valid value of the type (integers and padding only) |
| | `bind` | reads exactly `size_of::<sockaddr_vm>()` bytes from a pointer to that live, initialised struct; the socket is borrowed for the call. |
| `default_sigpipe` | `signal(SIGPIPE, SIG_DFL)` | installs no handler and passes no pointer; called in the single-threaded child just before `execve`, so a container's program does not inherit the agent's ignored SIGPIPE |
| `bind_to_device` | `setsockopt(SO_BINDTODEVICE)` | reads exactly the interface name's bytes from the caller's string, borrowed for the call; the socket is borrowed for the call. It is what lets the DHCP client use a UDP socket on an interface with no address (and so need no packet socket and no `sockaddr_ll`) |
| `bpf_load_device_program` | `syscall(SYS_bpf, BPF_PROG_LOAD)` | reads `size_of::<ProgLoad>()` bytes of a live `#[repr(C)]` struct laid out as the start of `union bpf_attr`; its two pointers are to the caller's slices, borrowed for the call |
| | `OwnedFd::from_raw_fd` | the descriptor the kernel just returned, which nothing else owns |
| `bpf_attach_device_program` | `syscall(SYS_bpf, BPF_PROG_ATTACH)` | reads `size_of::<ProgAttach>()` bytes of a live `#[repr(C)]` struct holding two borrowed descriptors and numbers; no pointers |
| `seccomp_filter` | `syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER)` | reads one `struct sock_fprog` and then `len` 8-byte instructions from its pointer, which is the caller's slice, borrowed for the call |

The programs those last three hand the kernel are written by safe, pure code (`devfilter.rs`, `seccomp/cbpf.rs`)
and are checked twice before a container meets them: by this crate's interpreters in the unit tests, and by the
kernel (the eBPF verifier at load, the seccomp checker at install), which refuses a program that jumps out of
itself or reads outside its record.

Everything else that touches the kernel is `rustix`'s safe API: the new mount API, `pivot_root`, `setns`, `openat2`,
capabilities and the other `prctl`s, ids, rlimits, the pty, `sendmsg`, netlink, `poll`, `clock_settime`, `reboot`,
`statvfs`, the xattr calls, `lseek` with `SEEK_DATA`/`SEEK_HOLE`, `accept` and `shutdown` on the vsock and Unix sockets, every netlink socket (route and netfilter), `setns` for
the threads that work inside a container's network namespace, `getrandom`. The DNS server and the dialled
connections use the standard library's sockets.

## What was tested, in which ring

| Ring | What | Count | Command |
|---|---|---|---|
| a. Pure, on macOS | the protocol's rules over a fake runtime (now with `list`, the volume requests, a volume in use not removable, exits kept for an engine that is away) and a 400-case property test; the child's step order; mount options; cgroup files; the failure pipe; capability masks; the probe; netlink; ids and volume names; **Docker's stream framing** (encode, decode across any split); **the backlog** (bound, whole frames, counts, put back); **the outbox**; **the ext4 superblock check** (a real superblock's bytes; blank, not ext4, each refused feature by name, block and inode size); the client against a scripted agent on Unix sockets; the device program and the seccomp compiler as before; **networking**: the DHCP packets built and read back, a server's packets parsed, 2 fuzz properties; every route-netlink request decoded by readers written apart from the builders (11); the agent's network rules (4); **the firewall**: rule descriptions walked by a pure evaluator and compared with `doze_runspec::net::allowed` on 22,038 packets over 4 policies (0 differ, 666 left out by `nft::LEFT`), and the netlink batch decoded by an independent reader (8) | 104 tests | `cargo test -p doze-guest` |
| | `doze-containers-proto` with the golden lines for `list`, `listed`, `dropped_bytes`, the four volume requests and their answers, and (`tests/wire_net.rs`) the nine network requests and their answers | 12 + 5 tests | `cargo test -p doze-containers-proto` |
| b. Linux 6.8, root, privileged container on Colima, data on an ext4 loop device made with the line above | the 76 again on Linux, then 38 tests against a real `doze-guest --listen DIR --data DIR` over Unix sockets: the 23 of before (all that ran on `--stdio`), plus 8 of the transport (stdin half-close; engine away and back with one container running, one exited meanwhile and one idle; the 1 MiB bound and the count; ticket twice, unknown, after release, garbage hello; 50 streams of 1 MiB each way; 1 GiB of output; 200 open/close cycles with the agent's descriptors counted before and after) and 7 of volumes (copy-up of a tree with hard links, a sparse file, xattrs, odd owners and modes, symlinks, a fifo; never again once non-empty; `nocopy`; read-only; shared between two containers; remove while mounted refused; subpath through an escaping symlink; names; the writable layer across stop and start and a killed agent; 100 create/mount/remove cycles leaving nothing; a 96 MiB disk filled: the container gets ENOSPC, the agent answers and names it, the others run) | 104 + 40 tests | `spikes/e0-containers/guest-boot/test-linux.sh` |
| | **the firewall against real packets** (`firewall`): a namespace as the VM, one as the outside, 9 containers on 5 bridges (two plain, one with IPv6, internal, masquerade off, inter-container off); 982 paths (ICMP, TCP, UDP; published ports by every road; the hairpin) decided as `allowed` says, before and after 200 replacements of the rules under traffic (no allowed connection failed, no forbidden packet arrived) | 1 of the 40 | `test-linux.sh firewall` |
| | **the recorded Docker scenarios through the real agent** (`the_recorded_network`): all 102 of `doze-runspec/tests/oracle/net-golden` replayed (80 with containers looked into, none skipped), the agent in a namespace of its own with an uplink: 12,402 fields compared from inside the containers (interfaces and their order, addresses, Ethernet addresses, MTU, routes, `/etc/hosts`, `resolv.conf`, settings), among them 3,408 lookups against the real server at 127.0.0.11 (the shuffled shared alias, PTR, the empty AAAA, NXDOMAIN against passed-on) and 1,172 recorded reachability verdicts with real pings and TCP connections, plus 341 UDP paths against `allowed`; after every scenario no interface is left and the agent's descriptors are as before. **LEFT: 20 differences**: 18 verdicts for a published port reached at 127.0.0.1 from the engine host itself (Docker's userland proxy; `nft::LEFT`), and 2 in `subnet-overlaps-host-route` (the same two the pure oracle test leaves) | 1 of the 40 | `test-linux.sh "the_recorded_network --nocapture"` |
| c. Our kernel 6.18.58 under Virtualization.framework, the agent as `/init`, over vsock | **networking** (`-- net`): the VM's lease, the Mac reaching it and it reaching the Mac and the internet; a network, addresses, Ethernet address, MTU, routes, settings; names (name, alias, name.network, reverse, a container started later and one stopped, a name outside passed on), a page fetched by name through an nc server; `connect` and `disconnect` of a running container; `dial` (half-close, a closed port, a ticket in use, 200 connections to node); ten reachability paths over two networks and an internal one; alpine fetching example.com by name (skipped without internet); a published port from the Mac at the VM's address, from containers by three roads, the hairpin, and by `dial`; two postgres:16 containers, one asking the other by name with psql; 10,000 DNS questions; forged answers and spoofed sources; a default container's four refused changes; 200 containers and 50 networks leaving no interface, socket or route | 60 checks | `-- net` |
| c. Our kernel 6.18.58 under Virtualization.framework, the agent as `/init`, over vsock, with a 64 GiB data disk | everything that passed on the console: the 38 lifecycle checks on three real images, the boundary table (58), and now the transport's 21 (as ring b's, on vsock, plus reconnect) and the data disk left clean after it all | 117 checks | `guest-boot/build-kernel.sh && guest-boot/build.sh && cargo run --release -p doze-guest --example vmtest -- all` |
| | the transport alone; the boundary alone; memory pressure in a 256 MB guest | 23; 62; 3 | `-- transport`, `-- boundary`, `-- pressure` |
| | **volumes**: postgres:16 on a named volume (initdb, table, row, stop, release, a NEW container finds the row); listing with sizes and users; remove while mounted refused; **copy-up compared entry by entry with what Docker 29.5.2 recorded** for postgres `/var/lib/postgresql/data` (1 entry), node:22-slim `/usr/local/lib/node_modules` (4,542) and alpine `/etc` (131): path, type, mode, owner, size, link count, times, link targets, content hashes; not filled twice; shared; read-only; subpath escape; name escape; the writable layer across stop/start; **discard measured on the host**; **the VM's process killed** with 1,100 rows committed, a transaction open and a file being written, then a new VM: journal replayed, every committed row there, the open one not, layers and volumes there; then `e2fsck -fn` on the host: clean | 21 checks | `-- volumes` |
| | **power cuts at random moments** (40 to 940 ms in) while volumes are created and filled back to back, five times on one disk; on each next boot every volume present is mounted again and compared with Docker's manifest; then `e2fsck -fn` | 8 to 12 checks (as many as volumes survived) | `-- cuts` |
| | a clean stop with one container running and one prepared, `e2fsck -fn`, and the data there on the next boot | 2 assertions | `-- clean-stop` |

`mkdata.sh` keeps one local image on the Docker engine, `doze-guest-e2fsprogs:local` (Alpine with e2fsprogs), so
that making and checking a disk needs no network.

Lints: `cargo clippy --all-targets` is clean for `doze-guest` and `doze-containers-proto` on macOS and for
`doze-guest` with `--target aarch64-unknown-linux-musl`. The test crate `tests/linux` and the example allow
`too_many_lines` and `cognitive_complexity` (each test is one scripted session), and six scripted tests allow
`too_many_lines`, each with a WHY. `examples/vmtest/volumes.rs` (458 lines) is over the 400-line guide.

## Measurements

Apple silicon, macOS 27, 2 vCPUs, 1024 MB, `--release`. **The machine was shared with other builds throughout
(load average 7 to 12), so these are upper bounds, and they are noisier than the last set** (taken at load 5 to 8).

Over vsock, `-- bench`, 10 runs each:

| | median | worst |
|---|---|---|
| `VZVirtualMachine.start` to `ready`, 1 layer disk, no data disk | 190.7 ms | 256.5 ms |
| the same, 19 layer disks | 350.9 ms | 470.9 ms |
| the same, 1 layer disk **and the data disk** (a later boot; `-- disk-bench`) | 203.5 ms | 279.4 ms |
| 19 layer disks and the data disk, single runs in `-- volumes` | 290 to 330 ms | |
| `start` sent to first output byte, alpine `echo hi`, device rules and seccomp (the default) | 7.2 ms | 10.9 ms |
| the same, device rules only | 5.7 ms | 8.0 ms |
| the same, no filters (privileged) | 4.1 ms | 6.1 ms |
| prepare + start + exit + release, alpine, default | 8.8 ms | 12.7 ms |
| `start` to first output, node `console.log(1)`, default | 92.1 ms | 129.5 ms |
| the same, no filters | 85.5 ms | 105.3 ms |

On the console, on a quieter machine, the same were 149 ms (`ready`), 3.6 ms (alpine) and 52 ms (node). First
output now includes opening the stream connection (connect on the host, the bridge's connect into the guest, the
hello and its answer) after `start` is answered; how much of the difference is that and how much the load was
not separated. Mounting the data disk adds about 13 ms to the boot; a mount after a power cut (journal replay)
was not distinguishable from one without.

Streams:

| | |
|---|---|
| 1 GiB of standard output, VM, vsock, through the harness's bridge | 376 MB/s on the quietest run; 184 to 292 MB/s under load |
| the same in ring b, over a Unix socket (Colima's VM) | 201 MB/s |
| the agent's memory across it | ring b: resident 3,100 kB before, 3,140 kB after. VM: `AnonPages` of the whole guest 384 kB before, 352 kB after |
| the guest's `MemAvailable` across it | 30 to 66 MB lower right after, back within 5 to 12 s: the kernel holds a closed vsock connection's buffers until the close is acknowledged or its 8 s timer runs out. It is in no `meminfo` category and is not the agent's |
| 50 `exec` streams at once, 1 MiB in and 1 MiB back each, compared byte for byte | 0.3 s in the VM |
| 200 stream connections opened and closed | no descriptor more in the agent after than before (ring b counts `/proc/<agent>/fd`) |

The data disk (`-- disk-bench`, 2048 MB guest, a 64 GiB image on the Mac's internal disk, attachment `.cached`
with `.fsync`; times from `/proc/uptime` in the guest, 10 ms steps; three runs each, in the order run):

| | a volume | the writable layer (overlayfs over the same ext4) |
|---|---|---|
| write 1 GiB, `dd bs=1M conv=fsync` | 747, 957, 1014 MB/s | 939, 1205, 1422 MB/s |
| read it back after `drop_caches` | 2008, 2381, 4876 MB/s | 10240, 8533, 9309 MB/s |
| create 50,000 empty files and `sync` | 0.36, 0.33, 0.26 s | 0.41, 0.39, 0.46 s |
| `find -size` over them (an `lstat` each) after `drop_caches` | 0.11, 0.11, 0.11 s | 0.15, 0.14, 0.14 s |
| remove them and `sync` | 0.20, 0.21, 0.20 s | 0.24, 0.23, 0.25 s |

The read figures are too fast and too uneven to be the disk: `drop_caches` empties the guest's cache, not the
host's, and the file had just been written. Read them as "a cold guest reading a file the host has in memory".
The 1 GiB reads took 0.1 to 0.5 s against a 10 ms clock, so the fastest are also coarse.

Discard, measured with `du -k` on the Mac: the 64 GiB image is **1,296 kB** when made; 68,488 kB after the
volume tests; **1,117,352 kB** with a 1 GiB file written and synced in a volume; **68,908 kB** half a second
after the file was deleted (no `fstrim`: the `discard` mount option does it).

Copy-up: node:22-slim's `/usr/local/lib/node_modules` (4,542 entries) in 273 to 287 ms; alpine's `/etc` (131) in
18 ms.

Networking (`-- net-bench`, 10 runs each unless said; load average 9 to 11; two runs of the whole set, both
shown):

| | median | worst |
|---|---|---|
| VM start to `ready`, with the network device attached (1 layer disk) | 146 ms, 153 ms | 152 ms, 223 ms |
| VM start to the lease being known to the engine | 283 ms, 185 ms | 704 ms, 252 ms |
| the agent's first DISCOVER to the address being set | 133 ms, 28 ms | 513 ms, 73 ms |
| `start` to first output, alpine `echo hi`, no network plan | 1.4 ms, 1.3 ms | 1.9 ms, 2.0 ms |
| the same on one network (veth pair, address, route, announcement, DNS sockets and threads) | 2.0 ms, 1.5 ms | 3.8 ms, 1.9 ms |
| `start` to the first DNS answer printed (`nslookup peer` as the command) | 1.9 ms, 1.7 ms | 2.6 ms, 2.0 ms |

So a network costs a start about 0.3 to 0.5 ms, and the first name is answered within the same 2 ms. The
device adds nothing measurable to `ready`: DHCP is on its own thread. How long the lease takes is the host's
answer to the first DISCOVER, which varied from 2 ms to half a second between boots (see "Networking").
These starts are faster than the last set's (7 ms) because the machine was less contended at that moment and
the timer here starts after `prepare`; they compare with each other, not with that table. The first set was
taken before the address announcement was added (a wait of well under a millisecond for the link). Not in
these numbers: what the engine does before `start` when names or the policy change (`dns-replace` to each
running container, and `firewall`, about 20 ms, only when a network or a published port changed).

| | |
|---|---|
| ping, 200 at 10 ms, container to container | 0.030 ms average (0.008 to 0.28) |
| container to its gateway (the VM) | 0.037 ms average |
| container to the Mac | 0.21 ms average |
| TCP, 4 GiB of zeros (`dd` into `nc`, to `nc`), container to container, 3 runs | 1773, 1721, 1546 MiB/s |
| the same, container to the VM's own namespace | 1370, 1468, 1422 MiB/s |
| `dial` + stream connection + `GET` + answer + close, node's http server, 1,000 one after another | 0.50 ms median, 1,300 to 1,700 a second on one engine thread; worst 122 ms (one in a thousand) |
| 1 GiB from a container over a dialled connection (container, agent, vsock, the harness's bridge, a Unix socket), 3 runs | 812, 937, 852 MB/s |
| postgres over a dialled connection: dial, start-up message, ready for a query (n=50) | 1.3 to 1.8 ms median, 4.7 ms worst |
| one `select 1` on it (mean of 200 per connection) | 0.07 to 0.10 ms |
| 10,000 DNS questions, 100 at a time from node, one in ten passed on to the Mac's resolver | 113 to 203 ms in all; 9,000 right, 1,000 passed on and answered, none wrong or failed |
| the guest's `AnonPages` across them (every process's memory, the agent's included) | 432 kB before, 444 kB after |
| 200 containers started and released on a network, one after another | 9 ms each |
| a network made and removed (bridge, and the firewall replaced twice) | 45 ms each |

The latency a dialled connection adds per new connection is about 0.3 to 0.5 ms: the `dial` request and its
answer, the stream connection through the harness's bridge, the hello and its answer.

Sizes: the binary is **1,243,728 bytes** (static, `aarch64-unknown-linux-musl`, stripped, `opt-level = "z"`;
1,042,288 before networking: DHCP, route-netlink, the nftables encoder, the DNS loop and `doze-runspec`'s
network model), the initramfs **1,244,672 bytes**, the kernel **9,418,760 bytes** (8,472,584 before). Kernel
options added for networking in `guest-boot/boundary.config`: `NET_CORE`, `VIRTIO_NET`, `VETH`, `BRIDGE`,
`PACKET`, `IPV6`, `NETFILTER`, `NETFILTER_ADVANCED`, `NETFILTER_NETLINK`, `NF_CONNTRACK`, `NF_NAT`, `NF_TABLES`,
`NF_TABLES_INET`, `NF_TABLES_IPV4`, `NF_TABLES_IPV6`, `NFT_CT`, `NFT_NAT`, `NFT_MASQ`, and `NFT_REJECT`,
`NFT_REJECT_INET`, `NFT_FIB`, `NFT_FIB_INET`, `NFT_FIB_IPV4`, `NFT_FIB_IPV6`, which the rules do not use and
which can come out. `PACKET` is not used by the agent either (containers with `CAP_NET_RAW` may use it, as
under Docker). There is no `BRIDGE_NETFILTER`, on purpose: switched frames must not pass the IP rules. Before
that, for the transport and the data disk: `VSOCKETS`, `VIRTIO_VSOCKETS`, `EXT4_FS`, `EXT4_FS_POSIX_ACL`,
`EXT4_FS_SECURITY`.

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
- **The control channel** is two vsock listeners in the guest. A default container cannot make an `AF_VSOCK`
  socket at all: Moby's profile allows `socket` for every family but that one (unit-tested through the compiled
  filter; no probe in the VM, because no image at hand has a program that tries). Behind that, the guest kernel
  has no vsock loopback (`CONFIG_VSOCKETS_LOOPBACK` is off), so a connection from inside the guest to the
  agent's ports has no route; the agent's ports are taken, so a container cannot listen in its place. The
  console is no longer a channel: nothing reads it, and the device rules refuse it as before.
- **Volume names and subpaths.** A name is checked in the agent against Docker's pattern before it becomes a
  path; a subpath is resolved inside the volume by the kernel (`RESOLVE_IN_ROOT`). Both tested in rings b and c.
- **The data disk is mounted `nosuid,nodev`** in the agent's view, and a container reaches it only through its
  own overlay or a bind of one `_data` directory. The disk's own node is refused by the device rules.
- **Names from the engine** are checked by shape before they become paths. Tested, pure and on Linux.
- **The stream channel.** A ticket is a name the engine chose for a process it started; the stream port accepts
  only tickets of processes that are held, one connection each, and a hello of at most 1024 bytes within 10 s.
  A container that floods its output blocks on its own pipe; with nobody connected the agent keeps 1 MiB of it.
- **A container's network is not its own to change.** A default container has `CAP_NET_RAW` and not
  `CAP_NET_ADMIN`, as under Docker: it cannot add an address or a route, take its interface down, make an
  interface or load firewall rules (four of these tried in ring c: all "Operation not permitted"; nftables needs
  the same capability and no image at hand has a program to try it). With `--cap-add NET_ADMIN` it can change
  its own namespace only: the bridges and the rules are in the VM's.
- **What `CAP_NET_RAW` gives**, here as under Docker's bridge: raw and packet sockets, so ping, and frames with
  any source. A source address outside the container's own network's subnets is dropped where it enters the
  VM (the `guard` chain; tried with a privileged container that gave itself another network's address and the
  resolver's: nothing crossed and nothing reached a socket of the VM). A source address of a NEIGHBOUR on the
  same network, and forged ARP, are not stopped: Docker does not stop them either. Stopping them needs a filter
  per bridge port, which is not built.
- **Names cannot be forged from inside.** A container's DNS server listens only in that container's own
  namespace, so nothing a container sends reaches another container's server. Answers from outside are
  accepted only on a socket in the agent's namespace that is connected to the resolver asked, under a random
  id and from a random port; a container cannot address that socket as the resolver (the guard drops the
  claim) and cannot see the id. Tried: 20,000 forged answers sent at 127.0.0.11 changed nobody's answers, the
  sender's included; a response-marked packet gets no reply. A container can exhaust its OWN server's 100
  forwards (it then gets SERVFAIL); each container has its own.
- **Published ports are the only way in from outside the VM**: the input and forward chains drop everything
  else that arrives on the uplink but ICMP and replies. The vsock ports are not IP and are not reachable from
  the network.

**What is still open:**

- **A privileged container is not a boundary**, here as under Docker: every capability, no filter, no device
  rules, no masks. It can read and write every disk, the data disk and so every volume and writable layer among them,
  make an `AF_VSOCK` socket and talk to the host's side of it (whatever listens there), and reach the kernel. The cgroup and pid namespaces still hold it (the table).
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

- **Networking on IPv6 in the VM.** Ring b replays the recorded IPv6 scenarios (addresses, routes, lookups,
  reachability) on Colima's kernel; ring c ran IPv4 only, and the Mac's NAT gives the VM no IPv6.
- **The firewall's atomic replacement on our kernel.** The 200 replacements under traffic ran on Colima's 6.8;
  on 6.18 the rules were replaced a few hundred times in the scenarios with nothing seen wrong.
- **Which of two things stops a spoofed source in the VM**: the check passed before the firewall was in as
  well as after, so something else (not found out; reverse-path filtering is off by default) also stops that
  particular packet. The guard chain's part is shown by the evaluator against `allowed` and by ring b's
  packets, not by the VM scenario.
- **A lease that is renewed, refused or runs out.** The lease is an hour; no test waited. The renewal code
  ran in no ring. A VM that sleeps past its lease, or whose host network changes under it, was not tried.
- **Upstream resolvers that fail**: the 4 s per resolver, the second resolver, SERVFAIL after the last; DNS
  over TCP to the embedded server (the code is there; busybox's nslookup does not use it), truncated answers.
- **A one-off stall**: in one benchmark run the third 1 GiB transfer over a dialled connection fell to
  1 MB/s and the control connection then broke; the guest's log was not being kept. It did not happen again in
  eight further runs with the log on. Not explained.
- **More than a few dozen networks or containers at once**; the 100-forward and 16-client bounds under a real
  load; `dial` with thousands of connections open at once (each is two threads in the agent).
- **`host` and `container:X` together with published ports**, and a container whose `container:X` target is
  restarted under it.
- **Network changes while the engine is away**: the agent keeps networks and endpoints across a reconnect and
  `network-list` says what it holds, but no test reconciled an engine's state from it.

- **vsock's close under Virtualization.framework.** What was seen: the guest is not told a peer has gone until
  a write is lost, and a closed connection's buffers stay for seconds. The agent works around the first; whether
  either is the framework, the harness's bridge or the guest kernel was not found out.
- **The engine using the vsock descriptor directly**, without the harness's Unix-socket bridge.
- **Discard and `fsync` on another macOS version, on an external or network disk, or on a non-APFS volume.**
- **A power cut of the Mac itself.** The VM's process was killed; the host's own cache survived that.
- **`doze-ext4`'s output.** Every disk here was made by mke2fs 1.47.4. The accepted features beyond its line
  (`fast_commit`, `orphan_file`, `inline_data`, `ea_inode`, `large_dir`, `meta_bg`, ...) were never mounted.
- **A data disk grown or shrunk**, one from a newer agent, a second data disk, and a disk with errors recorded
  in its superblock (the kernel's `errors=` behaviour is the default, continue).
- **Volume sizes on a volume past the cap**, and the walk's cost on a million files (estimated above, not run).
- **Copy-up against Docker for other images.** Three paths in three images matched; ACLs and `security.selinux`
  attributes, file capabilities, and a mount point that is a symlink in the image were not among them.
- **More than 50 streams, more than one engine, and an engine that never reads** (the process is held back by
  its pipe; nothing bounds how long).
- The measurements on a quiet machine.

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
- More than a few containers at once, and fairness between their streams.
- `memory.swap.max` (the VM kernel has no swap; the file is passed over, as runc does), `cpuset`, `cpu.weight`.
- Ambient and inheritable capabilities (the plans never ask for them; the code path exists and has not run).
- Bind mounts of virtio-fs paths, and `rshared`/`rslave` propagation beyond one `shared` bind in ring b.
- `set-clock` after a real host sleep; `resize` under a real terminal client; a pty's flow control.
- The `pressure` event's thresholds (10 ms of stall in 1 s) against what an engine would want to act on: it fires
  in the one scenario built to cause it, and was not tuned.
- The 127/126 wording when the failure is in `execve` itself (ENOEXEC, a missing interpreter) and not in the lookup.
- Time from `start` to output on a VM that has been idle for seconds or minutes (PLAN 4.2's wake penalty).
