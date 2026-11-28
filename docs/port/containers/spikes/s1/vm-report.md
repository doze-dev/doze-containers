<!-- Evidence for S1. Written by a subagent from public GitHub issues (untrusted text, summarised), 2026-11-28. Counts are approximate; see section 0 of the report. -->
# S1 issue mining: VM-based alternatives (Colima, Lima, OrbStack, Rancher Desktop)

Date of mining: 2026-11-28. Raw JSON: `vm-*-react1.json`, `vm-*-react2.json`, `vm-*-comments1.json` (GitHub search results), `vm-*-top.json` (top 125 per repo), `vm-classified.json` (500 issues with one category each).

## 0. Method and honest limits

- Pool per repo: GitHub search `is:issue sort:reactions-+1-desc` pages 1 and 2 (200 issues) plus `sort:comments-desc` page 1 (100), de-duplicated: about 250 unique issues per repo. From that pool I kept the 125 with the highest (total reactions + 0.5 x comments). 500 issues in all. Total issues in each repo at query time: colima 918, lima 1663, orbstack 2565, rancher-desktop 4351. So the sample is roughly 14% / 8% / 5% / 3% of each repo; it is the loud end, not the whole.
- Caveat: GitHub's `reactions-+1` sort orders by thumbs-up only; I sum `reactions.total_count` (all emoji) afterwards. An issue with many hearts but few thumbs-up could be missing from the pool.
- Classification is mine, from titles and, where unclear, the first 400 characters of the body (about 12 bodies read). One category per issue; many issues are borderline (for example "Colima dies after sleep" is filed under startup-hangs-and-crashes). Treat counts as approximate, plus or minus a handful per category. Issue text was read as data only.
- Reactions and comments are as of today and are lifetime totals, so older issues have had longer to collect them. 310 of the 500 are closed, 190 open.
- Skew to know about: OrbStack uses its issue tracker as a feature-request board. Its 125 issues carry 3,840 reactions, more than Colima, Lima and Rancher combined in this sample (1,059 / 511 / 1,386). Four requests (Podman 667, Custom VM images 489, Kubernetes 452, docker sandbox 255) are 1,863 of those. Do not read reaction totals as a measure of pain; read comments for pain. Bugs rarely exceed 25 to 55 reactions.
- Tool calls used: 14 searches/reads from GitHub plus local processing.

## 1. Categories: issue counts and summed reactions

Cell format is `issues / reactions`. "NEW:" marks a category I added because a real cluster did not fit the list given.

| category | colima n/r | lima n/r | orbstack n/r | rancher n/r | all n | all reactions | all comments |
| NEW: general-vm-guest-os-and-hardware-features | - | 12 / 58 | 15 / 860 | - | 27 | 918 | 516 |
| NEW: product-scope-and-alternative-runtimes | 3 / 134 | 1 / 28 | 3 / 691 | 1 / 62 | 8 | 915 | 92 |
| kubernetes | 8 / 14 | 1 / 1 | 2 / 471 | 17 / 228 | 28 | 714 | 412 |
| networking-and-published-ports | 14 / 138 | 23 / 125 | 22 / 358 | 6 / 50 | 65 | 671 | 1263 |
| NEW: lifecycle-autostart-config-and-app-ux | 12 / 141 | 2 / 10 | 18 / 244 | 12 / 132 | 44 | 527 | 476 |
| gpu-and-ai | - | 2 / 4 | 5 / 451 | 2 / 46 | 9 | 501 | 106 |
| startup-hangs-and-crashes | 31 / 214 | 22 / 71 | 9 / 40 | 14 / 105 | 76 | 430 | 1617 |
| other | 7 / 35 | 30 / 48 | 4 / 64 | 8 / 117 | 49 | 264 | 788 |
| docker-socket-and-host-gateway | 5 / 72 | 2 / 2 | 3 / 39 | 9 / 121 | 19 | 234 | 326 |
| security-enterprise-licensing-and-policy | - | 1 / 2 | 6 / 184 | 4 / 33 | 11 | 219 | 274 |
| file-permissions-ownership-and-inotify | 8 / 68 | 5 / 47 | 3 / 27 | 3 / 47 | 19 | 189 | 511 |
| windows-wsl-specific | - | 2 / 12 | - | 15 / 173 | 17 | 185 | 347 |
| dns-vpn-proxy-ca-and-mtu | 9 / 56 | 4 / 13 | 5 / 31 | 13 / 69 | 31 | 169 | 630 |
| file-sharing-and-bind-mount-performance | 5 / 21 | 8 / 67 | 6 / 63 | 2 / 15 | 21 | 166 | 443 |
| x86-emulation-and-multiarch | 10 / 72 | 3 / 14 | 5 / 27 | 3 / 39 | 21 | 152 | 309 |
| ide-and-tool-compatibility | - | - | 3 / 66 | 6 / 59 | 9 | 125 | 151 |
| upgrade-regressions | 5 / 29 | 2 / 0 | 6 / 69 | 2 / 12 | 15 | 110 | 294 |
| disk-growth-and-space-reclaim | - | 2 / 1 | 3 / 54 | 4 / 37 | 9 | 92 | 231 |
| idle-memory-cpu-and-battery | 2 / 26 | 1 / 7 | 2 / 29 | - | 5 | 62 | 80 |
| build-and-buildkit | 1 / 10 | 1 / 0 | 1 / 17 | 3 / 34 | 6 | 61 | 62 |
| NEW: file-descriptor-and-ulimit-exhaustion | - | - | 3 / 41 | 1 / 7 | 4 | 48 | 130 |
| compose | 1 / 6 | - | 1 / 14 | - | 2 | 20 | 12 |
| vm-memory-ceiling-and-ballooning | 2 / 18 | - | - | - | 2 | 18 | 7 |
| time-sync-and-clock-drift | 1 / 5 | - | - | - | 1 | 5 | 18 |
| data-loss-and-durability | 1 / 0 | 1 / 1 | - | - | 2 | 1 | 70 |
{'colima': [125, 1059, 2398], 'ALL': [500, 6796, 9165], 'lima': [125, 511, 2306], 'orbstack': [125, 3840, 2252], 'rancher': [125, 1386, 2209]}

