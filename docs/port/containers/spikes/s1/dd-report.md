<!-- Evidence for S1. Written by a subagent from public GitHub issues (untrusted text, summarised), 2026-11-28. Counts are approximate; see section 0 of the report. -->
# S1 issue mining: Docker Desktop (docker/for-mac, docker/for-win, docker/roadmap)

Collected 2026-11-28 with `gh api search/issues`. Raw JSON: `dd-*-p*.json` (per repo, sort=reactions and sort=comments, 2 pages of 100 each) in this folder; merged and classified data: `dd-merged.json`, `dd-classified.json`; table source: `dd-table.md`.

## 0. Method and honest limits

- Per repo I fetched the top 200 issues by total reactions and the top 200 by comment count (open and closed). Merged and de-duplicated: **832 issues** (for-mac 270, for-win 283, roadmap 279). Repo totals for context: for-mac about 7,700 issues, for-win about 14,800, roadmap about 780. So this is the head of the distribution, not a census.
- "Reactions" is GitHub's total reaction count per issue (all emoji types, mostly +1). It is not the number of distinct people affected.
- Classification is one category per issue. 451 issues were classified by me reading the title (and the first part of the body for about 15 unclear ones); the remaining 381 (mostly the low-reaction tail, plus 233 of the roadmap issues) were classified by keyword rules on the title and I only skimmed them. Treat counts as approximate, roughly plus or minus 10 percent per category. Summed reactions are exact for whatever is in each bucket, but the bucket boundaries are fuzzy.
- Two categories were added because real clusters did not fit: `installer-update-and-app-ui` (91 issues), `docker-hub-registry-and-supply-chain` (60, all in roadmap), `new-platform-support-apple-silicon-windows-arm-linux` (12), `tty-and-terminal-io` (5). `registry-auth-and-hub` (credential store and login failures, 17) is kept separate from the Hub feature-request cluster.
- Most of the sample is old. Many issues describe architectures that no longer exist (HyperKit, qcow2, osxfs, Windows DockerNAT and SMB "shared drives", LCOW). They still show what users expect, but they overstate what a modern VirtioFS/VM design hits.
- Tool-compatibility problems (VS Code, JetBrains, Testcontainers, kind, act, LocalStack, Traefik) are mostly filed in those tools' own repos, so `ide-and-tool-compatibility` is tiny here (8 issues). It does not mean the problem is small. Do those tools' repos as their own slice if not already planned.
- The search rate limit was hit once (one page of roadmap results); I retried after 20 s and got it. No tokens were printed.
- Issue text was treated as data only.

## 1. Categories (counts and summed reactions)

Sorted by summed reactions. Last column: restricted to the top 150 per repo by reactions (450 issues).

| Category | Issues (all analysed) | Summed reactions | for-mac / for-win / roadmap | In top-150-by-reactions per repo: issues / reactions |
|---|---|---|---|---|
| startup-hangs-and-crashes | 82 | 5076 | 40 / 42 / 0 | 34 / 4600 |
| new-platform-support-apple-silicon-windows-arm-linux (new) | 12 | 4365 | 8 / 1 / 3 | 7 / 4340 |
| idle-memory-cpu-and-battery | 50 | 3947 | 30 / 14 / 6 | 35 / 3712 |
| file-sharing-and-bind-mount-performance | 48 | 3513 | 16 / 30 / 2 | 31 / 3338 |
| installer-update-and-app-ui (new) | 91 | 2598 | 25 / 25 / 41 | 48 / 2125 |
| docker-hub-registry-and-supply-chain (new) | 60 | 2412 | 0 / 0 / 60 | 42 / 2347 |
| windows-wsl-specific | 74 | 2207 | 0 / 61 / 13 | 44 / 1998 |
| disk-growth-and-space-reclaim | 15 | 1933 | 4 / 6 / 5 | 10 / 1872 |
| networking-and-published-ports | 46 | 1708 | 21 / 14 / 11 | 28 / 1563 |
| x86-emulation-and-multiarch | 35 | 1450 | 30 / 0 / 5 | 17 / 1209 |
| docker-socket-and-host-gateway | 18 | 1171 | 10 / 6 / 2 | 13 / 1099 |
| other | 81 | 1111 | 10 / 7 / 64 | 20 / 913 |
| dns-vpn-proxy-ca-and-mtu | 32 | 833 | 16 / 15 / 1 | 17 / 697 |
| kubernetes | 25 | 685 | 9 / 6 / 10 | 17 / 628 |
| upgrade-regressions | 20 | 679 | 10 / 10 / 0 | 15 / 625 |
| file-permissions-ownership-and-inotify | 21 | 549 | 5 / 15 / 1 | 13 / 473 |
| compose | 24 | 545 | 5 / 5 / 14 | 9 / 464 |
| security-enterprise-licensing-and-policy | 27 | 463 | 3 / 4 / 20 | 13 / 390 |
| registry-auth-and-hub (credentials, login, pull) | 17 | 412 | 12 / 5 / 0 | 6 / 285 |
| build-and-buildkit | 19 | 387 | 1 / 5 / 13 | 12 / 343 |
| time-sync-and-clock-drift | 7 | 348 | 4 / 3 / 0 | 6 / 332 |
| gpu-and-ai | 8 | 286 | 0 / 1 / 7 | 5 / 276 |
| tty-and-terminal-io (new) | 5 | 269 | 3 / 2 / 0 | 3 / 232 |
| ide-and-tool-compatibility | 8 | 131 | 7 / 1 / 0 | 2 / 50 |
| data-loss-and-durability | 7 | 90 | 1 / 5 / 1 | 3 / 68 |
| **Total** | 832 | 37168 | 270 / 283 / 279 | 450 / 33979 |

