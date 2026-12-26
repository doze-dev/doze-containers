# Doze Containers: the engine's lines

Weight is a feature. `xtask/containers-asset-limits.txt` holds a line for each file of the engine's asset set, and
`cargo xtask containers-assets` fails a set with a file over its line. A line is the measured size on darwin/arm64
plus 5%; the two programs' lines also hold 10,000 B for a Developer ID signature (its certificate chain and
timestamp, which an ad-hoc signature carries none of). A line moves only with a dated entry here saying what grew
and why it is worth it.

macOS sizes move in 16 KiB pages, so one change can measure under a line and the next over it with almost no code
between them: judge growth by `size -m` (`__text`) and `cargo bloat`, not by the file size alone.

## Entries

### 2026-12-04: the lines set

Measured on darwin/arm64: `Image` 9,627,656 B, `initramfs.cpio` 1,493,504 B, `doze-vmm` 196,368 B,
`doze-containersd` 5,278,224 B; each line that plus 5% (the programs' plus 10,000 B).

### 2026-12-07: `doze-containersd` 5,552,200 → 5,847,500 B

Measured 5,559,504 B with private registries (logins, pulls and pushes through one session per request; PRs #27,
#28, #30). The engine had grown to about 5.54 MB since the line was set, with work that ships: folder mounts from
the Mac (#21, #23), the holds and waking/dozing reports (#6, #7, #14-#18), needs-you notices (#8), and the poll
before every Unix-socket read (#22); the registry work then crossed a 16 KiB page. The registry stack itself adds
about 65 KB (+1.1%, measured on aarch64 Linux) and no package: push shares the pull's HTTP agent. New line:
5,559,504 B plus 5%, plus 10,000 B.

### 2026-12-07: `doze-containers` on x86_64 Linux 7,386,000 → 7,755,800 B

Measured 7,386,480 B by CI's `weight-containers` with the same private-registry work (480 B over), for the same
reasons as the macOS line above; 77 packages against a line of 80, unchanged. New line: the measured size plus 5%.

### 2026-12-07: `doze-vmm` 216,200 → 246,200 B

Measured 224,944 B (from 197,472 B) with the VM's DNS answered by the Mac (decision 0017): a vsock listener, the
question parser and the answers it makes, and the calls into libresolv's `dns_query` (`dns.swift`,
`dnsquestion.swift`; the helper now links `libresolv`). The first container after a wake waited 2.5 s for its
first name, because the Mac's DNS proxy behind the VM's NAT answers nothing for about 2.3 s after each boot; the
helper is the one place on the Mac that lives as long as the VM and can call the system's resolver (the daemon may
exit while containers run, and the engine's Rust forbids the `unsafe` a C call needs). New line: the measured size
plus 5%, plus 10,000 B.

### 2026-12-08: `doze-containers` on x86_64 Linux 7,755,800 → 8,171,300 B

Measured 7,782,192 B by CI's `weight-containers` with track E1c's first part (doze-containers#49), 26,392 B over;
78 packages against a line of 80, unchanged. Main measured 7,721,320 B just before (the BuildKit relay, Rosetta
builds, the Mac answering the VM's DNS, Testcontainers and UDP parity had taken it to within 34 KB of the line), so
this part adds 60,872 B (+0.8%): the move to sdk-v0.6.0 (the protocol's new fields and op, with their serde code), the
fields the engine now tells (who stopped a container, its idle clock and connections, why the VM slept, the step a
failed wake reached), the warm window kept as a setting, the client named on each wake, each control op written to
the log, and the throttled events for a change of use. What clients could show only as a state word is now told;
no package is added. New line: the measured size plus 5%.

### 2026-12-08: `doze-containersd` 5,847,500 → 6,243,300 B

Measured 5,936,496 B on sdk-v0.7.0 with `.doze` names for containers (INTEGRATION-PLAN W10), against 5,821,392 B
for main just before (sdk-v0.6.0), both by `cargo xtask containers-assets` on this Mac: +115,104 B (+2.0%), over the
line by 89 KB. Of it, doze-names with only its `claim` feature is 34.8 KiB of `.text` (`cargo bloat`: the registry,
claims, routes, translated ports and the pre-wake constants; no async runtime, no TLS, no package beyond doze-names
itself); the rest is the engine's own `engine/names.rs` and `names/rule.rs` (claim at publish, release at removal,
the naming rules, the label that has a container trust the doze root) with the generic JSON and file-lock code they
instantiate, and the SDK's move from sdk-v0.6.0 to sdk-v0.7.0. What it buys: every published container is
`<name>.containers.doze`, over https through doze's front door, and a lookup starts a sleeping VM. New line: the
measured size plus 5%, plus 10,000 B.

### 2026-12-09: names for every container (the agent's line moves)

Decision 0023: every container is named, its own ports are listeners at the name, and the front door's first
connection finds the web port. Measured on darwin/arm64, a release build (unsigned): `doze-containersd`
5,936,496 → 6,053,840 B (+117,344 B; `__text` 5,365,076 B), under its line of 6,243,300 B. What it adds: the probe
(`doze_guest::webprobe`, a pure module of the agent's crate, now a macOS dependency of the daemon; the rest of that
crate is not linked), the name listeners and their routes (`names/web.rs`), the label's names by doze-names' rule.
Idle: one parked thread per name listener (128 KiB stack, no timer); the daemon already stayed while a container
ran. The Linux daemon is unchanged (names are off there; doze-guest stays a dev-dependency).

The agent gains the `listening` op (its namespace's `/proc/net/tcp*`, read on asking) and the dial port's `named`
targets: `initramfs.cpio` 1,568,256 B by CI (1,567,744 B on this Mac), 76 B over its line of 1,568,180 B. Decision
0024 (doze-containers#65, the road to `.doze` names from a container) adds about 3,600 B to the same file and lands
beside this. The line moves 1,568,180 → 1,576,000 B: both, measured, plus about 4,000 B. Idle cost: none (no thread,
no timer; the op runs when the front door asks).

### 2026-12-08: registry connections through `doze-dial` (no line moves)

The engine's registry transport now opens its connections with the SDK's `doze-dial` (a race of a host's IPv6 and
IPv4 addresses), in place of ureq's own connector and the engine's resolver that put the families in turn. ureq was
in the tree already, at the same version (3.5.2, now pinned by `doze-dial`), so the change is one package
(`doze-dial`) and its connector. Measured on darwin/arm64, release builds signed ad hoc: `doze-containersd`
5,804,864 → 5,821,296 B (+16,432 B, one 16 KiB page; `__text` +12,736 B), under its line of 5,847,500 B; idle,
the VM asleep, 7,840 KB resident and 5 threads, before and after (nothing dials while idle). A race starts a thread
for each address it tries; one that lost is left to end on its own, which on a network whose IPv6 goes nowhere
is at the 20 s connect bound: a pull holds one such sleeping thread for each new connection it opened in the last 20 s.

### 2026-12-08: `dzc`, a line of its own

`dzc` (`crates/dzc`) is doze-containers' command: a main of three lines over doze's `doze-containers-cli`, which
brings the commands (clap), the words (`doze-containers-view`), the control protocol's client and the live view
(`doze-containers-tui`: ratatui-core and crossterm). It links nothing of the engine.

Measured, release profile (fat LTO, stripped, `panic = "abort"`):

| | Bytes | Notes |
|---|---:|---|
| macOS arm64, signed ad hoc (`cargo xtask dzc`) | 1,819,088 | `__text` 1,561,472 B |
| Linux aarch64 (Lima) | 2,036,704 | 107 packages |
| Linux x86_64 (CI's `weight-containers`) | 2,327,360 | 87 packages; the line is that plus 5%: 2,443,800 B, 92 packages |

Where `__text` goes (`cargo bloat --crates`, macOS): std 436 KiB, doze-containers-cli 219 KiB, doze-containers-tui
168 KiB, clap_builder 162 KiB, doze-containers-view 113 KiB, the protocol 102 KiB, serde and serde_json 170 KiB,
crossterm 27 KiB, ratatui-core 10 KiB.

The live view inside `dzc`, against the lines of the containers build brief (the view adds at most 500 KB file,
1 MB resident and 10 ms to the first frame over the same binary's `status -w`, and uses at most 10 ms CPU per 10 s
idle). Measured on this Mac (macOS 27, arm64) against a real engine with two containers, a 120x36 pty (expect), five
runs each:

| | `dzc top` | `dzc status -w` | The view adds | Line |
|---|---:|---:|---:|---:|
| File (`__text`, cargo bloat: the TUI crate, crossterm, ratatui-core, parking_lot, signal-hook) | | | about 215 KiB | 500 KB |
| Resident after 2 s | 4,224-4,320 KiB | 3,376-3,424 KiB | about 880 KiB | 1 MB |
| First frame (spawn to the first engine word drawn) | 9-18 ms, median 12 | 10-21 ms, median 12 | 0 ms | 10 ms |
| CPU while idle | 10-20 ms in 60 s | 0-10 ms in 60 s | at most 3.4 ms per 10 s | 10 ms per 10 s |

`ps` counts CPU in 10 ms steps, hence 60 s windows. Every line holds.

### 2026-12-08: `doze-vmm` 246,200 → 292,700 B

Measured 269,200 B by CI's `macos-assets` with containers reaching the Mac's loopback (decision 0022), against
244,480 B for main on the same runner: +24,720 B, 23,000 B over the line. On this Mac (Swift 6.4.2) the same two
builds are 227,104 and 234,960 B, and `__text` grows 85,524 → 92,816 B (+7,292 B); the rest is 16 KiB pages. What
grew: a second vsock listener, the loopback dial (127.0.0.1, then `::1`), the frames both ways and their two small
parsers (`hostloop.swift`, `hostlooprequest.swift`). It lets a container reach a server on the Mac's 127.0.0.1, as
under Docker Desktop and OrbStack, and it has to live in the helper, the one process on the Mac that lives exactly as
long as the VM. CI's Xcode builds the helper about 17 KB larger than this Mac's, so the line is now set from CI's
measure. New line: 269,200 B plus 5%, plus 10,000 B.

### 2026-12-09: what a pull leaves in the daemon's memory (no line moves)

The daemon sat at about 45 MB after pulling 568 MB of images and went back to about 10 MB only when restarted.
Measured with `spikes/e0-containers/pullmem/pull-footprint.sh` (a throwaway engine, no VM; phys_footprint, what
Activity Monitor shows) on macOS 27, and attributed with `MallocStackLogging=full` and `malloc_history -allEvents` /
`-highWaterMark` on a build with symbols. The live heap after a pull was small (3.8 MB, then 0.3 MB with this
change); the footprint was pages the allocator had freed and kept. macOS 27's allocator gives them back over
minutes, and `malloc_zone_pressure_relief` gives back none of them (tried through lldb: 0 bytes), so the fix is to
not make them. Four causes, each fixed where it is made:

- **The trust store.** rustls-native-certs asks the Security framework for each root's trust settings, and the
  framework parses the whole trust-settings property list again for each of the 158 roots: about 60 MB of
  allocations, most under 1 KiB, once per daemon. A pull that fails at once (only the store read) took the daemon
  from 2.3 to 7.4 MB, still 6.1 MB five minutes later. The daemon now has a child read it
  (`doze-containersd --print-trust-roots`, `transport/roots.rs`) and keeps the certificates (170 KB): 2.3 → 3.7 MB.
  If the child cannot, the daemon reads the store itself, as before.
- **ureq's pool.** The agent lived as long as the daemon, and ureq drops an idle connection only when its pool is
  next used: every connection of the last pull (up to ten, each with 256 KiB of buffers and its TLS state) stayed
  until the next pull. The agent now lives while a registry session does. The output buffer is 32 KiB, not 128.
- **The body reader** (`StallGuard`) allocated a new buffer for every read of every layer (tens of thousands per
  pull); it now reads through six buffers of 64 KiB that the reader hands back.
- **The layer converted while it downloads** got every read of the store as its own allocation, up to 256 of them
  (16 MiB) waiting; it now gets 1 MiB pieces, at most four waiting, used again, and no `BufReader` over them.

Before (main 9a1295c) and after, phys_footprint in MB, idle 2.3 for both; two or three engines pulling at once, so the
times are not compared here:

| Pull | Peak, before → after | Right after | 1 min | 5 min | 10 min |
|---|---|---|---|---|---|
| alpine:3.20 | 9.9 → 6.1 | 13.4 → 9.7 | 13.3 → 9.6 | 9.0 → 5.1 | 9.0 → 5.1 |
| postgres:16-alpine | 22.0 → 20.5, 24.4 | 22.6 → 21.3, 24.3 | 18.6 → 17.2, 24.3 | 9.7 → 7.5, 15.3 | 9.7 → 7.5, 11.6 |
| node:22 | 41.7 → 41.7 | 20.4 → 17.7 | 17.0 → 18.0 | 13.3 → 10.4 | 13.3 → 10.4 |
| postgres:16, node:22, python:3.12-slim in turn, one engine | 42.3 → 38.2 | 22.1 → 16.5 | 17.7 → 12.8 | 22.6 → 12.8 | 22.7 → 12.2 |

postgres:16-alpine was measured twice after (the second run is the one after the comma). The allocator's timing varies
from run to run, and that second run held more at ten minutes than before the change. What does not vary is the floor: the trust store's 4 to 5 MB and the pool's 2 to 3 MB
no longer stay. node:22 pulled alone, one engine at a time, three times each: 36.6, 36.7, 36.9 s before and 36.4,
36.4, 41.1 s after (the last with a build running beside it). `doze-containersd` grows by 16,576 B (`__text`
5,372,228 → 5,390,084 B), under its line.

What is left of a pull's peak is the conversion in doze-oci (the SDK): at node:22's high-water mark about 20 MB of
the heap was file tails kept for the inodes (`erofs::build::Builder::store`, one `Vec` per file, up to a 64 MiB budget
per layer, for the streamed layer and the one in order at once) and the tree beside them, freed when each layer is
written. It goes back within about five minutes; an arena for the tails and a smaller budget are the SDK's next step.

### 2026-12-25: `initramfs.cpio` 1,613,000 → 1,620,000 B (a bound folder made again)

The agent takes a new name for a path it holds in the same device, lets go of a share that only ended containers bind,
asks the Mac again for each name of a bind's source (`linux/tree.rs`, `look_again`), and says a file bound over a folder in
words. Measured on darwin/arm64 with `cargo xtask containers-assets`: 1,610,752 B (bae8a96) → 1,612,800 B with that work
(8c38bff) → 1,613,312 B on main (bda9b95), whose agent differs only by the SDK's move to sdk-v0.21.0: 312 B over the line, so the
engine's set could not be built. Idle cost: none (no thread, no timer; the looks are made at a start). The line moves to
1,620,000 B: the measured size and a little room (6,688 B).

### 2026-12-25: pulls side by side (no line moves)

Images are pulled side by side now, at most three from one registry and six in all (`engine/images/turns.rs`). Three
images of about 160 MB each, from a local registry that sends 15 MB/s a connection
(`spikes/e0-containers/pullmem/side-by-side.ts`; three rounds each, a new engine each time):

| | Time | Peak phys_footprint | Most threads |
|---|---|---|---|
| before, one after the other | 20.1, 20.1, 20.3 s | 25.1, 24.4, 23.9 MB | 15 |
| before, asked for at once | 20.0, 20.4, 20.0 s | 23.7, 24.4, 24.9 MB | 17 |
| after, one after the other | 20.3, 20.2, 20.1 s | 27.7, 31.8, 26.6 MB | 17 |
| after, asked for at once | 6.9, 6.9, 7.0 s | 51.7, 42.6, 44.0 MB | 41 |
| a good image asked for beside a registry that never answers | 65.8 → 6.7 s | | |

Side by side, each more image adds about 10 MB to the peak while it is pulled: its connections, its body readers and its
conversion. Six at once was not measured. Nothing is kept or runs after the last pull. `doze-containerd` grows by 49,376 B (6,627,968 → 6,677,344 B, line 6,934,800 B).

### 2026-12-11: `dzc` on x86_64 Linux 2,443,800 → 2,845,300 B

Measured 2,709,824 B by CI's `weight-containers` on doze-containers#78, which moves the SDK from sdk-v0.10.0 to
sdk-v0.11.0; 87 packages against a line of 92, unchanged. `dzc` is doze's doze-containers-cli behind a main, so it carries
what the SDK's commands gained. Attributed with x86_64 builds (zig as the linker, release profile, stripped) of `dzc` on
three SDKs, and `cargo bloat --crates` on each:

| SDK | `dzc` | change | where (`.text`, `cargo bloat`) |
|---|---|---|---|
| sdk-v0.10.0 (engine main) | 2,403,904 B | | |
| doze main after #290 and #291 (c22f3eb7f) | 2,692,768 B | +288,864 B | the containers' own verbs (run, ps, logs, exec with a raw terminal, start, stop, restart, rm, pull, images, inspect): doze-containers-cli +183 KiB, std +42 KiB (the processes and terminal they drive), doze-containers-view +14 KiB |
| sdk-v0.11.0 (#293 addresses, #304 the words) | 2,735,776 B | +43,008 B | how a container is reached (doze-containers-view's `address`): view +15 KiB, cli +8 KiB, serde_json +13 KiB (the front door's registry read), doze-runspec +4 KiB (the image table) |

No package is added, and nothing is pulled in by a feature left unused. The two new lock edges (doze-containers-cli on
ratatui-crossterm, doze-containers-client on serde_json) name crates already in `dzc`'s tree: `exec`'s raw terminal and
the front door's registry read use them. The one duplicate version, `syn` 2 and 3, is proc-macro only and adds nothing to
the binary. Work that ships: `dzc` runs containers without Docker's CLI and says how each is reached. New line: the
measured size plus 5%.

### 2026-12-12: `initramfs.cpio` 1,576,000 → 1,584,000 B (the SDK moves to sdk-v0.14.0)

Measured by CI's `containers-kernel` on doze-containers#87: 1,579,008 B, a rise of 5,120 B over main's 1,573,888 B
(run 48964880047), and 3,008 B over the line. The agent's code is unchanged; it links doze's `doze-containers-proto`, and between
sdk-v0.12.0 and sdk-v0.14.0 that crate gained the Files tab's guest ops and replies (`files.rs`, `b64.rs`, doze#345) and
the view's `listening` field (doze#343): serde code for the new variants, compressed in the cpio. Not attributed further
on this Mac: building the initramfs needs Docker, and the owner's Docker is not ours to use. Any engine branch on
sdk-v0.14.0 carries the same rise. Idle cost: none (no thread, no timer; the ops run only when asked). The line moves to
1,584,000 B: the measured size and about 5,000 B.

### 2026-12-12: `initramfs.cpio` 1,584,000 → 1,592,000 B (a container's files for the Files tab)

The agent answers the Files tab's guest ops: `list-dir` and `read-file` (`doze-guest/src/linux/archive/browse.rs`),
a folder's entries and part of a file, read from the container's root through the same `Scope` as `docker cp`. The
protocol types they use came with sdk-v0.14.0 (the entry above); this is the agent's own code: the dispatch, the
folder walk (`read_dir` over a reopened descriptor, sorted and capped before anything is stat'ed) and the reads in parts.
Measured on darwin/arm64 with `cargo xtask containers-assets --only agent` at sdk-v0.14.0: 1,588,224 B, about 9,200 B
over #87's 1,579,008 B and 4,224 B over its line. The bytes of a part travel as a hand-written base64 in
doze-containers-proto; the base64 crate measured about 9,700 B more, so it was not used. Idle cost: none (no thread,
no timer; the ops run when asked). The line moves to 1,592,000 B: the measured size and about 3,800 B, and CI's
`containers-kernel` gives the measured figure.

### 2026-12-13: `initramfs.cpio` 1,592,000 → 1,608,000 B (UDP to the Mac and to `.doze` names, decision 0026)

The agent carries a container's UDP to the Mac's loopback and to the doze zone's block (reachability step 8): the UDP
socket on 127.0.0.11 and its sessions (`linux/net/hostloop_udp.rs`), the pure half (`udproad.rs`: the version 3 request,
the mark, the control messages, the ICMP port unreachable, the table of sessions), the rules that keep a datagram's
destination in the connection's mark (`nft`), and `recvmsg` with control messages (`sys/recvmsg.rs`). Measured on
darwin/arm64 with `cargo xtask containers-assets --only agent`: 1,603,072 B, 14,848 B over main's 1,588,224 B and
11,072 B over the line. By symbol (a glibc build at `opt-level = "z"` in the Lima VM, text and data 1,541,825 →
1,556,923 B): the road about 8 KB, `udproad` about 2 KB, the rest the nft expressions, the rules and code inlined into
the DNS server's start. The sessions' queue is a `Mutex` and `Condvar` of our own: `std::sync::mpsc` measured about
3 KB more (+20,658 B in all). Idle cost: one thread per container waiting in `poll`, with no timeout while it has no
session (500 ms while it has one); a session's two threads live only while it carries datagrams. The line moves to
1,608,000 B: the measured size and about 5,000 B; CI's `containers-kernel` gives the measured figure.

`doze-vmm` grows too (`vmm/hostloopudp.swift`): 236,728 → 258,040 B built here unsigned (`__text` 93,592 → 98,444 B),
under its line of 292,700 B, which does not move.

### 2026-12-13: `dzc` on x86_64 Linux 2,845,300 → 3,013,000 B (the SDK moves to sdk-v0.16.0, the stock)

Measured 2,869,528 B by CI's `weight-containers` on doze-containers#93, which moves the SDK from sdk-v0.15.0 to
sdk-v0.16.0: 28,576 B (+1.0%) over main's 2,840,952 B (6270d78, merge-queue run 49029416577); 87 packages against a
line of 92, unchanged. Main had grown to within 4,348 B of the line since sdk-v0.11.0, so the rise crosses it. `dzc` is
doze's doze-containers-cli behind a main, so it carries what the SDK's protocol gained. Attributed with
`cargo bloat --crates` on aarch64 Linux builds of `dzc` (release, unstripped) on both SDKs, `.text` by crate:

| Crate | Change | What |
|---|---|---|
| serde_core, serde | +14,643 B | the derives for the new events (`Image`, `ImageRemoved`, `Volume`, `VolumeRemoved`, `Disk`), `seq`, `used_by` and `owner` (doze#356) |
| doze_containers_proto | +5,632 B | the same types, `Owner::of` and the shared label keys |
| std | +2,150 B | |
| doze_containers_tui | +1,434 B | its changes in doze#356 and doze#358 (a stack container's shell through its stack) |
| doze_containers_cli | −2,048 B | |

No package is added. Idle cost: none; `dzc` keeps no server, and the events replace re-reads rather than adding work.
Work that ships: every client is told each change to the images, volumes and disk, and each container's owner. New
line: the measured size plus 5%.

`doze-containers` grows on the same build, 7,940,464 → 8,044,544 B (the engine's stock telling, `engine/stock.rs`, and
the new protocol), under its line of 8,171,300 B, which does not move.

### 2026-12-13: `doze-containersd` on darwin/arm64 6,243,300 → 6,573,100 B (a stack's container is stopped through its stack)

Measured 6,250,496 B by CI's `macos-assets` on doze-containers#95, against main's 6,234,048 B (52fcffa, merge-queue
run 49060044068): +16,448 B, one 16 KiB page of the Mach-O file (macOS sizes move in pages). Main had grown to within
9,252 B of the line since 2026-12-08 (`.doze` names for every container, the stock, the SDK moves), so one page
crosses it. The same change on x86_64 Linux (CI's `weight-containers`): 8,044,544 → 8,055,680 B (+11,136 B), under
its line of 8,171,300 B, which does not move. No package is added (79).

What it adds (`engine/stacked.rs`): the guard on Docker's stop, kill, restart and pause and on control
`container.stop`, `container.sleep` and stopping signals of a doze stack's container, with the doze command in each
refusal; `restart_by` and `remove_by`, so every stop records who asked (`stopped_by`); and an `Engine` event once a
daemon has resumed. Idle cost: none; no thread, timer or loop, one label lookup on the calls named. Work that ships: a
stack's container is never stopped behind its daemon, which never reads a deliberate stop as a crash. New line: the
measured size plus 5%, plus 10,000 B (as on 2026-12-08).

### 2026-12-14: `initramfs.cpio` 1,608,000 → 1,613,000 B (loopback-only listeners)

The agent answers a new guest op, `listeners` (feature of the same name): a container's listening TCP ports split into
those on its interfaces and those on its loopback alone, so a dev server on 127.0.0.1 can be said as such
(`ContainerView::loopback_only`, doze-dev/doze#370). Its code: the op's dispatch, `webprobe::listeners` (one more pass
over the `/proc/<pid>/net/tcp*` tables the `listening` op already reads, leaving out the agent's own 127.0.0.11), and
the serde code for the op and its answer in doze-containers-proto. Measured on darwin/arm64 with
`cargo xtask containers-assets --only agent`, both against doze at the same base (main 64e31f470, so the SDK's own
drift since sdk-v0.16.0 is in both): the agent binary 1,603,280 → 1,607,456 B (+4,176 B), the cpio 1,604,096 →
1,608,192 B (one 4 KiB step), 192 B over the line. Idle cost: none (no thread, no timer; the op runs at the looks that
already ask `listening`, in its place, never as well). The line moves to 1,613,000 B: the measured size and about
5,000 B; CI's `containers-kernel` gives the measured figure.

### 2026-12-22: `dzc` on x86_64 Linux 3,013,000 → 3,495,000 B, `doze-containers` 8,171,300 → 8,719,000 B (the settings a person changes; the SDK moves to sdk-v0.19.0)

Measured by CI's `weight-containers` on doze-containers#108 against main (1318b8c, run 50697456658):

| | main (sdk-v0.18.0) | #108 (sdk-v0.19.0) | change | packages |
|---|---|---|---|---|
| `dzc` | 2,899,736 | 3,328,560 | +428,824 B | 87, unchanged |
| `doze-containers` | 8,130,480 | 8,303,776 | +173,296 B | 79, unchanged |

`dzc` is doze's doze-containers-cli behind a main, so it carries everything the commands and the live view gained
between the two tags: the live view's new look and its panels, log search with next and previous, the warm time, the
settings screen and `settings`, `names`, the keys on a container's details, the view reconnecting by itself. Where it
went, by crate (`cargo bloat --release -p dzc --crates` on darwin/arm64, `.text`, main → #108):

| crate | main | #108 | change |
|---|---|---|---|
| doze_containers_tui | 194.5 KiB | 320.3 KiB | +125.8 KiB |
| doze_containers_cli | 441.3 KiB | 498.6 KiB | +57.3 KiB |
| doze_containers_view | 188.6 KiB | 244.6 KiB | +56.0 KiB |
| std | 502.0 KiB | 534.6 KiB | +32.6 KiB |
| doze_containers_proto | 129.7 KiB | 148.8 KiB | +19.1 KiB |
| serde_core | 115.2 KiB | 123.1 KiB | +7.9 KiB |
| serde_json | 89.1 KiB | 77.4 KiB | −11.7 KiB |

No crate is new to the tree and no dependency grew: it is the product's own code. `doze-containers` grows by what the
daemon now does itself: reading the system's proxy and a typed one, CONNECT through it, mirrors and insecure registries
on a pull, the address range and its overlaps, `engine.settings` and `engine.configure`, and the kept VM size. Idle
cost: none in either (no thread, timer or loop; the settings are read when a VM starts, a pull begins or someone asks).
Work that ships: a person who hits the memory limit, sits behind a proxy or meets a VPN on the default range has a way
out, from the command, the live view and the app. On darwin/arm64 the daemon measures 6,467,872 B unsigned on this
change, under `doze-containersd`'s line of 6,573,100 B, which does not move. New lines: CI's measured size plus 5%.

### 2026-12-24: `doze-containersd` 6,573,100 → 6,934,800 B

Measured 6,595,040 B on darwin/arm64 with the readiness work (decision 0027), 21,940 B over; 6,545,568 B (27,532 B under)
before the fixes its review asked for, which add 49,472 B (+0.8%), three 16 KiB pages. What they are: the connections that wait
are bounded and let go of when their client leaves (`engine/ports/held.rs`), a hung probe is killed, how a container is judged
is said and kept with `container.ready` (`engine/ready/asked.rs`, with its serde code), a late container is looked at again,
and the daemon raises its limit of descriptors. No package is added (one more feature of rustix, `process`), and nothing runs
while idle: the thread that watches waiting clients ends with the last of them. New line: the measured size plus 5%, plus
10,000 B.

### 2026-12-25: `dzc` on x86_64 Linux 3,495,000 → 2,840,000 B (the command is built for size)

`dzc` had grown over its line with sdk-v0.20.0. Measured with the zig cross build on a Mac (3,350,776 B at `3f68cfe`, where CI
measured 3,328,560 B):

| | x86_64 Linux | change |
|---|---|---|
| `3f68cfe` (sdk-v0.19.0) | 3,350,776 B | |
| `f4c9fff` (sdk-v0.20.0) | 3,667,608 B | +316,832 B |
| `bda9b95` (sdk-v0.21.0) | 3,745,808 B | +78,200 B |
| its own crates at `opt-level = "z"` | 2,704,080 B | −1,041,728 B |

On darwin/arm64 the last step is 3,005,088 to 2,036,352 B, `__text` 2,651,348 to 1,690,780 B.

What sdk-v0.20.0 brought, of 275 KB of `.text`: 184 KB in the live view and its words (the stack's page, a container's files, the
graphs, the palette), as thought, 21 KB for reading a container's readiness, 19 KB of sorts, and about 50 KB that nothing
needs: an error message printed a whole answer with `{:?}` and so linked the debug printing of the protocol. sdk-v0.21.0
brought `shared`.

The larger cause was older. The profile came with the repository split and built every crate for speed, which is right for the
engine. `dzc` waits for a person, and `doze` builds the same crates at "z". The ten it links and the engine does not are now
built so in `Cargo.toml`; the engine is the same. The live view's CPU was not measured again: `doze containers` draws the same
view at "z". doze's own trims (its docs/port/weight/2026-12-25-one-sort.md) take `dzc` to 2,578,608 B with the next SDK tag.
New line: 2,704,080 B plus 5%.

### 2026-12-26: `dzc` on macOS 1,969,664 → 4,142,848 B (names without doze); no line moved

On a Mac without doze, `dzc` sets `.doze` names up and is their network helper (PACKAGING.md §4). Release builds of
`dzc` on darwin/arm64, unsigned, against doze at the commit this work starts from:

| | `dzc` | another file | in all |
|---|---|---|---|
| before | 1,969,664 B | | 1,969,664 B |
| `dzc` answers the helpers' words itself (built) | 4,142,848 B | | 4,142,848 B |
| the helper a file of its own | 2,635,120 B | 2,430,352 B | 5,065,472 B |

`__text` 1,613,660 → 3,293,008 B. What came: the tunnel and its translation, the zone's resolver, the front door
(hyper, rustls, ring), the certificate authority (p256, x509-cert), and the setup, its checks and their words. Building
the certificate crates and doze-doctor at `"z"` gave back one 16 KiB page, so it is not done. macOS has no line for `dzc`.

On x86_64 Linux, where nothing is set up, `dzc` gains only `Here` and its words: 2,584,568 → 2,649,808 B (a zig cross
build on a Mac; main on sdk-v0.21.0 measures 2,707,552 B the same way), under the line of 2,840,000 B. Its tree gains one
package of doze's own, `doze-names`, and with the same SDK tag `doze-order`.

After the review's fixes (the door's bounded connections and its timers, who set the names up, what else uses them) the
built `dzc` is 4,225,728 B on darwin/arm64 (`__text` 3,384,964 B) and 2,667,112 B on x86_64 Linux; under sudo it goes on as
the person.

`doze-containerd` on darwin/arm64: `__text` 6,008,088 → 6,010,712 B (names renewed while containers run), the file
6,732,816 → 6,732,832 B.

### 2026-12-26: `doze-containers` on x86_64 Linux 8,719,000 → 8,912,000 B (a whole project wakes in half a second)

| | Before | After | Change | Packages |
|---|---:|---:|---:|---:|
| 2026-12-22 to main of 2026-12-26 | 8,303,776 | 8,676,096 | +372,320 B | 79, unchanged |
| the wake of a project (pull request 116) | 8,676,096 | 8,737,368 | +61,272 B | 79, unchanged |

CI's own builds. The first step was inside the old line and used nearly all of it: pulls side by side, folders bound again, a
container's readiness, and sdk-v0.20.0 and sdk-v0.21.0. It was not taken apart. The second is the order in which neighbours wake,
the wait until each answers, the look at whether a program can hear its stop signal, and the engine's stop waiting for the
starts under way. The line is the new size plus 2%, not 5%, so that the next growth is seen. On arm64 Linux it is 7,214,248 B.