Totals (500 issues): 6,796 reactions, 9,165 comments. By repo: colima 125 issues / 1,059 reactions / 2,398 comments; lima 125 / 511 / 2,306; orbstack 125 / 3,840 / 2,252; rancher-desktop 125 / 1,386 / 2,209.

Reading the table. By reactions the top is feature demand (guest OS and hardware features, other runtimes, Kubernetes, GPU and AI). By comments (the better pain signal) the top is: startup-hangs-and-crashes (1,617 comments over 76 issues), networking-and-published-ports (1,263), dns-vpn-proxy-ca-and-mtu (630), file-permissions-ownership-and-inotify (511), lifecycle-autostart-config-and-app-ux (476), file-sharing-and-bind-mount-performance (443), kubernetes (412). The most-discussed single bug in the sample is the Colima NodeJS hot-reload issue (#261, 143 comments, inotify on bind mounts).

## 2. Top 8 categories (by summed reactions, excluding "other"): the most-reacted issues

Format: number, title, reactions / comments, what the user hit.

### 2.1 NEW: general-vm-guest-os-and-hardware-features (27 issues, 918 reactions; Lima and OrbStack only)
Mostly OrbStack/Lima as a general Linux-VM product, not containers. Included for scope awareness.
- orbstack #11 "Custom VM Image Support", 489 / 105. Wants to bring any distro image. https://github.com/orbstack/orbstack/issues/11
- orbstack #43 "USB device passthrough", 132 / 44. Wants USB devices (hardware keys, dev boards) in the guest. https://github.com/orbstack/orbstack/issues/43
- orbstack #3 "Support for GUI apps in Linux machines", 58 / 4. https://github.com/orbstack/orbstack/issues/3
- orbstack #1504 "Nested virtualization", 34 / 12. https://github.com/orbstack/orbstack/issues/1504
- orbstack #38 "Support cloud-init", 29 / 12. https://github.com/orbstack/orbstack/issues/38

### 2.2 NEW: product-scope-and-alternative-runtimes (8 issues, 915 reactions)
- orbstack #88 "Podman support", 667 / 37. Wants the Podman CLI/API as an alternative to Docker. https://github.com/orbstack/orbstack/issues/88
- colima #1335 "Support for Apple's Linux containers on macOS", 95 / 8. Wants Apple's `container` framework as a backend. https://github.com/abiosoft/colima/issues/1335
- rancher #566 "Docker-compatible CLI", 62 / 6. Wants a drop-in `docker` CLI rather than nerdctl differences. https://github.com/rancher-sandbox/rancher-desktop/issues/566
- colima #627 "Podman runtime support?", 32 / 14. https://github.com/abiosoft/colima/issues/627
- lima #3788 "Lima driver for Apple Container virtual machines", 28 / 13. https://github.com/lima-vm/lima/issues/3788

### 2.3 kubernetes (28 issues, 714 reactions; 17 of them Rancher Desktop)
- orbstack #1 "Kubernetes support", 452 / 35. The single most-wanted feature on the tracker. https://github.com/orbstack/orbstack/issues/1
- rancher #985 "Allow disabling Kubernetes", 48 / 10. Users who only want containers do not want k3s running. https://github.com/rancher-sandbox/rancher-desktop/issues/985
- rancher #1890 "Make ports for Steve configurable (9080 and 9443)", 40 / 13. Bundled k8s dashboard components take fixed host ports. https://github.com/rancher-sandbox/rancher-desktop/issues/1890
- rancher #8644 "When Kubernetes is disabled, there are always 2 failed logs in Diagnostics", 20 / 9. https://github.com/rancher-sandbox/rancher-desktop/issues/8644
- rancher #2208 "Dashboard's Download KubeConfig ... not working", 16 / 19. https://github.com/rancher-sandbox/rancher-desktop/issues/2208

### 2.4 networking-and-published-ports (65 issues, 671 reactions, 1,263 comments)
- orbstack #342 "Support for bridged networking (e.g. to Wi-Fi)", 95 / 54. VM wants its own LAN address. https://github.com/orbstack/orbstack/issues/342
- orbstack #33 "Docker bridge access (direct container IP) from macOS", 39 / 35. Cannot reach 172.17.x container IPs from the host. https://github.com/orbstack/orbstack/issues/33
- colima #583 "IPv6 localhost not supported", 41 / 11. `localhost` resolves to `::1` and nothing answers. https://github.com/abiosoft/colima/issues/583
- lima #1330 "Support port forwarding on both 127.0.0.1 and ::1", 43 / 2. Same class of problem in Lima. https://github.com/lima-vm/lima/issues/1330
- orbstack #1984 "Can't request orb.local after update macOS Tahoe", 29 / 26. Local-name resolution breaks on a macOS release. https://github.com/orbstack/orbstack/issues/1984
- Also: orbstack #814 "Expose domains to LAN" (31), lima #366 "UDP ports not forwarded to host" (23), colima #140 "Network in containers breaks under bigger network load" (21 / 47).

### 2.5 NEW: lifecycle-autostart-config-and-app-ux (44 issues, 527 reactions)
Start at login, menu bar, config handling, uninstall, logs/stats UI.
- colima #96 "Automatic start on login", 39 / 33. https://github.com/abiosoft/colima/issues/96
- orbstack #379 "Container CPU, RAM, Network, and Disk Stats", 36 / 6. https://github.com/orbstack/orbstack/issues/379
- rancher #1254 "Add Rancher Desktop to startup apps so that the app auto starts after machine boots", 30 / 15. https://github.com/rancher-sandbox/rancher-desktop/issues/1254
- orbstack #14 "Menu bar app + hide from Dock", 23 / 11. https://github.com/orbstack/orbstack/issues/14
- colima #960 "brew services start doesn't start colima", 23 / 8. https://github.com/abiosoft/colima/issues/960

### 2.6 gpu-and-ai (9 issues, 501 reactions)
- orbstack #2295 "Support for docker sandbox command (AI agent sandboxing)", 255 / 28. Wants `docker sandbox run <agent>` to run coding agents isolated. https://github.com/orbstack/orbstack/issues/2295
- orbstack #2056 "Docker MCP Gateway", 98 / 2. https://github.com/orbstack/orbstack/issues/2056
- orbstack #1818 "GPU acceleration in containers", 57 / 6. https://github.com/orbstack/orbstack/issues/1818
- rancher #3968 "CUDA support (WSL)", 37 / 15. https://github.com/rancher-sandbox/rancher-desktop/issues/3968
- orbstack #2175 "Add support for mcp_gateway and mcp_toolkit integration", 22 / 0; orbstack #2239 "Add docker model cli support", 19 / 5.

### 2.7 startup-hangs-and-crashes (76 issues, 430 reactions, 1,617 comments: the largest by comments)
- rancher #1815 "Rancher Desktop fails to start on MacOS 12.3", 49 / 30. https://github.com/rancher-sandbox/rancher-desktop/issues/1815
- colima #938 "Colima won't start - log says 'error calling fd_connect'", 27 / 43. https://github.com/abiosoft/colima/issues/938
- colima #987 "Colima hangs on macOS, cannot stop", 25 / 20. https://github.com/abiosoft/colima/issues/987
- colima #381 "Colima unable to restart on m1 after operating system restart", 20 / 27. https://github.com/abiosoft/colima/issues/381
- orbstack #568 "OrbStack Docker engine does not start automatically on Sonoma beta 6", 13 / 52. https://github.com/orbstack/orbstack/issues/568
- Pattern: 12 titles in the sample are some form of `Waiting for the essential requirement 1 of N: "ssh"` (colima #629 51 comments, #705 49, #684, #913, #411, #424; lima #1200, #18, #1293, #974, #503, #2037). The user sees a hang with no stated cause.

### 2.8 docker-socket-and-host-gateway (19 issues, 234 reactions)
- rancher #1274 "docker socket not available after sleep/wake", 54 / 68. Socket and file mounts stop working after laptop sleep; workaround is quitting and restarting the app. https://github.com/rancher-sandbox/rancher-desktop/issues/1274
- colima #997 "Can't mount docker.sock when using virtiofs", 44 / 3. Bind-mounting the socket into a container fails (guest `mkdir -p` returns "Operation not supported" instead of "File exists"). https://github.com/abiosoft/colima/issues/997
- rancher #2851 "Expose Rancher-Desktop docker daemon on tcp://0.0.0.0:2375", 32 / 0. Windows-side tools and a Gradle plugin want the TCP API. https://github.com/rancher-sandbox/rancher-desktop/issues/2851
- orbstack #281 "Option to improve Docker socket compatibility by default", 18 / 10. https://github.com/orbstack/orbstack/issues/281
- colima #958 "Colima with containerd runtime not exposing docker.sock", 15 / 19. https://github.com/abiosoft/colima/issues/958

## 2b. The remaining substantive categories (top 3 to 5 each)

### security-enterprise-licensing-and-policy (11 / 219)
- orbstack #169 "Disabling file sharing feature for isolation", 114 / 80. Wants a VM with no host file access (for example a CI runner). https://github.com/orbstack/orbstack/issues/169
- rancher #1155 "Insufficient permission to manipulate /usr/local/bin", 27 / 43. https://github.com/rancher-sandbox/rancher-desktop/issues/1155
- orbstack #2650 "FREE TIER - licensing failures", 21 / 2; #1831 "Disable license check for personal", 16 / 8; #206 "Periodic shutdowns caused by licensing failures", 0 / 27. https://github.com/orbstack/orbstack/issues/206

### file-permissions-ownership-and-inotify (19 / 189, 511 comments)
- colima #261 "NodeJS hot reload issue", 19 / 143. File watchers on bind mounts do not fire. https://github.com/abiosoft/colima/issues/261
- rancher #1209 "chown error on bind mount when trying to launch postgres via docker compose", 43 / 54. https://github.com/rancher-sandbox/rancher-desktop/issues/1209
- lima #615 "File system change events (inotify) support for mounted directories", 36 / 19. https://github.com/lima-vm/lima/issues/615
- colima #83 "Cannot chown or chmod bind mounted files/dirs", 14 / 33. https://github.com/abiosoft/colima/issues/83
- orbstack #2103 "File sync failing in 2.0.1 (StatReload)", 11 / 27 (a regression in a vendor that had solved inotify before).

### dns-vpn-proxy-ca-and-mtu (31 / 169, 630 comments)
- rancher #719 "Add option to configure registry mirrors", 25 / 6.
- colima #137 "Docker cannot pull images", 17 / 39. colima #131 "How to add trust unknown ssl authority", 0 / 55. colima #256 pulls fail in a Zscaler environment, 3 / 22.
- orbstack #2 "HTTP/SOCKS proxy support", 16 / 5; orbstack #2449 proxy variables injected into every container despite proxy being off (9 / 11).
- rancher #995 "Doesn't work on VPN / Corporate Proxy", 6 / 31; colima #392 VPN interface hosts unreachable; lima #587, #270 (Viscosity, Cisco AnyConnect).

### file-sharing-and-bind-mount-performance (21 / 166)
- lima #20 "Filesystem Sharing", 11 / 57; lima #971 default mount driver 9p/virtiofs roadmap, 7 / 22; orbstack #204 "Faster file sharing/bind mounts", 7 / 62; colima #503 "Mount using -v does not work", 14 / 42; orbstack #1275 webpack EBADF on bind mount, 14 / 30; lima #873 writable directory under a read-only directory does not work, 17 / 6.

### x86-emulation-and-multiarch (21 / 152)
- rancher #3107 "Support for running x86-64 binaries with Rosetta 2", 22 / 20; colima #962 and #999 emulated x86 containers become unreachable (16 and 14 reactions); orbstack #530 "Support for emulating AVX", 7 / 27; colima #315 enabling AVX on x86_64 VM; rancher #5755 cross-compiling amd64 on M1 broken (9 / 20); orbstack #2588 GNU tar fails on nested dirs in amd64 Rosetta machine; lima #2891 vdso DT_HASH assertion in x86 emulation; orbstack #1457 `linux/amd64/v2`/`v3` platform variants.

### windows-wsl-specific (17 / 185; 15 of them Rancher)
- rancher #255 "Support for Windows containers", 69 / 29; #1504 "Uninstall leaves WSL distros behind", 39 / 16; lima #909 "[Windows Please]", 12 / 68; rancher #6196 "Binding a WSL2 directory won't re-mount", rancher #10252 invalid bind mount config on Windows.

### disk-growth-and-space-reclaim (9 / 92)
- orbstack #29 "Impossibly large file at ~/.orbstack/data/data.img", 34 / 92. A sparse image reported at a size larger than the disk; a backup tool (Backblaze) complained. The vendor says it is intended. https://github.com/orbstack/orbstack/issues/29
- rancher #1942 "lima vmnet.stderr.log is 264GB and diffdisk ...", 18 / 22. A helper's log file plus the disk image filled the Mac (360 GB reported). https://github.com/rancher-sandbox/rancher-desktop/issues/1942
- orbstack #1331 "reserving too much disk space", 12 / 8; orbstack #242 "Option to limit disk size", 8 / 7; rancher #10739 docker.log grows with docker-proxy errors; lima #356 "Enable trimming of the diffdisk" (the image grows as images are created and deleted); lima #1410 "Improvements for limactl prune, to not delete everything".

### upgrade-regressions (15 / 110)
- orbstack #1296 (1.6.3 errors building Symfony, 24 / 13), #2455 (2.1.3 broke PHPStan parallelization, 24 / 6), #2404 (mongo crashes with exit 139 after 2.1.0), #634 (stuck on Loading after upgrade, 4 / 40); rancher #1702 (DNS broken 1.0.1 to 1.1.0), #8055 (cannot pull from internal registry after 1.16 to 1.17).

### idle-memory-cpu-and-battery (5 / 62), vm-memory-ceiling-and-ballooning (2 / 18), time-sync (1 / 5), data-loss (2)
- orbstack #2251 "high memory with no running containers" (18 / 24); colima #1142 "Resource saver mode" (17 / 2); orbstack #1842 "High CPU usage" (11 / 16); colima #1543 "High CPU usage with no running containers" (9 / 16); colima #260 "memory is not being released" (6 / 6); colima #955 "Allow configuration of Swap" (12 / 1); colima #274 "Clockdrift in the created VM" (5 / 18); colima #506 "After the update to Lima 0.14 all containers, images and volumes are gone" (0 / 20); lima #1957 "VM disk corruption with Apple Silicon" (1 / 50; vendor says fixed for vz in v0.19).

### ide-and-tool-compatibility (9 / 125), compose (2 / 20), build-and-buildkit (6 / 61)
- orbstack #105 Vagrant (43); rancher #2609 Testcontainers on Apple Silicon fails (8 / 60); rancher #576 Traefik default broken because no routable IP to the instance (11 / 19); rancher #800 devcontainers (14); rancher #1544 `pack` cannot initialise docker client (6 / 29); rancher #5092 `kind` cluster creation fails (11 / 12); rancher #3474 Visual Studio 2022 compose (9); orbstack #1295 Laravel Sail cannot run its tests on 1.6.3; rancher #8276 1.18.0 `docker build` fails with http2 errors (21 / 8); orbstack #45 start/stop a Compose stack from the GUI (14).
- Compose barely appears as a category: in these products Compose is an unmodified client, so failures show up as bind-mount, networking or startup issues instead.

## 3. NEW: not covered by UX.md G1 to G26

"Covered" below means a G-item, the section 3 journey table, or the section 5 parity checklist already names it. These are the items I could not find there. Evidence counts are from the 500-issue sample.

1. **Host sleep/wake survival of the control and socket path.** UX section 3 lists "Lid closed, network changed" (clock drift, dead VPN route, stale DNS) and points to J5 and G7, but no G-item makes "the Docker socket and published ports still work after sleep" an acceptance test, and none of the evidence is about clock or DNS: it is about the forwarded socket dying. Evidence: rancher #1274 (54 reactions, 68 comments, filed 1.0.0-beta1), rancher #1119, rancher #9839 (SSH tunnel to docker.sock dies silently after 30 to 90 minutes idle on VZ, VM still running), lima #5420 (socket forwards die with the SSH master and are never re-created), colima #460 ("dies after sleep"), orbstack #702 (Wi-Fi breaks after sleep until OrbStack quits). *Engine must:* use a transport the engine owns (vsock or a socket proxy it supervises), health-check the host-side socket and published ports on wake and re-create them without a restart, and have a "sleep 8 hours, then docker ps" test in the corpus.
2. **Staged, named startup with the reason for a hang.** G5 lists causes of not starting and G11 diagnostics, but evidence is a failure of progress reporting: 12 issues titled "Waiting for the essential requirement 1 of N: ssh" (colima #629, #705, #684, #913, #411, #424; lima #1200, #18, #1293, #974, #503, #2037), plus colima #1163, #930 (stuck "expanding disk"), orbstack #2531 "timed out waiting for VM to start". *Engine must:* not gate readiness on SSH into a general-purpose guest; define start as named stages (image check, disk, kernel, init, agent, socket) each with its own timeout and its own plain error, and show the stage that is stuck.
3. **Helper processes must not take well-known host ports or disturb the host network stack.** Evidence: lima #2176 (vznet binds port 53 on macOS 13+, breaking Cloudflare WARP), lima #4501 (hostagent binds UDP *:68 and breaks the host's DHCP renewal), orbstack #702 (Wi-Fi breakage), orbstack #529 (conflict with Surge TUN mode), rancher #1890 (fixed ports 9080 and 9443 held by the bundled Steve (Rancher dashboard backend)). G6 covers published port conflicts and G19 covers publish binding, not the engine's own listeners. *Engine must:* bind only loopback or a private interface for its own services, never port 53 or 68, take ephemeral ports, and have a coexistence test with VPN/TUN clients and DNS filters.
4. **Source IP and direct container addressing.** Evidence: orbstack #710 (every request appears to come from the host gateway, not the client; relevant when a laptop is reached over Tailscale or LAN), orbstack #33 (reach container IPs directly from macOS, 39 reactions), #342 (bridged networking, 95), #814 (expose domains to LAN, 31), #524 and #218 (static IP, VM CIDR collisions). G17 lists host networking and IPv6 only. *Engine must:* decide and state whether container IPs are routable from the host (and the subnet pool, avoiding corporate ranges), whether the client address is preserved on published ports, and what LAN exposure means (opt-in per port).
5. **Do not inject proxy settings into containers silently.** orbstack #2449 (proxy variables set in every container even with proxy off, breaking container-to-container HTTP with 502s). G7 says proxy and CA are applied to builds and pulls. *Engine must:* make container-env injection an explicit, visible, off-by-default choice with NO_PROXY for the container networks.
6. **The engine's own logs and helper output must be bounded.** rancher #1942 (a 264 GB helper stderr log plus a large disk image), rancher #10739 (docker.log grows from docker-proxy errors). G4 covers images, volumes, cache, and sparse disk but not engine logs. *Engine must:* rotate and cap every engine and helper log, and count them in the disk view.
7. **File-descriptor and ulimit exhaustion of the host-side process and in the guest.** orbstack #1253 (25 reactions, 81 comments), #2347 (the fix shipped in 2.0.1 and came back next release), #2255, rancher #713 (raise open-file limit inside the VM and containers). Not in UX.md. *Engine must:* keep host-side descriptor use bounded and observable (file watching and bind-mount proxies are the usual consumers), set high default `nofile` in the guest and containers, and report fd count in `doze doctor`.
8. **Host OS betas and OS updates as a first-class break source.** UX G5 covers "macOS too old", G7 the Local Network prompt. Evidence is about macOS too new: orbstack #1798 (Sequoia 15.4 beta: launching it crashes the host), #2562 (macOS 27 beta 2 kernel panic on container network I/O), #2697 (macOS 27 cannot start host network bridge), #568, #1984 and #1452 (orb.local resolution broken by Tahoe and Sequoia), rancher #1815 (macOS 12.3), #3777 (Ventura hangs), colima #629 and #1029 (after OS update), #1157 (local network permission lost after update). *Engine must:* run the corpus against OS betas, ship a known-incompatible-OS block that refuses to start rather than risk a host panic, and use a resolver mechanism that is not mDNS/`.local` (Doze's own TLD avoids the orb.local class).
9. **Bind-mount semantics corpus beyond speed and ownership.** G18 covers speed, ownership, case, symlinks, events. Not covered: bind-mounting a host or guest unix socket (colima #997, 44 reactions), mounting a single file (lima #130), overlapping mounts (lima #302), writable dir under a read-only dir (lima #873, 17 reactions), uid/gid wrong under virtiofs (lima #4053), chroot from a vz container (colima #1015), only chmod events delivered (colima #1244), "volumes stop syncing" after a while (orbstack #1374, #1287). *Engine must:* include these cases in the test corpus (G10) and state which are unsupported.
10. **Per-share isolation and a no-host-files mode.** orbstack #169 (114 reactions, the highest-reacted security request), #455 (individual shares per VM), #239 (location of shared directory). G19 flags containers that mount the home folder, but the engine itself mounting the whole home into the VM is the default in these products. *Engine must:* share only the paths asked for (default none outside the project), with a one-switch "no host files" mode.
11. **AI agent sandboxes as a container use case.** orbstack #2295 (255 reactions, the highest-reacted request after Podman, Custom VM and Kubernetes), #2056 MCP Gateway (98), #2175, #2239 (docker model). UX section 5 refuses "model runner and assistants" for this release but says nothing on sandboxing agents. This is a different request: a strongly isolated, quickly started container with a scoped folder, which an engine with fast wake and a share-nothing mode is well placed to serve. *Engine must:* decide explicitly whether `docker sandbox` is in or out and record it on the comparison page (G22).
12. **Alternative runtimes and Apple's own container framework.** colima #1335 (95), orbstack #88 Podman (667), lima #3788, colima #627. No item in UX.md records a position on Podman API/CLI compatibility or on Apple's `container`. *Engine must:* state it (the evidence suggests users assess this class of product partly by whether it is tied to one CLI).
13. **Telemetry-free licensing is covered by G25, but the failure mode is new evidence:** a licence or account check that stops the engine (orbstack #206 "periodic shutdowns caused by licensing failures", #2650, #1831; plus #2375 "Is OrbStack still maintained?" 16 reactions). G25 already says no account. *Engine must:* never depend on any network check to keep containers running (already implied; worth a test).
14. **Privileged-helper install edge cases.** G2 and G5 mention one password and a blocking policy. Evidence: rancher #1155 (/usr/local/bin permission), #1152 (sudoers fails if the user is not in the `staff` group), #1811 (sudo password required at start), orbstack #67 (sudoers broken when the username contains a dot), rancher #2738. *Engine must:* test install as a non-admin, non-`staff`, dotted-username, and managed Mac user, and fail with a plain message.
15. **Disk image as the user's file: apparent size and backup tools.** G4 and G20 cover sparse images and Time Machine. Evidence adds: orbstack #29 (a sparse file that `ls` shows larger than the disk made a cloud backup client report low space; 34 reactions, 92 comments). *Engine must:* show real versus apparent size in the Engine page and in the docs, and mark the image so common backup and sync clients skip it.
16. **Do not rewrite the user's config.** colima #613 "runs should never overwrite configuration on disk" and #985 "start does not honor default config, but then overwrites it". G13 is about a team config file. *Engine must:* treat user-edited config as read-only unless a command was asked to write it.
17. **Docker client/server version skew.** lima #4496 (Docker 29: containers that cannot be deleted), colima #468 (Python SDK `from_env` fails). G2 and G10 cover compatibility in general. *Engine must:* publish the Docker API version range it implements and test the newest `docker` CLI releases before they ship.
18. **Multiple isolated engines (profiles) and moving data between them.** colima #496 (move containers and data between profiles), lima #3604 (separate VMs collide on port assignments). UX.md uses "profile" only for Compose. Small cluster; decide whether more than one engine instance is supported.

Already covered, for the record (evidence supports the existing gap): IPv6 and UDP forwarding (G17), localhost-only ports (G19), host.docker.internal (G17), Rosetta and emulation badge (G14, though see item below), proxy/VPN/CA and mirrors (G7, G9, G13), compat kernel for kind and nested containers (G16), prune safety and disk growth (G4), start at login and menu bar (section 5), uninstall (J12), Testcontainers/devcontainers/IDEs (G2, G10), Kubernetes later (D10), GPU and Windows containers refused (section 5). Smaller x86 additions to G14: AVX is not available under Rosetta (orbstack #530, colima #315), Java and Node crashes under emulation (colima #723, rancher #7253, lima #2891), `linux/amd64/v2` and `v3` platform strings (orbstack #1457); the badge should explain the failure, not only the slowness.

## 4. Surprises

- **Feature requests dominate reactions; bugs dominate comments.** The top four OrbStack issues are requests for products (Podman, any distro image, Kubernetes, AI agent sandbox). The loudest pain is not in the top by reactions at all: it is the ssh-wait startup hangs and bind-mount watchers (colima #261, 143 comments).
- **Sleep is the real killer, not clock drift.** I found only one clock-drift issue in the sample (colima #274, 5 reactions: VM clock lagging after a laptop was locked overnight, about once every 10 days, root cause unknown). By contrast the forwarded docker socket dying across sleep or idle shows up in at least five issues (rancher #1274, #1119, #9839; lima #5420; colima #460), and rancher #1274 is the most-commented bug in the Rancher sample. The clock itself did not appear to be the leading problem, but I only looked at titles and the first body lines.
- **Memory never returned and idle CPU are present but small in reaction terms:** orbstack #2251 (18 reactions), colima #260 "memory is not being released" (6), colima #1543 and orbstack #1842 (CPU with no containers). Only five issues in the sample, so for these products this is a smaller complaint than for Docker Desktop. Swap configuration appears once (colima #955, 12).
- **Disk images that only grow appear less than expected as a growth complaint** (9 issues, 92 reactions); what appears more is surprise at size (orbstack #29: a sparse image that looks bigger than the disk, flagged by a backup client) and runaway logs (rancher #1942, #10739). Trimming the image is an explicit request (lima #356).
- **virtiofs quirks are real and specific:** socket bind mounts fail (colima #997), uid/gid mapping wrong (lima #4053), only chmod/attribute events for inotify (colima #1244), permission denied (colima #1258), chroot fails (colima #1015). About 33 of the 500 issues mention virtiofs in body or title (approximate; text match, includes configuration dumps). Lima's own roadmap issue was about moving the default away from reverse-sshfs (lima #971) and colima #497 notes sshfs is unmaintained.
- **The engine's own helpers break the host.** Port 53 and UDP 68 taken (lima #2176, #4501), Wi-Fi breaking until the app quits (orbstack #702), host kernel panic and crash on OS betas (orbstack #1798, #2562). A hypervisor-plus-network-helper product is judged by whether it can take down the laptop.
- **Licensing can stop the engine** (orbstack #206 "Periodic shutdowns caused by licensing failures"; #2650).
- **Bundled Kubernetes is a cost even for people who do not use it:** rancher #985 "Allow disabling Kubernetes" (48 reactions), #8644 (diagnostics fail when it is disabled), #6527 ("Error starting Kubernetes, but Kubernetes is disabled"), 17 Rancher issues in the sample.
- **Windows containers:** rancher #255 (69 reactions) and #3999: demand exists even in a Linux-VM product; UX section 5 refuses this, consistent.
- **Name resolution through `.local`/mDNS is fragile across macOS releases** (orbstack #1984, #1876, #1160, #1452; four issues, 29 reactions on the top one).
- **Lima's tracker is mostly maintainer planning and meta** (30 of its 125 are in "other": roadmaps, templates, website, logo). Its real user pain is concentrated in networking (23 issues) and startup (22).
- **On OrbStack's tracker an agent-sandbox request (255 reactions) and an MCP gateway request (98) outrank every bug report**; none of the other three trackers has the same, so this is one vendor's audience, not proof of a general pull.