Reading the table: three single issues distort the top rows. #7520 (macOS "malware blocked", 3066) is 60 percent of startup-hangs; roadmap #142 (Apple Silicon support, 2705) is 62 percent of the new-platform row; for-mac #371 (qcow2 never shrinks, 1119) is 58 percent of disk-growth. Without those three, the ranking by reactions is: idle CPU/memory, file sharing, installer/update UX, Hub features, Windows/WSL, networking. By comment volume (a better proxy for "painful and unresolved"), the leaders are startup-hangs (about 5.0k comments), file sharing (about 3.8k), idle CPU/memory (about 3.7k), Windows/WSL (about 3.3k).

## 2. Top issues for the top 8 categories (by summed reactions), plus four engine-relevant extras

### startup-hangs-and-crashes
- #7520, 3066 reactions, 592 comments, open: https://github.com/docker/for-mac/issues/7520 - macOS Gatekeeper/XProtect reported `com.docker.socket` as malware on every start (Jan 2025); Docker would not run until a manual workaround. The most-reacted issue in all three repos.
- #1038 (for-win), 159: https://github.com/docker/for-win/issues/1038 - after Windows shutdown and power-up, containers will not restart ("driver failed programming external connectivity"); stale port state across a power cycle.
- #5113 (for-mac), 123: https://github.com/docker/for-mac/issues/5113 - stuck at "Docker Desktop is Starting" with no actionable error.
- #1835 (for-mac), 78: https://github.com/docker/for-mac/issues/1835 - "hangs constantly".
- #10958 (for-win), 76: https://github.com/docker/for-win/issues/10958 - fails to start at Windows startup (autostart race).

### new-platform-support-apple-silicon-windows-arm-linux
- roadmap #142, 2705: https://github.com/docker/roadmap/issues/142 - people waiting for a native Apple Silicon build (2020).
- #4733 (for-mac), 929: https://github.com/docker/for-mac/issues/4733 - the first Apple Silicon preview failing to launch.
- roadmap #39, 437: https://github.com/docker/roadmap/issues/39 - Docker Desktop for Linux.
- roadmap #91, 167: https://github.com/docker/roadmap/issues/91 - Windows on ARM with WSL2.
- #5459 (for-mac), 37: https://github.com/docker/for-mac/issues/5459 - illegal instruction on startup on early M1.

### idle-memory-cpu-and-battery
- #1759 (for-mac), 768 (544 comments): https://github.com/docker/for-mac/issues/1759 - HyperKit VM at high CPU on an idle Mac, overheating.
- #3499 (for-mac), 565 (621 comments): https://github.com/docker/for-mac/issues/3499 - the same CPU burn returns; the reporter lists "false leads" because nobody could find a single cause.
- roadmap #12, 477: https://github.com/docker/roadmap/issues/12 - Docker's own "investigate Mac CPU performance" tracking issue.
- #3232 (for-mac), 419: https://github.com/docker/for-mac/issues/3232 - HyperKit memory leak.
- #6120 (for-mac), 162: https://github.com/docker/for-mac/issues/6120 - host-side Docker process grows with `docker cp` transfers and never frees (Virtualization.framework).

### file-sharing-and-bind-mount-performance
- roadmap #7, 939 (854 comments): https://github.com/docker/roadmap/issues/7 - "Improve Mac file system performance", the longest roadmap thread.
- #77 (for-mac), 375: https://github.com/docker/for-mac/issues/77 - file access in mounted volumes extremely slow.
- #1936 (for-win), 294: https://github.com/docker/for-win/issues/1936 - "Extremely slow on Windows 10" (mounted volumes).
- #483 (for-mac), 212: https://github.com/docker/for-mac/issues/483 - unix sockets in a shared directory exist but do not work.
- #5115 (for-mac), 210: https://github.com/docker/for-mac/issues/5115 - after the 3.0.0 upgrade, protected macOS folders can no longer be mounted.

