# Doze Containers: the integration plan

> **Since the repository split (2026-12):** this engine lives in [doze-dev/doze-containers](https://github.com/doze-dev/doze-containers),
> and the rest of doze in [doze-dev/doze](https://github.com/doze-dev/doze). Paths below that are not in this repository
> are doze's: the CLI (`crates/doze-cli`), the app (`apps/doze-app`), `crates/doze-os`, the app bundle
> (`xtask/src/app_*.rs`, `packaging/darwin/engine-smoke.sh`), and the containers protocol in doze's SDK
> (`crates/doze-oci`, `crates/doze-runspec`, `crates/doze-containers-proto`, `crates/doze-containers-client`, taken
> here by the tag `sdk-vX.Y.Z`). Branch names below (`containers-plan`, `containers-doze`) are from before the split;
> their history is in the archive.

Status: plan for the owner's review, 2026-12-03. Nothing here is built by this file. It turns
[INTEGRATION-MAP.md](INTEGRATION-MAP.md) (the hook points, cited below as "map §n") and the owner's decisions of
2026-12-03 into ordered work. Read with `crates/doze-containers/ARCHITECTURE.md`, [decisions/](decisions/README.md),
[STATUS.md](STATUS.md), [UX.md](UX.md) (D11-D20, T1-T8), [JOURNEYS.md](JOURNEYS.md), [PLAN.md](PLAN.md) §11, and
`docs/port/cli/{DESIGN,BACKLOG}.md`. **(inferred)** marks a conclusion drawn here and not read in code or a document;
sizes marked "est." are to be measured.

## 0. Ground rules

**Binding (owner, 2026-12-03).** Cleanup first (done, eaafe58d9). Milestone 1 is plumbing end to end; the app's pages come
after. The engine (daemon, helper, kernel, initramfs) is **bundled** in Doze.app, not fetched. macOS launch reuses PR
#204's `doze-os` launchd socket activation. The CLI noun is `doze containers …` ("engine" is `doze-engine`, the stack
runtime); M1 commands per cli/DESIGN.md §11; `doze containers stop` refuses while containers run unless `--force`;
`doze autostart` is in 1.0 and its engine-activation part is here. Linux: a root system service with a
`doze-containers` socket group (as Kiri), rootless later. Containers and stacks are peers; never below Kiri on a
measured row; only solid options; light within great UX; a stated, calculated trade is fine.

STATUS.md's "Rule for this period" (nothing outside the containers crates depends on them) is lifted for this work by
the decision above; STATUS.md is updated when W0 lands.

**Branches.**
- `containers`: all the containers work, the engine and its hooks into Doze (doze-cli, doze-os, doze-names,
  doze-doctor, xtask, workflows, packaging, the app). On 2026-12-05 it replaced the branches it began as,
  `containers-plan` (the engine alone) and `containers-doze` (the hooks, with `containers-plan` merged in), which
  W0-W9 below still name.
- Windows is separate work after the first beta, which is macOS and Linux (owner, 2026-12-05). The Windows hand-off
  (the engine inside WSL 2, milestones M1-M5) is kept as the tag `archive/containers-windows`.
- Merge order to `main`: `containers` in PR-sized pieces, the engine first (after lint-size passes and CI is green),
  then one or two work items per PR, each mergeable on its own because every new command exits 10 without an
  engine. It merges `origin/main` at least twice a week and before every PR (on 2 Dec both were level with
  `origin/main` 1619cf444 today: 0 behind, 90 ahead).

**PR #204 (`fixd-phase1`), as of 3 Dec 2026:** open, in the merge queue (`gh-readonly-queue/main/pr-204-…` exists),
**not** on `origin/main`. What it gives this work:
- `crates/doze-os/src/launchd.rs`: `activate_socket(name) -> Vec<OwnedFd>` (`launch_activate_socket`),
  `peer_uid`, `peer_pid`; non-macOS returns `Unsupported`.
- A tested pattern for a socket-activated, idle-exiting launchd job: `doze-names/src/setup/mac.rs::fixd_plist`
  (`Sockets` with `SockPathOwner`/`SockPathMode`, **`ThrottleInterval` 1**, because launchd's 10 s default delayed a
  start after an idle exit; seen on the owner's Mac 2026-11-30).
- A build id of the helper code (`doze-names/src/helper_build.rs`, hashed by `build.rs` from `doze-names/src`,
  `doze-os/src`, their manifests **and the workspace `Cargo.lock`**) so setup reinstalls a stale helper.

Only W5 (the launchd half) and W10 (names) wait for it. Everything else starts now.

## 1. The three milestones

### M1: plumbing end to end (in full below)

**Goal:** on a clean machine, the one Doze install gives a working Docker socket backed by our engine, socket
activated (nothing runs while idle), with `doze containers …` to see and manage it, `doze doctor` rows, `.doze` names
for published containers, and CI that builds, signs, weighs and tests all of it. Stacks and containers coexist; the
app shows nothing new yet (its only change is bundling and making sure activation is installed).

**Done when** (the M1 acceptance walk, each on a clean user account or VM):
1. **macOS, Doze.app (T5):** install the DMG (or `brew install --cask doze`), open Doze once. No password, no second
   download. Then `doze docker run --rm hello-world` prints its greeting; with any docker CLI the person has,
   `eval "$(doze containers shell-init)"; docker run --rm hello-world` does too. `ps` shows no `doze-containersd` 30 s
   after, and no VM after the warm window. Log out and back in: it still works.
2. **macOS, a notarised build** from `release.yml` passes Gatekeeper (`spctl -a -vv`, `stapler validate`) and boots
   the VM on an account that has never run Doze (the helper's "responsible process" under notarisation,
   doze-containers notes/HISTORY.md:308).
3. **Linux** (fresh Ubuntu 24.04 and Fedora 44, SELinux enforcing): installing Doze's packages (W6) gives
   `docker run --rm hello-world` through `/run/doze-containers/docker.sock` for a user in the group; idle shows no
   engine process.
4. **Measured:** the macOS head-to-head (`spikes/e0-containers/h2h`) rerun on the launchd-activated, bundled engine:
   no row worse than final-1201 beyond noise, and none below Kiri that was not already listed as a stated trade.
5. `doze containers` M1 commands, `-o json` (v2) goldens, exit codes; `doze doctor` engine rows; `.doze` name for a
   published container trusted over HTTPS; CI green with the new jobs; weight lines in place.

### M2: stacks and containers meet (outline, §3)

The `container` block in `doze.hcl` (E4d), mixed stacks, names for stacked containers, the stack daemon owning a
declared container's sleep; `doze get images|volumes|networks`, `doze containers config`; existing verbs taking a
container name.

### M3: the app (outline, §4)

Containers tab, Home's Containers section as a peer, the pages, the bell, ⌘K, the menu bar section, the default-Docker
offer in context, Settings › Engine with the priced warm window, cold-wake messaging (D20), and the T1-T8 walk (E11,
E11a).

## 2. Milestone 1: the work items

Order and parallelism at a glance (→ is "needs"):

| # | Item | Branch | Needs | Runs in parallel with |
|---|---|---|---|---|
| W0 | Branch, lint-size, CI green for the containers crates | both | (in progress) | everything |
| W1 | `doze-containers-client` and the proto split | plan | W0 | W2, W3, W4 |
| W2 | Engine additions for Doze (dirs, log, ops for status/top, flags) | plan | | W1, W4 |
| W3 | Default directories under Doze's home, and the dev move | plan + doze | W2 | W1 |
| W4 | Packaging: Doze.app, signing, notarisation, release build | doze | W2 (paths) | W1, W6 |
| W5 | macOS activation (launchd), install/uninstall, updates when idle | doze | **#204 merged**, W3, W4 | W6, W7 |
| W6 | Linux activation and packages | doze | W2 | W4, W5, W7 |
| W7 | `doze containers …` commands (`-o json` v2) | doze | W1 | W5, W6, W8 |
| W8 | The Docker socket and context, `doze docker`/`compose` | doze | W7 | W9 |
| W9 | `doze doctor` engine rows | doze | W1, W5/W6 | W8 |
| W10 | `.doze` names for containers | doze | **#204 merged**, W5 | W8, W9 |
| W11 | CI jobs and weight lines | doze | W0, W4 | throughout |
| W12 | Coexistence with the stack daemon, docs, the acceptance walk | doze | all | |

### W0. Branch and hygiene

- **Changes:** create `containers-doze` off `containers-plan`. Finish the lint-size split of the 38 files over 450
  lines (another agent is doing it in this tree now) and format `build/classic/{tests,tree}.rs` once they are split.
  Run the label-gated CI on `containers-plan` (`check`, `os`, `windows`, `supply-chain`, `macos`): the ten crates are
  already default members (`Cargo.toml:9`). Update STATUS.md's rule (§0).
- **Acceptance:** `cargo xtask lint-size`, `cargo fmt --check`, `cargo clippy --workspace`, `cargo deny check`,
  `cargo check --target x86_64-pc-windows-msvc` all pass; `all-green` on the branch.
- **Risk:** low. The splits touch the engine's files while W1/W2 also do; land W0 first.

### W1. The light client crate

- **Changes:**
  - `doze-oci`: a default feature `store` holding the blob store, layer reader, EROFS writer and pull client (and
    with them `doze-fs`, `sha2`, `flate2`/zlib-rs, `ruzstd`); without it only the value types (`Digest`, `Platform`,
    `Reference`, image config types) and serde.
  - `doze-containers-proto`: a default feature `guest` for the guest protocol (`guest*.rs`); `control.rs`,
    `common.rs`, `frames.rs`, `wire.rs` build without it, on `doze-oci` with `default-features = false`.
    `doze-runspec` (needed by `ContainerRequest`) depends on doze-oci's types only (its manifest says "input types
    only"), so it can follow the same switch. **(inferred)** That keeps one set of wire types instead of a second copy
    in the client.
  - New `crates/doze-containers-client`: re-exports the control types and holds the blocking client moved from
    `crates/doze-containers/src/client.rs` (138 lines, std `UnixStream`), plus: connect by run dir or socket path,
    hello and proto check (an engine too old or too new is exit 10 with the fix), the `events {since}` stream,
    stream tickets for logs, and `poll` before each read (STATUS "Found on the way": macOS 27 can lose a read
    wake-up). `dzc-test` (the engine's test client, then called `dzc`) moves onto it, so the engine's own tests exercise it.
  - Hello: rename the engine's `peer` to `client` (`doze-control`'s field; nothing has shipped), so both protocols have
    the same hello shape `{"hello":{"proto":N,"client":"cli","version":"…"}}`. The protocols stay separate
    (coordinator's proposal, adopted).
- **Acceptance:** `cargo tree -e normal -p doze-containers-client` contains no `flate2`, `zlib-rs`, `ruzstd`,
  `doze-fs`, `doze-guest`, `tokio`; the engine's 34 tests and `dzc-test` against a real engine pass on the client;
  `cargo xtask weight doze-cli` with the client linked by a stub command: est. +40-80 KB and +3-5 packages, inside
  the 9 MB / 240 line (measured and written into `docs/port/weight.md` before W7 merges).
- **Risk:** medium-low. Feature splits in `doze-oci` touch many `cfg`s; the package count is the tight number (doze
  is near 240 **(inferred from weight-limits.txt history)**). Fallback if packages do not fit: hand-written control
  types in the client with a test that round-trips them against proto's.

### W2. Engine additions Doze needs (containers crates only)

- **Changes** (each small, each with a test):
  - `--log FILE`: the daemon's own log, capped with the two-segment scheme container logs use (launchd does not
    rotate `StandardErrorPath`). Feeds `doze containers logs`.
  - The `doze top` fields (owner put them in this work; cli/DESIGN.md §7): a `stats` stream op (one agent
    `guest::Op::Stats` per interval for all containers; nothing while the VM is asleep; **not** a holder, so it never
    keeps the VM or the daemon up), `ContainerView.slept_at_ms`, `ContainerView.last_memory_bytes`.
  - `disk.reclaim {dry_run, volumes}` returning exactly what goes (reusing the Docker API's prune code in
    `docker/images.rs`, `docker/volumes.rs`, `docker/networks.rs`), for `doze containers clean`.
  - `engine.stop {exit}`: stop containers, VM, then let the daemon exit (`doze containers stop`); `engine.stop`
    without it stays `sleep --force`.
  - `--doctor --json`: the host checks `dzc-test doctor` prints today (`host.rs`), so the CLI can show them without
    linking the engine.
  - Loopback registry off by default (`--registry-port off`) until ECR (E5) needs it: 5050 is pgAdmin's default
    port **(inferred risk)**, and nothing in M1 uses it. **Removed on 2026-12-11** (the flag and the listener):
    ECR is to be served by doze-cloud itself, so nothing needed it; the engine's registry is reached only by its
    builder, inside the VM.
  - Data on APFS checked at start with a plain message (ARCHITECTURE: clones need APFS).
- **Acceptance:** unit tests per op; on macOS, with a `stats` stream open the VM still sleeps at the end of its warm
  window and the daemon still idle-exits; `--doctor --json` on macOS and both Linux kernels.
- **Risk:** low. Control protocol stays 1: additions only, nothing has shipped.

### W3. Default directories

- **Changes:** under Doze's home (`DOZE_HOME`, else `~/.doze`, as `doze_config::paths::resolve_home` and
  `doze_os::home::doze_home` resolve it), coordinator's proposal adopted:

  | | macOS | Linux (root service) |
  |---|---|---|
  | data | `<home>/containers/data` (APFS) | `/var/lib/doze-containers` (unchanged) |
  | run | `<home>/containers/run` if `<run>/engine.sock` ≤ 103 bytes, else `$TMPDIR/doze-containers-<hash of home>` | `/run/doze-containers` (unchanged) |
  | engine (daemon, helper, kernel, initramfs) | `<home>/containers/engine/<version>-<commit>/` (W5) | `/usr/lib/doze-containers` (W6) |
  | log | `<home>/containers/logs/engine.log` | journald |

  A root service cannot follow one person's `DOZE_HOME`, so Linux keeps the system paths. `doze-containersd` gets
  these as defaults on macOS when it knows the home (`--home DIR` or `DOZE_HOME`), keeping the explicit flags for
  tests. A non-default `DOZE_HOME` gets its own launchd label (`dev.doze.containers.<hash>`), so tests never touch the
  person's engine.
- **Migration from dev locations:** nothing has shipped, so no product code. `spikes/e0-containers/engine/env.sh`
  switches to the new defaults and prints the one-time move for an existing dev store
  (`~/.doze-engine-dev/data` → `~/.doze/containers/data`, a rename on the same volume, with the daemon stopped).
- **Acceptance:** the daemon starts with only `--home` on macOS; a home whose run path is too long falls back and
  says where; `env.sh` and the h2h harness run on the new layout.
- **Risk:** low.

### W4. Packaging the engine into Doze.app

**Built 2026-12-04** ([PACKAGING.md](PACKAGING.md)): the layout below plus two links in `Resources/containers` that make
it a whole asset set; the size-check risk is resolved by signing the programs once, in `containers-assets` before its
manifest is written, and never in `app-bundle` (which checks them instead); the macOS tarball, the formula, install.sh
and the cask carry the engine (D3); the engine copy (D5) is W5's, with its interface written in PACKAGING.md §4;
sizes measured in weight.md. The text below is the plan as written.

- **Layout:** `Doze.app/Contents/Helpers/doze-containersd` and `Contents/Helpers/doze-vmm` (Apple's place for helper
  tools); `Contents/Resources/containers/{Image,initramfs.cpio,manifest.json}`. A separate `doze-containersd`, not a
  hidden word of `doze`: the engine is 4.7 MB (release build, 1 Dec) and `doze` has about 400 KB of room.
- **xtask:** `cargo xtask app-bundle --containers DIR` (an asset set from `cargo xtask containers-assets`) copies them
  in, and `sign()` (`xtask/src/app_bundle.rs:244-285`) signs inside-out: `doze-vmm` with hardened runtime and
  `crates/doze-containers/vmm/ent.plist` (`com.apple.security.virtualization` only), `doze-containersd` and `doze`
  with hardened runtime and the app's empty entitlements, then the bundle. `containers-assets` takes `DOZE_SIGN_ID`
  already for the helper; under app-bundle the helper is re-signed with the product identity. The manifest's helper
  size check is updated after signing (signing changes the size) **(inferred: verify; otherwise the daemon refuses a
  signed set)**.
- **Notarisation:** every Mach-O is hardened and timestamped, so `notarise()` works unchanged **(inferred)**; the
  kernel `Image` and `initramfs.cpio` are data, sealed by the bundle signature, not signed themselves. The
  virtualization entitlement needs no provisioning profile (Lima and Kiri ship it the same way **(inferred)**).
  Acceptance 2 (§1) is the check.
- **Release build:** `release.yml` gains a `containers-guest` job on `ubuntu-24.04-arm` (native arm64, Docker present)
  running `cargo xtask containers-assets --only kernel,agent --linux aarch64,x86_64`, kernel cached by its input key;
  `app-macos` downloads it, builds the helper (`swiftc`, `--only helper`) and the daemon, then app-bundle. GitHub's
  macOS runners have no Docker, which is why the kernel is built on Linux **(inferred)**. The manifest records the
  commit, so the shipped set is reproducible from the tag.
- **Size (est.):** daemon 4.7 MB + helper 0.2 + kernel 9.6 + initramfs 1.5 ≈ 16 MB in the bundle; the DMG grows by
  roughly 8-10 MB (the kernel compresses) **(est.)**. The app binary's 20 MB line is not affected (separate files).
  New lines in W11.
- **Homebrew:** the cask's `uninstall` adds `launchctl: "dev.doze.containers"` and runs `doze containers uninstall`
  (keeping data); `zap` adds `~/.doze/containers` (zap is the person's explicit "remove everything").
- **Acceptance:** the bundle has the files above; `codesign --verify --deep --strict` passes; `codesign -d
  --entitlements -` shows the virtualization entitlement on `doze-vmm` only; acceptance 1 and 2 of §1.
- **Risk:** medium: notarising a helper that spawns a VM from a launchd agent is unrun. Do a notarised dry run early
  with the owner's Developer ID (no signing secrets in CI as of 2026-11-19, map §3.8).

### W5. macOS activation (after #204 merges)

- **Job:** a user LaunchAgent `~/Library/LaunchAgents/dev.doze.containers.plist`, bootstrapped into `gui/$UID` (no
  password): `ProgramArguments` = the engine copy's `doze-containersd --launchd --home <home> --log …`;
  `Sockets.Listener` = `<run>/engine.sock` (mode 0600); `ThrottleInterval` 1 (#204's finding); no `RunAtLoad`, no
  `KeepAlive`; **`AbandonProcessGroup` true**, because the helper must outlive the daemon and launchd otherwise kills
  the job's process group when the daemon exits **(inferred; the systemd unit's `KillMode=process` is the same
  need)**. `docker.sock` is a symlink to `engine.sock` (one accept loop serves both, decision 0004).
- **Engine:** `--launchd` takes its listener from `doze_os::launchd::activate_socket("Listener")`; this makes the
  engine depend on `doze-os` (which brings `tokio` into its tree, not into its run time: no runtime is started).
  Measure the binary delta; decision 0002 is unaffected.
- **The plist writer:** a small generic one in `doze_os::launchd` (label, program, args, one socket, throttle),
  used by the engine's job; #204's `fixd_plist` can move onto it later.
- **Engine copy and updates (J17, G12), light form:** `doze containers install` clones (APFS `clonefile`, no disk
  cost) the bundle's engine files into `<home>/containers/engine/<version>-<commit>/` and points the job there. An app
  update therefore never swaps files under a running engine (the daemon checks the asset manifest only at start, so a
  kernel replaced mid-life would be refused or mismatched). A newer bundle is activated when the engine is idle (no
  container running) or on `doze containers stop`; the previous copy is kept as the one step back. The CLI notices
  a newer bundle by comparing the manifest's version and commit.
- **Who installs it:** `doze containers install` (idempotent; `--dry-run` shows the plist); the app runs it through
  its own CLI at start (owner rule: actions via the app's CLI) so T5 holds with no step; any `doze containers`
  command repairs a missing or stale job and says so once. `doze containers uninstall` boots the job out, stops the
  VM, removes the job and the socket, keeps data unless `--delete-data` (typed confirmation, cli/DESIGN.md §8).
- **`doze autostart`'s engine part:** activation already survives a reboot (the agent loads at login). What
  autostart adds is `--wake-at-login` on the job (`RunAtLoad` plus an `engine.wake`), so containers with restart
  policy `always` come back after a reboot (today they start "with the agent, the first use after a boot").
  `doze autostart` itself is CLI backlog C10; it calls this.
- **Acceptance:** acceptance 1 and 4 of §1; `launchctl print gui/$UID/dev.doze.containers` shows the socket and no
  pid when idle; `kill -9` of the daemon mid-`docker run` → the next request starts a daemon that takes the VM over;
  an app update with a container running leaves it running and activates the new engine after it stops; macOS's
  "Background item added" notice names Doze (Developer ID) **(to check: ad hoc shows a path)**.
- **Risk:** medium. launchd activation has never been run with this engine (ARCHITECTURE "Not run"); the helper
  across logout is unverified. Do a spike first, on #204's branch, before it merges.

### W6. Linux activation and packages

**Built 2026-12-04** ([PACKAGING.md](PACKAGING.md) §8-§9): the `doze-containers` deb and rpm (nfpm, from the release's
engine tarball, which the release now carries too as `doze-containers_<v>_linux_<arch>.tar.gz`), `doze` recommending
it, built and install-tested in `linux-packages`; the engine in **`/usr/libexec/doze-containers`**, not `/usr/lib`:
Fedora's policy labels it `bin_t` itself, so no `semanage` and nothing lost at a relabel; data kept on remove, removed
on purge (deb; rpm has none); upgrades switch programs only when the engine is idle (needrestart told not to restart
it). Checked in Lima on Ubuntu 24.04 (`scenarios.sh` 31 of 31 on the package install) and Fedora 44 enforcing. The
script path's `doze containers install` is written as an interface for W7 (§9), not built. The text below is the plan
as written.

- **Units:** the built ones (`crates/doze-containers/assets/linux/doze-containers.{socket,service}`, `--inherit`,
  `KillMode=process`), socket `/run/doze-containers/docker.sock` mode 0660, group `doze-containers`.
- **Packages:** a `doze-containers` deb and rpm (nfpm, as `packaging/linux/nfpm-doze.yaml`): `/usr/lib/doze-containers/
  {doze-containersd,doze-guest}`, the units, a `sysusers.d` file for the group, postinstall enabling the socket and
  labelling `bin_t` on SELinux (the fix found on Fedora 44); `doze` recommends it (`Recommends:` in deb and rpm), so
  `apt install doze` brings the engine by default and a minimal server can leave it out.
- **Script path:** `scripts/install.sh` stays rootless for `doze`; `doze containers install` on Linux then fetches the
  same release's `doze-containers-linux-<arch>.tar.gz`, checks it against `checksums.txt` as install.sh does, and runs
  its `install.sh` under one `sudo`/`pkexec` prompt, adding the person to the group (and saying "log out and in, or
  `newgrp doze-containers`"). This is a fetch, on Linux only, through the channel `doze` itself came by: see §6, D4.
- **Release:** `linux-packages` builds the `doze-containers` package from W4's tarballs and installs both in its test
  step.
- **Acceptance:** acceptance 3 of §1; `apt remove` leaves `/var/lib/doze-containers`, `purge` removes it; Docker
  installed beside it keeps its own socket (J16, D3).
- **Risk:** low-medium: built and tested by hand in Lima (STATUS "Linux host"); packaging and the group are new.

### W7. `doze containers …` (cli/DESIGN.md §11, M1 rows)

- **Commands:** `doze containers` (alias `cs`, `-a`), `status [-w]`, `start`, `stop` (refuses while containers run
  unless `--force`; on a terminal offers to confirm), `sleep` (refused while running unless `--force`), `wake`,
  `doctor`, `logs [-f]` (the engine's own log, W2's file), `disk`, `clean [--dry-run] [--volumes]` (W2's
  `disk.reclaim`; volumes only when named, typed confirmation), `env`, `shell-init`, `default [--undo]` (W8),
  `install`/`uninstall` (W5/W6). `doze engine …` is a hidden word answering exit 2 "it is `doze containers …`".
- **Where:** `crates/doze-cli/src/cli.rs` (`Cmd::Containers`), `src/cmd/containers/` (one file per verb, under 450
  lines), engine access beside `src/stack.rs` through the W1 client. Reads never wake (principle 7): the list and
  `status` use `container.list`, `engine.status`, `disk.usage`.
- **Output:** `-o table|plain|json` on this group only, with `doze/v2` documents (`Container`, `Engine`, `List`,
  `Error` on stderr) written so backlog C1-C2 (the render trait, `wide|yaml|name`, `--query`) adopts them unchanged:
  the `View` types go in `src/render/` from the start. `--json` (v1) is not offered on new commands **(inferred:
  confirm; v1 is frozen for published commands only)**. The cold-wake line per DESIGN §5 (silent under the
  "noticeable" tier; `usually N s on this Mac` from `EngineView.wakes_in_ms`).
- **Errors:** no engine → exit 10 with `fix: doze containers install`; engine of another protocol → exit 10 with
  the fix; refusals → 9 without a terminal.
- **Swap test (T1):** the about/help text that says "without Docker" (`cli.rs:20`, `help.rs:26`, `init.rs:259`) is
  rewritten so stacks and containers read as peers; help lists `containers` beside the stack verbs.
- **Acceptance:** transcripts (plain) and v2 goldens per command against a scripted engine (control 1 frames as
  NDJSON fixtures, like the Go goldens); a smoke against the real engine in the macOS job; `tests/parity.rs` covers
  the engine ops these commands use; `status` under 15 ms warm; the weight delta measured.
- **Risk:** low. Watch out for the `release-gone-connections` branch (doze-cli, doze-daemon) when merging.

### W8. The Docker socket and context

- **Never touch the person's Docker defaults without consent** (JOURNEYS §1). `env` prints `DOCKER_HOST=unix://…`
  (and `--host` alone for scripts); `shell-init` prints the line for `eval` per shell. `install` creates a Docker
  context named `doze` (a file under `~/.docker/contexts/`, never `docker context use`) **(inferred: acceptable,
  since JOURNEYS §1 promises the `doze` context; say it in the install output)**.
- `default` (the offer, D15): on macOS one password to point `/var/run/docker.sock` at ours, through the same
  privileged-script path `doze trust` uses; it records what was there and `--undo` restores it exactly; it refuses,
  naming the holder, while another engine (Docker Desktop, Colima, OrbStack) serves that socket. On Linux it does the
  same only when no `docker.socket` unit exists. `status` reports the context and who holds the default socket.
- `doze docker …` / `doze compose …`: the person's docker if found, else pinned docker, Compose and buildx in
  `~/.doze/bin`, fetched on first use with `doze-fetch` (pinned versions and sha256), as modules are; never on PATH.
  See §6, D2: this is the one item that makes acceptance 1's `doze docker run` work on a Mac with no docker at all.
- **Acceptance:** `~/.docker/config.json` byte-identical after install, env, shell-init; `default` then `--undo`
  round-trips the socket; a Testcontainers smoke with `DOCKER_HOST` set.
- **Risk:** low (default) to medium (fetching docker binaries: licence text and update cadence).

### W9. `doze doctor` engine rows

- **Rows** (doze-doctor, each with its `fix:` line): activation installed and current (job or units present, pointing
  at an engine that exists, same version as this Doze); socket answers (`engine.status`, never wakes); asset manifest
  accepted; data on APFS and free space; virtualization available (macOS `kern.hv_support`); on Linux the host checks
  from `doze-containersd --doctor --json` (W2); who holds `/var/run/docker.sock`; the `doze` context present.
  `doze containers doctor` adds the real tests (a pull, a DNS lookup in a container, a published port).
- **Acceptance:** a transcript per failure: no activation, a job pointing at a deleted app, a foreign manifest, a
  socket held by Docker Desktop, cgroup v1 on Linux.
- **Risk:** low.

### W10. `.doze` names for containers (after #204 merges)

- **Scheme:** `name.containers.doze` for a container with published ports (D7), `<port>` forwarded to the engine's
  published listener on the Mac, with the Doze CA's certificate like any name. Stacked containers and Compose projects
  (`svc.stack.doze`, X4) are M2.
- **Who claims, and the code against the proposal:** the coordinator proposed claiming on the Doze side because the
  engine exits when idle. The code says otherwise, and §6 D1 asks the owner:
  - The engine daemon **stays while any port is published** (STATUS "Decisions"), and a name only fronts a published
    port, so the daemon's life is exactly the name's. doze-names judges liveness by pid (`Registry::open` records
    `std::process::id()`), which then fits the engine as the claimant with no new process.
  - There is no long-lived Doze-side process for someone who uses only `docker` (the app may not run; stack daemons
    exist per stack), so the Doze-side claim needs a new process, and process count is already a row behind Kiri on
    macOS (3 vs 2, STATUS "Trades chosen").
  - `registry.rs`, `claims.rs`, `pool.rs` and `listen.rs` use only std, so a `doze-names` feature `claim`
    (registry, claims, forwarding; `tokio`, `hyper`, `rustls`, `p256` optional) lets the engine claim without
    an async runtime (decision 0002).
  **Recommended:** the engine claims through `doze-names` with `default-features = false, features = ["claim"]`,
  releases on `rm`/unpublish, and parks on exit (nothing is published then).
- **Pre-wake on lookup (D20 point 3):** an entry carries an optional `wake` socket path; whichever peer answers DNS
  (netd from boot, `standby.rs`) connects to it and sends `engine.wake` without waiting. In M1 only for
  `*.containers.doze`; a connection already wakes a sleeping container, so this saves the DNS-to-connect gap only
  **(inferred: small; can move to M2 if W10 runs late)**.
- **Linux:** names stay off for the root service in M1 (the registry is one person's home); M2 with the rootless
  question.
- **Collision with #204:** both change `doze-names` (`lib.rs`, `Cargo.toml`) and #204's build id hashes all of
  `doze-names/src`, `doze-os/src` and `Cargo.lock`: every change here makes installed machines reinstall the network
  helper (a password) on update. Land W5's `doze-os` and W10's `doze-names` changes in **one** release.
- **Acceptance:** `docker run -d -p 8080:80 --name web nginx` → `curl https://web.containers.doze` answers, trusted;
  `docker rm -f web` → the name is gone; `kill -9` of the daemon → no stale entry served; a lookup of a sleeping
  container's name starts its wake (Wake event cause `dns`).
- **Risk:** medium: names and the network helper are the most sensitive shared code, and #204 is still moving.
- **Built (2026-12-08)**, `crates/doze-containers/src/engine/names.rs` and `names/rule.rs`, on doze-names' `claim`:
  the claim at `open_ports`, the release at `close_ports` (so a sleeping container keeps its name), the address of
  its own where the doze network runs (198.19.x.y, each published TCP port on the wildcard translated to the same
  port of the engine's listener), else 127.0.0.1; the front door's route to the web port (80, 8080, 3000, … or the
  only TCP port); naming: `<name>.containers.doze`, a Compose service's first replica `<svc>.<project>.containers.doze`,
  a clash or a name that is no DNS label goes without (said in the log); pre-wake: each entry carries the control
  socket, and a lookup's hello as client `dns` is `wake_early("dns")`; the doze root inside a container that asks
  (`--label dev.doze.ca=true`; doze-runspec `RunPlan::trusting`, the agent writes the bundle). Daemon flags:
  `--names-home DIR`, `--no-names`; `DOZE_ZONE=off` honoured. The owner's end-to-end run:
  `spikes/e0-containers/names/names-e2e-darwin.sh`. Not done: UDP through the name's address, a port bound to one
  address only (`-p 127.0.0.1:…`, reached through the front door only), `docker rename` (the name follows at the
  next start), stack containers (S1).

### W11. CI and weight lines

**Built 2026-12-04** ([PACKAGING.md](PACKAGING.md) §6): `containers-kernel`, `containers-guest-root` (reported until
green on GitHub's kernel), the engine in the `macos-app` job with a daemon smoke, the `doze-containers` weight line, the
asset size lines, and a guard that doze, the app, the stack daemon and doze-aws link no engine crate. The fuzz targets
below are not done.

- **Jobs** (`ci.yml`, label-gated like the rest):
  - `containers-assets` (`ubuntu-24.04-arm`): kernel (cached by key), initramfs, Linux tarballs; checks the kernel
    `.config` against `config.lock`; an asset-size line (Image, initramfs) failing on more than +5 %.
  - `containers-linux-root` (`ubuntu-24.04`, sudo, kernel 6.8, the loop-device path): `doze-guest`'s ring (b)
    `#[ignore]` tests and the engine's host life tests; an `-arm` twin when runner time allows.
  - `macos`: build the helper, `app-bundle --containers`, `codesign --verify`; a daemon smoke (start from the bundle
    with a temporary home, `engine.status`, idle exit). GitHub's Apple-silicon runners cannot run a VM
    **(inferred: nested virtualization unavailable)**, so VM tests stay on the owner's Mac and a self-hosted runner if
    one is added.
  - Fuzz: `// fuzz:parser` markers and targets for the parsers a local client reaches: the Docker API request parser
    (`doze-dockerapi`), the control codec, the OCI tar/manifest readers, the Compose reader (`xtask fuzz-check`).
- **Weight lines** (`xtask/weight-limits.txt`, reasons in `docs/port/weight.md`): `doze-containers`
  (`doze-containersd` bytes and packages; idle RSS of the daemon with the VM asleep, PLAN §4.2's ≤ 20 MB); the client's
  cost on `doze-cli` (W1) and later on the app (M3); Doze.app's bundle and DMG sizes reported per release.
- **Coordination:** `windows-kafka-ci` also edits workflows; keep the new jobs in separate blocks and merge `main`
  first.

### W12. Coexistence, docs, and the walk

- **The stack daemon and the engine coexist** in M1: no shared code path. Checks: a stack's `postgres` on 5432 and
  `docker run -p 5432:5432` on the same Mac get the port-in-use message naming the holder (G6), both directions; a
  stack's name and a container's name never collide (different labels); `doze status` and `doze containers` each show
  only their side. Declared containers are M2.
- **Docs:** STATUS.md, ARCHITECTURE.md ("standalone" becomes "bundled and activated by Doze"), the stale lines map §1
  lists (cli/proposal.md:130-135 "add-on", UX §1, HISTORY "What hooking into Doze will need"), the website's install
  pages for both sides (T1).
- **Acceptance:** the §1 walk, written up with dates and machines.

## 3. Milestone 2 (outline): the `container` block and mixed stacks (E4d)

- `doze-config`: `Kind::Container`, `Spec::Container` (`image`, `ports`, `env`, `sleep = "idle"|"never"`, J7),
  lint, references `container.<n>.url`; without an engine `doze up` says "needs Doze Containers" with
  `fix: doze containers install` (exit 10), never an unknown-block error.
- The stack daemon owns a declared container's sleep (coordinator's proposal, adopted): a `Planner` in
  `doze-engine`/`doze-daemon` whose boot is `container.create/start` with `Sleep::Never` and `stack` set, stop is
  `container.stop`; the stack's front door fronts its port, so reaper, wake order (X2) and the journal apply
  unchanged. The engine keeps sleeping plain `docker run` containers by label. Weight: the `doze` binary then links
  the client and `doze-runspec` for `ContainerRequest` (measure).
- X1: one address that works from the host and from the VM (a container reaching `module.db`); unproven, the first
  spike of M2. X3: per-service wake time shown. X4: `svc.stack.doze` claimed by the stack daemon (long-lived per stack:
  the pid model fits).
- `doze get images|volumes|networks`, `doze containers config` (needs an engine config op), existing verbs (`logs
  why url open wake sleep pin`) resolving a container name, `doze shell`. Linux names with the rootless engine.
- Compose projects as stacks (E4c) and `doze stack import` follow.
- **Done when:** the mixed-stack corpus entry (app, module, container, task) comes up, wakes in order, talks raw
  TCP both ways (PLAN §11 E4d).

## 4. Milestone 3 (outline): the app (E11, E11a)

- Data: an engine follower in `doze-desk` (no separate `doze-containers-desk` crate unless it grows; map Q6), one
  `events {since}` stream and lists from `container.list`/`image.list`/`disk.usage` (never wake), a new `Parts` flag
  into `pump`; actions through the app's CLI (W7's commands).
- Screens: `Screen::Containers` and its pages (Containers grouped by project/stack, Images, Volumes, Networks, Engine),
  the always-present tab after Home (`titlebar.rs`), Home's Containers section with the one-line quiet peer and the
  Stacks empty state restyled to match (T3), `Look` words asleep/waking with a time (G8), bell items from
  `NeedsYou` and slow wakes, ⌘K over containers, the menu bar section (Asleep/Waking/Awake).
- The default-Docker offer as one sheet on the first container run from the app (D15); Settings › Docker and
  Settings › Engine (warm window Off/5/30/60/Always, priced on this Mac).
- Cold wake (D20): pre-wake on opening the Containers tab or the menu; the waking state in lists. Activity: the bell
  plus the Engine page's recent wakes cover T6/J7's uses (coordinator's proposal; decide with the app work, after
  the doze-app wrap-up).
- **Done when:** a clean-machine walk meets T1-T5 with the swap test on Home for containers only, stacks only and both;
  the app's 20 MB line holds with the client inside.

## 5. Collisions and coordination

| In flight | Touches | What this plan does |
|---|---|---|
| PR #204 `fixd-phase1` (merge queue) and `fixd-linux-fix` | `doze-os/src/launchd.rs` (new), `doze-names` (fixd, netd, setup, build id), doze-cli, doze-daemon `settle.rs` | W5 and W10 wait for it; spike W5 on its branch meanwhile; no edits to doze-names before it lands; one release for our doze-os/doze-names changes (build id) |
| Lint-size split (this tree, now) | the engine's files | W0 lands first; W1/W2 start after |
| `origin/release-gone-connections` | doze-cli, doze-daemon | W7 merges `main` after it lands |
| doze-app wrap-up (app PLAN M3-M5) | shell/nav, library, palette, attention, tray | M1 touches only `xtask/src/app_bundle.rs` and one start-up call; all pages wait for M3 |
| doze-aws wrap-up | doze-aws, aws-* | nothing in M1; the client crate's API is kept usable from tokio (`spawn_blocking`) for E10; doze-aws's 310-package line applies when it links it |
| doze-kafka | kafka crates, CI and weight jobs | shares only workflow files |
| `windows-kafka-ci` | `.github/workflows` | new jobs in separate blocks; merge `main` before editing |

**Staying mergeable:** merge `origin/main` into both branches at least twice a week and before every PR; keep shared
crate changes additive (new modules, new features, new commands that exit 10 without an engine); each W item a
PR-sized series with its own acceptance; `Cargo.lock` conflicts resolved by `cargo update -w`, never by hand.

## 6. Decisions the owner still needs to make

| # | Question | Recommendation |
|---|---|---|
| D1 | Who claims `.doze` names for containers: the engine (through a std-only `claim` feature of doze-names) or a Doze-side process (the coordinator's proposal)? | **The engine.** Its life equals the published ports' (it stays while any is published), doze-names' pid liveness fits it, and the alternative adds a process for `docker`-only users, a row already behind Kiri (W10) |
| D2 | A docker CLI on a Mac that has none: pinned docker, Compose and buildx fetched on first `doze docker` into `~/.doze/bin`; bundled in Doze.app (est. +150 MB); or none (the person brings their own)? | **Fetched on first use**, pinned and checked, like modules: the engine stays bundled as decided, and nobody pays 150 MB who already has docker. This is the one download; it happens only when `doze docker` is typed |
| D3 | CLI-only installs on macOS (Homebrew formula, install.sh): carry the engine too (est. +8-10 MB to the tarball), or containers only with Doze.app? | **Carry it.** Headless Macs (J16) and T5 ("one installer, both capabilities") then hold for every install; without it the formula's `doze containers` can only say "install Doze.app" |
| D4 | Linux: a `doze-containers` package recommended by `doze`, and for script installs `doze containers install` fetching the matching tarball (one sudo prompt)? | **Yes.** Root is needed for the service anyway; the fetch uses the channel `doze` came by, checked against the same checksums |
| D5 | Run the engine from a versioned copy in `~/.doze/containers/engine/` (APFS clone, kept one step back) instead of from inside Doze.app? | **Yes.** An app update then never replaces the kernel or daemon under a running VM, and J17's "update when idle, one step back" comes almost free |
| D6 | The app installs the engine's activation at first launch with no question (a user LaunchAgent holding a socket; nothing runs until used)? | **Yes.** It is Doze's own socket, not Docker's defaults, which stay behind consent (W8); T5 needs it |

Adopted as proposed by the coordinator (no decision needed unless the owner overrules): default directories under
Doze's home following `DOZE_HOME` (W3; Linux keeps system paths because the service is root); the stack daemon owns a
declared container's sleep (M2); the light `doze-containers-client` crate (W1); two separate control protocols with
the same hello shape (W1); Activity as the bell plus an Engine page, decided with the app work (M3); the order client
crate and CLI, then `container` blocks, then the app.

### Owner's answers (2026-12-04)

- **D1: the engine claims the `.doze` names** (std-only `claim` feature of doze-names), as recommended.
- **D2: Doze does not provide a docker CLI.** People bring their own (Docker Desktop's, `brew install docker`, or a
  distribution package). `doze docker …` and the fetch into `~/.doze/bin` are dropped from milestone 1; `doze containers
  env`/`shell-init`/`default` work with whatever `docker` is on the PATH, and when none is found `doze containers doctor`
  and the first-use message say so with the install command for this system (W7, W8, W9).
- **D3: CLI-only macOS installs carry the engine**, as recommended.
- **D4, D5: adopted as recommended** (no objection raised): a `doze-containers` Linux package recommended by `doze`,
  `doze containers install` for script installs; the engine runs from a versioned copy in `~/.doze/containers/engine/`.
- **D6: the app installs the engine's activation silently at first launch**, as recommended; Docker's defaults stay
  behind consent.

## 7. Not verified

launchd socket activation of this engine, and the helper outliving the daemon under launchd and across logout; a
notarised helper booting a VM; the manifest's size check after re-signing; the client crate's real weight; GitHub's
runners' limits for VMs and Docker; the Doze.app and DMG size growth; macOS's background-item notice wording; the
pgAdmin port clash; every size marked est. Each has its check in the work item that depends on it.
