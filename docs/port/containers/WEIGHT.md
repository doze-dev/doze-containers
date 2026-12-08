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

### 2026-12-08: registry connections through `doze-dial` (no line moves)

The engine's registry transport now opens its connections with the SDK's `doze-dial` (a race of a host's IPv6 and
IPv4 addresses), in place of ureq's own connector and the engine's resolver that put the families in turn. ureq was
in the tree already, at the same version (3.5.2, now pinned by `doze-dial`), so the change is one package
(`doze-dial`) and its connector. Measured on darwin/arm64, release builds signed ad hoc: `doze-containersd`
5,804,864 → 5,821,296 B (+16,432 B, one 16 KiB page; `__text` +12,736 B), under its line of 5,847,500 B; idle,
the VM asleep, 7,840 KB resident and 5 threads, before and after (nothing dials while idle). A race starts a thread
for each address it tries; one that lost is left to end on its own, which on a network whose IPv6 goes nowhere
is at the 20 s connect bound: a pull holds one such sleeping thread for each new connection it opened in the last 20 s.