### installer-update-and-app-ui
- roadmap #98, 258: https://github.com/docker/roadmap/issues/98 and #4273 (for-mac), 201: https://github.com/docker/for-mac/issues/4273 - "open in my default terminal" instead of the built-in one.
- roadmap #183, 136 (138 comments): https://github.com/docker/roadmap/issues/183 - "don't upgrade Docker without asking"; auto-update installs buggy releases.
- #6898 (for-mac), 103 (149 comments): https://github.com/docker/for-mac/issues/6898 - recurring warning "Another application changed your Desktop configurations", with no way to see which application.
- #7489 (for-win), 97: https://github.com/docker/for-win/issues/7489 - unable to uninstall Docker.

### docker-hub-registry-and-supply-chain
- roadmap #44, 315: https://github.com/docker/roadmap/issues/44 - rename or delete a Hub account.
- roadmap #262, 226: https://github.com/docker/roadmap/issues/262 - show the manifest-list / OCI index digest in the UI.
- roadmap #115, 167: https://github.com/docker/roadmap/issues/115 - fine-grained personal access token scopes.
- roadmap #269, 144 and #562, 130: https://github.com/docker/roadmap/issues/269 , https://github.com/docker/roadmap/issues/562 - cosign/sigstore signing of images and official images.
- roadmap #89, 132: https://github.com/docker/roadmap/issues/89 - pulling from Docker Hub over IPv6.

### windows-wsl-specific
- roadmap #79, 277: https://github.com/docker/roadmap/issues/79 - run Linux and Windows containers at the same time.
- #6933 (for-win), 227: https://github.com/docker/for-win/issues/6933 - WSL2 error at Windows shutdown.
- #4495 (for-win), 121: https://github.com/docker/for-win/issues/4495 - `open \\.\pipe\docker_engine_linux` not found (engine not up, CLI cannot tell why).
- #1825 (for-win), 115: https://github.com/docker/for-win/issues/1825 - same class, older pipe name.
- #1221 (for-win), 66: https://github.com/docker/for-win/issues/1221 - Hyper-V backend broken by a Windows 10 feature update.

### disk-growth-and-space-reclaim
- #371 (for-mac), 1119 (310 comments): https://github.com/docker/for-mac/issues/371 - the disk image never shrinks after deleting images; users lose tens of GB.
- roadmap #94, 300: https://github.com/docker/roadmap/issues/94 - cannot choose the install drive on Windows.
- #2501 (for-mac), 110: https://github.com/docker/for-mac/issues/2501 - `system prune` hangs the engine.
- #2297 (for-mac), 109: https://github.com/docker/for-mac/issues/2297 - Docker.raw reserves far more than is used.
- roadmap #408, 72: https://github.com/docker/roadmap/issues/408 - choose where `.docker` lives on macOS.

### Extras (engine-relevant, outside the top 8)
networking-and-published-ports
- #155 (for-mac), 235: https://github.com/docker/for-mac/issues/155 - reach containers by their 172.17.x IP from the host, as on Linux.
- #1432 (for-mac), 141: https://github.com/docker/for-mac/issues/1432 - does not work on an IPv6 network.
- #573 (for-win), 134 (231 comments): https://github.com/docker/for-win/issues/573 - "Error starting userland proxy: mkdir /port/tcp... input/output error" when publishing a port.
- #2722 (for-win), 109: https://github.com/docker/for-win/issues/2722 - "driver failed programming external connectivity".
- roadmap #157, 71 and #180 (for-mac), 69: https://github.com/docker/roadmap/issues/157 - the container sees a gateway address, not the client's real IP.

x86-emulation-and-multiarch
- roadmap #384, 515: https://github.com/docker/roadmap/issues/384 - Rosetta for x86 images on Apple Silicon.
- roadmap #371, 114: https://github.com/docker/roadmap/issues/371 - multi-platform image store (containerd content store).
- #5812 (for-mac), 79: https://github.com/docker/for-mac/issues/5812 - idle qemu-system-aarch64 burns CPU and RAM.
- #7006 (for-mac), 50: https://github.com/docker/for-mac/issues/7006 - SIGSEGV/SIGBUS running amd64 Java images on M1/M2 after the Sonoma upgrade.

docker-socket-and-host-gateway
- #2716 (for-mac), 252: https://github.com/docker/for-mac/issues/2716 - `--net=host` silently does nothing on Mac; request to refuse it loudly.
- #410 (for-mac), 195: https://github.com/docker/for-mac/issues/410 - `SSH_AUTH_SOCK` is not forwarded to containers.
- roadmap #238, 161: https://github.com/docker/roadmap/issues/238 - real host networking on Mac and Windows.
- #1829 (for-win), 97: https://github.com/docker/for-win/issues/1829 - bind-mounting `docker.sock` in compose is "not a valid Windows path".

dns-vpn-proxy-ca-and-mtu
- roadmap #100, 79: https://github.com/docker/roadmap/issues/100 - socks5 proxy support.
- #2820 (for-mac), 77: https://github.com/docker/for-mac/issues/2820 - containers cannot reach the VPN network.
- #1534 (for-win), 66: https://github.com/docker/for-win/issues/1534 - `Client.Timeout exceeded while awaiting headers` on pull.
- #4884 (for-win), 55 and #1317 (for-mac), 50: registry-1.docker.io DNS lookup failures.

## 3. NEW: not covered by UX.md G1 to G26

"Covered" below means the finding already has a gap in UX.md section 4 (G1 to G26) or a "plan/new/refused" row in section 5. Everything in this section is either absent from both or mentioned so thinly that it will not drive a design decision. I checked each against the G texts as written. Items are ordered roughly by evidence weight.

**N1. Memory give-back and idle cost of a running VM (not just a sleeping one).**
Evidence: host process memory never freed (https://github.com/docker/for-mac/issues/6120, 162 reactions); VM using more RAM than configured (https://github.com/docker/for-mac/issues/3377, "4GB though configured for 2GB"); https://github.com/docker/for-mac/issues/3232 (419); https://github.com/docker/for-mac/issues/856 (1.6 GB with no containers); Windows VMMEM equivalents https://github.com/docker/for-win/issues/12944 (78), https://github.com/docker/for-win/issues/10179 (allocates >37 GB), https://github.com/docker/for-win/issues/13022; idle CPU https://github.com/docker/for-mac/issues/1759, https://github.com/docker/for-mac/issues/3499, https://github.com/docker/for-mac/issues/5397 (VM at 100 percent all the time), https://github.com/docker/for-mac/issues/5200 (100 percent CPU just from mounting the home directory). G8 and PLAN 4.2 cover a VM that sleeps when nothing runs; G15 covers limits. Neither covers a VM that is awake with containers running and still must not hold RAM it freed or spin CPU.
Engine must: return guest memory to the host (balloon or free-page reporting), cap host-side helper memory (including copy/transfer paths), use a tickless idle guest, and ship an idle budget (CPU percent, RSS) measured in CI on a fixed workload, shown on the Engine page. File-event watching on huge bind-mounted trees must be bounded (ties to G18).

**N2. Host sleep/wake, shutdown and power transitions.**
Evidence: containers die on suspend https://github.com/docker/for-mac/issues/85; "stopping" forever after wake https://github.com/docker/for-mac/issues/6546 (60); VMMEM 100 percent after wake https://github.com/docker/for-win/issues/12968 (84); WSL freezes under Resource Saver https://github.com/docker/for-win/issues/14656; stuck on wake https://github.com/docker/for-win/issues/12981; paused will not resume https://github.com/docker/for-mac/issues/6058 (53); resumes itself after pause https://github.com/docker/for-mac/issues/6908; errors at OS shutdown https://github.com/docker/for-win/issues/6933 (227), https://github.com/docker/for-win/issues/13697, https://github.com/docker/for-win/issues/6446; containers will not restart after power-up https://github.com/docker/for-win/issues/1038 (159); kernel panics from the hypervisor on Mac https://github.com/docker/for-mac/issues/6975, https://github.com/docker/for-mac/issues/6191 (hibernate). Clock drift after wake (https://github.com/docker/for-mac/issues/17, https://github.com/docker/for-mac/issues/3455, https://github.com/docker/for-win/issues/4526, https://github.com/docker/for-win/issues/5593) is the one part G17 names ("time sync"), as one word. G21 covers clean stop of the VM, not the host going to sleep, hibernating or shutting down underneath it.
Engine must: handle host suspend/resume events explicitly (freeze or checkpoint the VM, on resume step the guest clock, re-attach network and DNS, rebuild port forwards), handle host shutdown with a bounded clean stop, and keep a sleep/wake/shutdown/network-change test matrix on all three OSes.

**N3. Reaching containers by IP, and the client's real source IP.**
Evidence: https://github.com/docker/for-mac/issues/155 (235), https://github.com/docker/for-mac/issues/171, https://github.com/docker/for-win/issues/221 (67, 154 comments), https://github.com/docker/roadmap/issues/93, https://github.com/docker/for-mac/issues/2670; source IP lost: https://github.com/docker/for-mac/issues/180, https://github.com/docker/roadmap/issues/157 (140 combined). G17 lists host features but not container IP reachability or source-IP preservation.
Engine must: decide, document and test: either route container subnets to the host (with the subnet-overlap handling in N12) or say "refused"; and preserve or expose the original client address on published ports (for example a PROXY-protocol or header option), or say it does not.

**N4. Port forwarder correctness at scale and after crashes.**
Evidence: https://github.com/docker/for-win/issues/573 (134, 231 comments, "userland proxy ... input/output error"), https://github.com/docker/for-win/issues/2722 (109), https://github.com/docker/for-mac/issues/205 ("port is already allocated" with no containers running), https://github.com/docker/for-mac/issues/5668 (100 published ports starts 10x slower), https://github.com/docker/for-mac/issues/3518 (too many connections), https://github.com/docker/for-win/issues/426 (ports unresponsive under load), https://github.com/docker/for-mac/issues/7693 (ports not exposed after an upgrade), https://github.com/docker/for-mac/issues/4209 (cannot bind a specific host IP), https://github.com/docker/for-mac/issues/3448 (connection resets). G6 covers conflicts with other software; G17 mentions UDP and low ports. Not covered: stale reservations after a crash, scale and load behaviour, binding to a chosen host address.
Engine must: rebuild forwarding state from the engine's truth on every start, support bind-to-address, and run a load test (many ports, many connections, UDP) in the corpus (G10).

**N5. Mount semantics beyond speed and ownership.**
Evidence: nested mounts https://github.com/docker/for-mac/issues/3479, https://github.com/docker/for-win/issues/5540; single file replacing a directory mount https://github.com/docker/for-win/issues/9823; "mkdir /host_mnt/c: file exists" on restart https://github.com/docker/for-win/issues/1560 (124, 124 comments), https://github.com/docker/for-win/issues/5516; mount propagation https://github.com/docker/for-mac/issues/3431; unix sockets through a mount https://github.com/docker/for-mac/issues/483 (212); SSH agent forwarding https://github.com/docker/for-mac/issues/410 (195); secrets files https://github.com/docker/for-win/issues/14434. G18 covers speed, ownership, case, symlinks and events.
Engine must: publish a mount-type support matrix (directory, single file, nested, socket, fifo, shared propagation, read-only) with tests, and give a built-in way to forward the SSH agent into containers (and into builds).

**N6. Guest sysctl and kernel parameter defaults.**
Evidence: https://github.com/docker/for-mac/issues/7047 (34) - a new release silently lowered `vm.max_map_count` from 262144 to 65530 and broke Elasticsearch; https://github.com/docker/for-win/issues/5202 (33) same on WSL2; https://github.com/docker/for-mac/issues/6800 (BTF), https://github.com/docker/roadmap/issues/835 (Landlock), https://github.com/docker/for-mac/issues/3926 (macvlan, 61, 153 comments), https://github.com/docker/for-mac/issues/1059 (checkpoint/restore), https://github.com/docker/for-mac/issues/6073 (systemd). G16 covers a compat kernel for kind/DinD/systemd; it does not name sysctl defaults or networking drivers.
Engine must: ship sysctl defaults that match a mainstream Linux dev host, make them settable per container, list them on the compatibility page, treat a change to them as a breaking change in release notes, and add an Elasticsearch/OpenSearch entry to the corpus.

**N7. Emulation reliability, not just availability.**
Evidence: crashes in emulated x86 after OS or engine updates: https://github.com/docker/for-mac/issues/7006 (Java, 50, 138 comments), https://github.com/docker/for-mac/issues/7286, https://github.com/docker/for-mac/issues/7172, https://github.com/docker/for-mac/issues/7220, https://github.com/docker/for-mac/issues/6998 (Node under Rosetta), https://github.com/docker/for-mac/issues/7322 (Rosetta broke on a macOS release), https://github.com/docker/for-mac/issues/6824 (segfault on x86_64 with the Virtualization framework), https://github.com/docker/for-mac/issues/5831, https://github.com/docker/for-mac/issues/6620 (no AVX in QEMU), https://github.com/docker/for-mac/issues/5812 (idle QEMU CPU). G14 covers Rosetta, the badge and the explanation.
Engine must: allow choosing the emulator per container (Rosetta or QEMU) with a documented fallback, state unsupported instruction sets (AVX), keep JVM, Node, .NET and Chromium workloads in the corpus, and re-run it on every new macOS beta.

**N8. API liveness and self-healing (the daemon is up but not answering, or the opposite).**
Evidence: https://github.com/docker/for-mac/issues/4957 (read timed out), https://github.com/docker/for-mac/issues/2378 (`docker inspect` hangs), https://github.com/docker/for-mac/issues/6940 (every CLI command hangs), https://github.com/docker/for-mac/issues/6956 (internal server error, 169 comments), https://github.com/docker/for-mac/issues/5283, https://github.com/docker/for-win/issues/12788 (daemon dies while the GUI says fine), https://github.com/docker/for-win/issues/4495 and https://github.com/docker/for-win/issues/1825 (pipe missing, CLI cannot say why), https://github.com/docker/for-mac/issues/5113 and https://github.com/docker/for-mac/issues/1835 ("starting" or "hangs" with no cause shown). G5 lists start-up failure causes; G11 is a diagnostics bundle; G21 recovery after a crash. No gap covers a watchdog or a GUI state derived from the actual API.
Engine must: run a watchdog outside the daemon that probes the API with a timeout, show state from the probe (never "running" when the API is dead), and offer "restart the engine, keep volumes". Every "starting" state needs a named current step and a timeout with a cause.

**N9. Privilege prompts and install without admin.**
Evidence: prompt for a symlink at every login https://github.com/docker/for-mac/issues/6634 (79), https://github.com/docker/for-mac/issues/3269; UAC prompt on every reboot https://github.com/docker/for-win/issues/13806 (50); install and run without admin https://github.com/docker/roadmap/issues/413, https://github.com/docker/roadmap/issues/513; unattended install and MSI https://github.com/docker/roadmap/issues/80, https://github.com/docker/roadmap/issues/307, https://github.com/docker/roadmap/issues/8; start without a login https://github.com/docker/roadmap/issues/515 (43); needs the Active Directory domain or a password on the account https://github.com/docker/for-win/issues/785, https://github.com/docker/for-win/issues/616, https://github.com/docker/for-win/issues/1712. G5 mentions "a company policy blocking the helper"; G13 mentions shipping a config with the installer; G2 covers one password to make Doze the default Docker. Not covered: no prompts after install, a per-user install, headless start at boot.
Engine must: do privileged setup once and only at install, run as the user afterwards, support a per-user install, and start without a desktop session when asked. Never depend on domain membership.

**N10. Release signing and false positives from security software.**
Evidence: https://github.com/docker/for-mac/issues/7520 (3066, the top issue in the sample), https://github.com/docker/for-win/issues/13335 (Defender trojan false positive, 50), https://github.com/docker/for-mac/issues/7046 and https://github.com/docker/for-mac/issues/7531 ("Docker is damaged and can't be opened", about 95 combined). G26 lists "notarisation" as a platform note, and G20 offers a Defender exclusion; neither treats a blocked release as the largest single risk.
Engine must: sign every binary including helpers, notarise, and before each release scan the artifact with Defender, XProtect and SmartScreen reputation checks; staged rollout with a pause switch; a status page and a rollback path.

**N11. Choosing and moving the data location.**
Evidence: https://github.com/docker/roadmap/issues/94 (300), https://github.com/docker/roadmap/issues/408 (72), https://github.com/docker/roadmap/issues/239, https://github.com/docker/for-win/issues/13269 (WSL disk cannot be moved), https://github.com/docker/for-win/issues/185, https://github.com/docker/roadmap/issues/771 (compact the raw disk by hand). G21 shows where volume data is; G4 makes the image sparse. Neither lets the person choose it.
Engine must: let the data directory (disk image, store) be set at install and moved later, including to an external or secondary drive, with the missing-drive case handled.

**N12. Address-space conflicts with VPNs and corporate networks.**
Evidence: https://github.com/docker/for-mac/issues/7104 (bridge CIDR cannot be set), https://github.com/docker/roadmap/issues/658 (25, route priority), https://github.com/docker/for-mac/issues/2820 (VPN network unreachable), https://github.com/docker/for-win/issues/8861, https://github.com/docker/roadmap/issues/237 (cluster IP range). G7 covers VPN on/off, proxy, CA, offline; G6 covers port and name conflicts, not subnet overlap.
Engine must: choose default address pools that do not collide with host routes (check at start and on VPN connect), make the pools configurable, and report a collision in Needs you.

**N13. Terminal and exec correctness, and small app chores users ask for.**
Evidence: broken line breaks and indentation https://github.com/docker/for-mac/issues/1672 (139), https://github.com/docker/for-mac/issues/1671, https://github.com/docker/for-mac/issues/1681, https://github.com/docker/for-win/issues/1588, https://github.com/docker/for-win/issues/14036; "open in my own terminal" https://github.com/docker/roadmap/issues/98 (258), https://github.com/docker/for-mac/issues/4273 (201); hide the menu bar icon https://github.com/docker/roadmap/issues/281 (65), https://github.com/docker/for-mac/issues/2272 (50), https://github.com/docker/roadmap/issues/486; start minimised https://github.com/docker/roadmap/issues/502; Cmd-Q semantics https://github.com/docker/for-mac/issues/6167. G23 and G24 cover accessibility and teaching, nothing covers these.
Engine must: get PTY handling right (window size, raw mode, CRLF, signals, resize) and test it with shells, vim and less on every OS; offer "open in my terminal app" with a choice; make the tray or menu item optional.

**N14. Update control beyond "never mid-work".**
Evidence: https://github.com/docker/roadmap/issues/183 (136, 138 comments), https://github.com/docker/roadmap/issues/216, https://github.com/docker/roadmap/issues/228, https://github.com/docker/roadmap/issues/259 (opt out of auto-update); old versions https://github.com/docker/for-mac/issues/1120 (76 comments), https://github.com/docker/for-win/issues/1026; update failures https://github.com/docker/for-mac/issues/6001 (no progress for days), https://github.com/docker/for-mac/issues/6268, https://github.com/docker/for-mac/issues/5677; size and deltas https://github.com/docker/roadmap/issues/153, https://github.com/docker/roadmap/issues/4. G12 and G13 cover mid-work, one step back and version pinning. Not covered: opt out entirely, a downloadable archive of old releases, resumable or delta downloads, an update failure that leaves a working install.
Engine must: make auto-update a setting, keep an archive of every release available by URL, make updates atomic and resumable, and state that an updated engine never changes sysctl defaults (N6) silently.

**N15. OCI-native image store (multi-platform, attestations, referrers, signatures).**
Evidence: https://github.com/docker/roadmap/issues/371 (114), https://github.com/docker/roadmap/issues/262 (226, manifest-list digest), https://github.com/docker/roadmap/issues/135 (85, OCI artifacts), https://github.com/docker/roadmap/issues/724 (referrers), https://github.com/docker/roadmap/issues/842 (per-layer save/load), https://github.com/docker/roadmap/issues/243, https://github.com/docker/roadmap/issues/269 and https://github.com/docker/roadmap/issues/562 (signing, 274 combined), https://github.com/docker/roadmap/issues/274 (SBOM). G19 shows provenance "if present"; G9 covers pulls. Not covered: what the store itself must be able to hold.
Engine must: hold OCI indexes, attestations and referrers from day one, show the manifest-list digest, and decide explicitly whether cosign signature verification is in or out (G19 says no scanner; signing is a separate question).

**N16. TCP exposure of the API, remote contexts and the Compose v1 name.**
Evidence: https://github.com/docker/roadmap/issues/189, https://github.com/docker/for-win/issues/10701 (51) expose the daemon on `tcp://localhost:2375`; remote host connections not closing https://github.com/docker/for-mac/issues/6834 (65 comments); `docker-compose` not found https://github.com/docker/for-mac/issues/7345 (48), "`compose` is not a docker command" https://github.com/docker/for-mac/issues/6569, v1 binary permission denied https://github.com/docker/for-mac/issues/6400, v1 end of life https://github.com/docker/roadmap/issues/257 (62 comments), experimental features switched on silently https://github.com/docker/for-mac/issues/5800. G2 covers `DOCKER_HOST`; parity table lists `docker compose`.
Engine must: offer an opt-in loopback-only TCP endpoint with the risk stated, ship both `docker compose` and a `docker-compose` shim with the same version, and never enable experimental behaviour without asking.

**N17. Container and engine log growth.**
Evidence: Docker's own logs filling disk https://github.com/docker/for-win/issues/13926; "No space left on device" https://github.com/docker/for-win/issues/1042 (41); `/var/lib/docker/tmp` and builder temp files https://github.com/docker/for-mac/issues/1922 (106, 170 comments). G4 lists images, containers, volumes and build cache but not logs or temp.
Engine must: default container log rotation, bound the engine's own logs, and show log and temp usage on the Engine page.

**N18. Scope items missing from the G22 "what is not here" list.**
Evidence: Swarm https://github.com/docker/roadmap/issues/175 (80), https://github.com/docker/roadmap/issues/194; Wasm https://github.com/docker/roadmap/issues/426 (36); Dev Environments https://github.com/docker/roadmap/issues/201 (103); simultaneous Linux and Windows containers https://github.com/docker/roadmap/issues/79 (277, covered as a refusal but worth citing); `docker debug` without Desktop https://github.com/docker/roadmap/issues/893. Engine must: list Swarm, Wasm and dev environments as refused or later on the comparison page.

### Covered by an existing gap, but the evidence sharpens it
- G4 (disk): #371 (1119) is the headline Docker Desktop disk issue; "prune hangs the engine" (https://github.com/docker/for-mac/issues/2501) means a reclaim preview must not block the daemon.
- G9 (registry and credentials): credential-store failures are a cluster of 17 issues: https://github.com/docker/for-mac/issues/2295, https://github.com/docker/for-mac/issues/3774, https://github.com/docker/for-mac/issues/4192, https://github.com/docker/for-mac/issues/1439 (builds cannot read creds that login stored), https://github.com/docker/for-mac/issues/3785 (credential helper missing from PATH), https://github.com/docker/for-mac/issues/6295 (config.json reverted on restart), https://github.com/docker/for-mac/issues/7160 (sign-in itself failing, 117 comments). The keychain must be reachable from builds and non-interactive shells, and Doze must never rewrite `~/.docker/config.json` on its own.
- G7 (VPN, proxy, CA): TLS interception of connections without SNI https://github.com/docker/for-mac/issues/5568; socks5 https://github.com/docker/roadmap/issues/100 (79); Windows proxy regressions https://github.com/docker/for-win/issues/12503; "unwanted proxy" https://github.com/docker/for-mac/issues/2467. Proxy support should name socks5, PAC and authenticated proxies explicitly.
- G12 and G21 (updates, durability): data vanished after upgrade in https://github.com/docker/for-mac/issues/1175 (95 comments), https://github.com/docker/for-win/issues/14118 (104 comments), https://github.com/docker/for-win/issues/14461 (67), https://github.com/docker/for-win/issues/14901. Each has few reactions but very high severity; a migration test with real volumes on every release is justified.
- G14 and G17 (clock, host gateway): `host.docker.internal` resolving to an unreachable IPv6 address (https://github.com/docker/for-mac/issues/7332), not resolving (https://github.com/docker/for-mac/issues/2965, https://github.com/docker/for-win/issues/12673), and Windows rewriting the hosts file wrongly (https://github.com/docker/for-win/issues/10420).
- G17 host networking: #2716 (252) asks Docker to refuse `--net=host` loudly on Mac rather than ignore it. Matches G17's "refused with the reason".
- G19/G25 (privacy, no upsell): users reacted against telemetry without notice (https://github.com/docker/for-mac/issues/2122, 37), "Cannot disable Ask Gordon" (https://github.com/docker/for-mac/issues/7733, 53), disabling all AI tools (https://github.com/docker/roadmap/issues/816), disabling Scout (https://github.com/docker/roadmap/issues/606, https://github.com/docker/for-mac/issues/6987, Scout memory use). Confirms G25.
- G16 (kubernetes-in-docker): Docker's own Kubernetes is 25 issues and 685 reactions, mostly "Kubernetes is starting" forever (https://github.com/docker/for-mac/issues/2990, 164) and high idle CPU with Kubernetes on (https://github.com/docker/for-mac/issues/3065). Supports keeping it as D10/later.

## 4. Surprises

1. The single most-reacted issue (3066 reactions, opened Jan 2025, still open) is not performance: macOS flagged Docker's own `com.docker.socket` as malware. A signing/reputation failure outranks any single performance complaint (the biggest, HyperKit CPU, has 768); only the Apple Silicon request has more than half as many reactions again (see N10). A Windows Defender "trojan" false positive is also in the sample (https://github.com/docker/for-win/issues/13335, 50).
2. The Apple Silicon request (roadmap #142, 2705) and the first-preview launch failure (#4733, 929) together are about 10 percent of all reactions in the sample. New-platform timing was a bigger issue than any bug class, which matters for Doze if a new host OS or CPU arrives.
3. Idle CPU is the longest-running pain: the two HyperKit threads (#1759, #3499) have 544 and 621 comments, but the reaction count is modest compared with their effort. Comments are a better "this hurt" signal than reactions for long-running bugs. Eight years of "it burns CPU when nothing is running" did not end the complaint; each new virtualisation backend produced a new thread (VZ memory #6120, VZ CPU #5397, qemu #5812, krun memory https://github.com/docker/for-mac/issues/7749).
4. Docker Desktop's own settings guard produces user-facing false alarms: "Another application changed your Desktop configurations" (#6898, #7109, about 150 reactions combined, nearly 235 comments). Users cannot tell what changed. If Doze watches its own config, it must say what changed and by whom.
5. Data-loss reports have very low reaction counts (7 issues, 90 reactions) but very high comment counts (95, 104, 67) and long lives. Reactions understate severity here.
6. About 60 of the 279 roadmap issues, with 2412 reactions, are Docker Hub account, token, SSO and signing requests. People treat the desktop product as the front door to the registry. Doze's refusal of Hub features (G22) will be asked about; the comparison page should say where those live.
7. 91 issues (2598 reactions) are installer, updater, menu bar, terminal-choice and login-prompt friction, more than any technical category except startup. "Open in my terminal" alone has 459 reactions across two issues. It was a surprise how often chores, not engine bugs, drove engagement.
8. Roadmap includes agent sandboxes ("sbx", https://github.com/docker/roadmap/issues/880, https://github.com/docker/roadmap/issues/904) and Gordon/AI tooling issues, so Docker is now positioning the same product for AI agent sandboxing. This is not in the parity table's "AI: refused" row, which only mentions the model runner and assistants. Worth a deliberate decision.
9. Kubernetes is smaller than expected (25 issues, 685 reactions); the Kubernetes complaints are almost all about startup hangs, not features.
10. Tool compatibility barely shows up in these repos (8 issues). Do not read that as "works fine": reports go to each tool's own repo, so S1 needs separate slices for Testcontainers, kind, Traefik, Portainer, LocalStack, VS Code and JetBrains.
