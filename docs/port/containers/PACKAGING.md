# Doze Containers: packaging (W4, W6) and CI (W11)

> **Since the repository split (2026-12):** this engine lives in [doze-dev/doze-containers](https://github.com/doze-dev/doze-containers),
> and the rest of doze in [doze-dev/doze](https://github.com/doze-dev/doze). Paths below that are not in this repository
> are doze's: the CLI (`crates/doze-cli`), the app (`apps/doze-app`), `crates/doze-os`, the app bundle
> (`xtask/src/app_*.rs`, `packaging/darwin/engine-smoke.sh`), and the containers protocol in doze's SDK
> (`crates/doze-oci`, `crates/doze-runspec`, `crates/doze-containers-proto`, `crates/doze-containers-client`, taken
> here by the tag `sdk-vX.Y.Z`). Branch names below (`containers-plan`, `containers-doze`) are from before the split;
> their history is in the archive.

Status: built on branch `containers-doze`, 2026-12-04. What the release puts where, how the engine is signed, why the
manifest stays true after signing, what notarisation needs, the interface `doze containers install` (W5) uses to copy
the engine out of an install, and what CI checks; for Linux (W6, §8-§9) the `doze-containers` deb and rpm, the
release's Linux tarballs, and the interface `doze containers install` uses on a script install. The decisions
behind it are the owner's of 2026-12-03/04
([INTEGRATION-PLAN.md](INTEGRATION-PLAN.md) §0 and §6: bundled, D3, D5). Sizes are in
[weight.md](../weight.md), "Doze Containers: the engine's lines". **(inferred)** marks what was not run.

## 1. What ships where

The engine is one **asset set**, built by `cargo xtask containers-assets --only kernel,agent,helper,daemon` (on a Mac):

| File | What | Signed |
|---|---|---|
| `doze-containerd` | the daemon (release profile) | yes: hardened runtime, no entitlements, identifier `dev.doze.containers.daemon` |
| `doze-vmm` | the VM helper (Swift) | yes: hardened runtime, `com.apple.security.virtualization` only, identifier `dev.doze.containers.vmm` |
| `Image` | Linux 6.18.58, arm64 | no: data |
| `initramfs.cpio` | the agent (`doze-guest`, static musl) | no: data |
| `manifest.json` | engine version, commit, clean or dirty, guest protocol, kernel inputs, each file's size and sha256 | no: data |

`dzc-test` (the engine's test client) is never put on a PATH; a Linux install has it beside the daemon (§11). Every install carries the same set, byte for byte:

**Doze.app** (`cargo xtask app-bundle --containers DIR`, `xtask/src/app_containers.rs`):

```text
Contents/Helpers/doze-containerd
Contents/Helpers/doze-vmm
Contents/Resources/containers/Image
Contents/Resources/containers/initramfs.cpio
Contents/Resources/containers/manifest.json
Contents/Resources/containers/doze-containerd -> ../../Helpers/doze-containerd
Contents/Resources/containers/doze-vmm         -> ../../Helpers/doze-vmm
```

Programs go to `Contents/Helpers` (Apple's place for helper tools, sealed as nested code); the kernel and initramfs
to `Contents/Resources` (sealed as resources). The two relative links make `Contents/Resources/containers` one whole
asset set, which is what the daemon's `--assets` takes (its manifest check follows them) and the one directory the
engine copy (§4) is made from. Links inside a bundle that stay inside it pass `codesign --verify --deep --strict`.

**The macOS CLI-only tarball** `doze_<v>_darwin_arm64.tar.gz` (owner, D3): `doze`, `LICENSE`, `NOTICE` and
`libexec/doze-containers/{doze-containerd,doze-vmm,Image,initramfs.cpio,manifest.json}` (real files). The `doze` in
it is the one signed inside Doze.app (identifier `dev.doze.cli`, hardened runtime), so it is the notarised binary.

- **Homebrew formula**: `bin.install "doze"`, and on macOS `libexec.install "libexec/doze-containers"`, so the engine
  is at `<keg>/libexec/doze-containers` beside `<keg>/bin/doze`; its test checks the manifest is there.
- **install.sh**: on macOS also installs the set to `<dir>/../libexec/doze-containers` (`~/.local/libexec/doze-containers`
  by default), whole or not at all (staged beside it, then renamed). A running engine is never touched: it runs from its
  copy (§4).
- **Cask** (Doze.app): `uninstall` leaves the engine's job (`dev.doze.containers`): the engine runs from its own copy
  under `~/.doze`, not from the app, and it may be serving doze-containers (`dzc`) too, so removing Doze.app must not
  stop it (owner, 2026-12-08). Only `zap` (the person's explicit "remove everything") boots it out and removes
  `~/.doze/containers` and the agent's plist. `dzc uninstall` or `doze containers uninstall` removes the engine on
  purpose.
  Running `doze containers uninstall` from the cask's `uninstall` waits for that command (W5).

Linux tarballs and packages: §8.

## 2. Building it

On a Mac (Docker needed only for a kernel not yet in the cache, `target/containers-assets/kernel-<key>`):

```sh
cargo xtask containers-assets --only kernel,agent,helper,daemon       # -> target/containers-assets/<v>-<commit>[-dirty]
cargo build --profile release-app -p doze-app
cargo xtask app-bundle --no-build --containers target/containers-assets/<v>-<commit>[-dirty]   # -> target/bundle/Doze.app
```

`containers-assets` fails a set with a file over its line (`xtask/containers-asset-limits.txt`). `app-bundle` prints
the bundle's bytes.

**Release** (`.github/workflows/release.yml`): `containers-kernel` (ubuntu-24.04-arm: Docker is there and native
arm64; the kernel is cached by the key of its inputs) uploads the kernel's cache directory; `app-macos` downloads it
into `target/containers-assets/`, so `containers-assets` takes the kernel from the cache and builds the agent, the
helper and the daemon itself, signing them with the release identity; then `app-bundle --containers`, the DMG, and the
macOS tarball from the same set. Neither GitHub's macOS runners nor the build on the owner's Mac (§12) uses Docker, which is why the
kernel alone is built on Linux.
`cli` no longer makes the macOS tarball (only the binary `app-bundle --cli` takes).

## 3. Signing, and the manifest's size check

**The problem the plan flagged:** the daemon refuses an asset set whose files are not the sizes its manifest says
(`doze_containers::assets::check`), and signing changes a program's size. A helper signed again after the manifest
was written (as `app-bundle` signs `doze`) would make the bundle's set refused at start.

**The fix: the programs are signed once, by `containers-assets`, before it writes the manifest, with the identity
Doze.app is signed with (`DOZE_SIGN_ID`); nothing signs them after.** `app-bundle` copies them unchanged and checks,
rather than signs:

- before copying: every file of the set against the manifest, size **and sha256** (16 MB hashed once per build; the
  daemon only compares sizes at each start). A file signed again in place, the same size or not, is refused with
  "changed after the set was built".
- a set from a tree with uncommitted changes is refused when a Developer ID signs the bundle (a shipped set is built
  from the commit its manifest names); allowed for an ad hoc dev bundle.
- after signing the bundle, before notarising: each program passes `codesign --verify --strict`, is signed by the
  app's team (ad hoc and ad hoc, or the same Developer ID: a set built with another `DOZE_SIGN_ID` is refused), carries
  the hardened runtime, and only `doze-vmm` has the virtualization entitlement.

Why this and not "re-sign in app-bundle and rewrite the manifest": the set is then one object whose manifest is a
true record of every byte, the same in Doze.app, the Homebrew tarball and install.sh's install (a rewrite would give
the app a different helper from the tarball's, under two manifests); the manifest has one writer (xtask has no JSON
parser to edit one safely); and the daemon's check needs no change. The cost: the asset set must be built with the
release identity, which would then be on the Mac that builds the release (§12).

`containers-assets` signs with `--options runtime` always (ad hoc too, so a dev set runs as the shipped one does:
checked, the VM boots from an ad hoc hardened helper) and adds `--timestamp` with a real identity. The `doze` and
`doze-app` binaries are signed by `app-bundle` as before.

## 4. The engine copy (D5): the interface for W5

The engine never runs from inside an install: `doze containers install` copies the set into a versioned directory
and the launchd job runs it from there, so an update of Doze.app, `brew upgrade` or install.sh never replaces a
kernel or daemon under a running VM. The copy is W5's (it happens on the person's Mac, in `doze containers
install`); packaging fixes where it comes from and what it is:

1. **Where the set is**, from the running `doze` (`std::env::current_exe()`, then `canonicalize`: Homebrew's
   `bin/doze` is a link into the keg):
   - `…/X.app/Contents/MacOS/doze` (or `doze-app`) → `…/X.app/Contents/Resources/containers`
   - otherwise `<dir>/doze` → `<dir>/../libexec/doze-containers` (Homebrew's keg, install.sh's default and `--dir`)
   - no `manifest.json` there: this install carries no engine → exit 10, `fix:` installing Doze.app or the formula.
2. **Its name**: from its manifest, `<engine>-<commit, 12 hex>[-dirty]`, the name `containers-assets` gives a set.
3. **The copy**: `<home>/containers/engine/<name>/` (`<home>` as W3 resolves it). If it exists and its
   `manifest.json` is byte-identical to the source's, nothing to do. Otherwise into
   `<home>/containers/engine/.<name>.partial`, every file the manifest names plus `manifest.json`, with
   `std::fs::copy` (which follows the links in the app's directory, and on APFS makes a clone: no disk cost, mode kept;
   the signature is inside each Mach-O, so it survives), each checked against the manifest's size and sha256, then
   renamed into place.
4. **Run**: the job's program is `<copy>/doze-containerd` with `--assets <copy>`; the daemon's start check applies
   to the copy as it does to any set.
5. **One step back**: keep the copy in use and the one before; remove older ones not held by a running daemon or
   helper (`<run>/daemon.lock`, `vmm.lock`).

**The daemon's name.** It is `doze-containerd`; in a set up to engine 0.1.10 it is `doze-containersd`. The installer finds it
in a set of either name (`doze_containers_client::launchd::daemon_in`), so an upgrade and `install --previous` write the job
for the daemon that copy has. A copy of a newer set also holds the old name, as a link: another front door on the same
Mac that is not upgraded yet writes the job for the copy in use by the only name it knows, and must find it there. A set
itself (tarball, bundle, package) has the new name alone.

### The launchd job (built 2026-12-08, run on a Mac)

The job is defined once, in doze's SDK: `doze_containers_client::launchd` (the names and the plist). The one
installer both front doors share, doze-containers-cli (`dzc install`, `doze containers install`), carries it out:
`cmd/launchd_plan.rs` (install and remove as plans), `cmd/mac.rs` (observing the machine, carrying a plan out, the
engine copy and adoption, §10). This repository keeps the daemon's side: `--launchd` (`launchd::listeners`) and
`--print-launchd-job`, both taking the names from the SDK. What both rely on:

| What | Value |
|---|---|
| Label, default home (`~/.doze`) | `dev.doze.containers` (`LABEL`) |
| Label, any other home | `dev.doze.containers.<16 hex>`: FNV-1a of the home's path, the hash that names its run directory under `$TMPDIR` (`label_for`) |
| The job's file | `~/Library/LaunchAgents/<label>.plist` (`agent_file`) |
| Domain | `gui/<uid>`: the logged-in user's, no password |
| `Sockets` entry | `Listener` (`SOCKET_NAME`): one Unix stream socket at `<run>/engine.sock`, `SockPathMode` 384 (0600) |
| Docker's name | `<run>/docker.sock`, a symbolic link to `engine.sock` (relative), made by the install; one accept loop serves both |
| Program | `<copy>/doze-containerd --launchd --home <home> --run <run> --assets <copy>` |
| Keys | `ThrottleInterval` 1, `AbandonProcessGroup` true, `ProcessType` `Background`; no `RunAtLoad`, no `KeepAlive` |

`--run` is passed outright, so the path launchd listens on and the one the daemon uses are one whatever `TMPDIR`
launchd gives the job. `--launchd` takes the socket by name (`launch_activate_socket`, through `doze-os`) before the
daemon makes or opens anything; a daemon launchd did not start says so and exits 1. `doze-containerd
--print-launchd-job --home DIR [--label L] [-- FLAGS]` prints the plist and does nothing else.

**Install and remove are plans**, from what the machine has (the file absent, the same or different; the job loaded
or not; the run directory; the Docker link; something at the socket's path) to steps a person could type (`mkdir
-p`, write the file, `launchctl bootout`, `launchctl bootstrap`, `ln -s`, `rm`). A file that is written is loaded
again, a loaded job is booted out before its file changes, a loaded job whose socket is gone is loaded again, and a
leftover socket is removed before a bootstrap. The tests carry each plan out on a model that fails where launchd does
from all 42 starting states.

**Run on this Mac (2026-12-08, the owner's go-ahead)** under a throwaway home and its hashed label, with
engine/v0.1.0's released set, by doze's `tools/machine-test/containers-activation-e2e.sh`: install, a connection
starting the daemon, the Docker link, idle exit with launchd keeping the socket, a start again on the next
connection, a second install changing nothing, a newer set switched to with one step back kept, an older one kept
out, `install --previous` and forward again, uninstall, and nothing left. What launchd does that was inferred before:

- `launchctl bootout` answers before launchd has let go: a `bootstrap` of the same label straight after fails (error
  5). The installer waits until `launchctl print` no longer knows the job.
- launchd **leaves the socket's file** at bootout, and a bootstrap onto a taken path fails: the plan removes it.
- launchd makes the socket a moment after `bootstrap` answers: the installer waits for it.
- On macOS 27 launchd **starts a socket job once at bootstrap**, `RunAtLoad` false or absent (seen with `/bin/sleep`
  as the job too). The daemon then exits when idle; no VM is started.

### Names on a Mac without doze (built 2026-12-26)

`.doze` names need two jobs of root's and a resolver rule, which doze sets up where it is installed. With this download
alone `dzc` does, by the same code (doze's `doze-names` setup and `doze-doctor`, through doze-containers-cli):

- `dzc install` offers names after the engine is in place, and `dzc doctor` offers and mends them later. The first plain
  `dzc` never asks. Nobody is asked without a terminal.
- **The helper is `dzc` itself.** The setup copies the running program to `/Library/PrivilegedHelperTools` and starts it
  with `__doze-netd` and `--doze-fixd`, words `dzc` answers before anything else, as `doze` does. So the tarball has no
  new file, the manifest is unchanged, and the copy carries `dzc`'s own signature (hardened runtime, no entitlement:
  the helper makes a `utun` as root and needs none). The other way, a helper file of its own, was measured: 0.9 MB more in all
  (WEIGHT.md, 2026-12-26).
- The copy is root's and outlives an upgrade of `dzc`. A newer `dzc` replaces it only when the helper's version rose, and
  never one that an older doze on the Mac put there: the two would replace each other's in turn.
- `dzc uninstall` takes the setup away unless another program uses it (doze's docs/port/names/PLAN.md says how it is
  known). `brew uninstall` alone leaves it, as it
  leaves the engine's job: the caveats say to run `dzc uninstall` first.
- Names turned on while containers run reach them at the next list (`engine/names/renew.rs`); none is restarted.

What a person sees is in doze's docs/containers/names.md. Not yet run on a real Mac without doze.

Still not run: whether `AbandonProcessGroup` keeps the helper alive past the daemon (`launchd-machine-test.sh
--with-vm`), and a notarised helper. Clearing `com.apple.quarantine` on the copies is done by the installer after
each file matched the manifest (a set from a downloaded disk image would otherwise carry the mark onto the copies).

## 5. Notarisation

- **Every Mach-O** (`doze-app`, `doze`, `doze-containerd`, `doze-vmm`) is signed with the Developer ID, the hardened
  runtime and a secure timestamp: what the notary service requires. `notarise()` in `app_bundle.rs` is unchanged; it
  now runs after the engine's signatures are checked.
- **The kernel and the initramfs are data**: not Mach-O, not signed, sealed by the bundle's `CodeResources`. The
  initramfs holds a Linux ELF, which the notary service does not require to be signed **(inferred; the first
  notarised dry run shows it)**.
- **The virtualization entitlement** is one a Developer ID program may carry without a provisioning profile **(inferred;
  Lima and Kiri ship it so)**; it is on the helper only, and the app's entitlements stay empty.
- **The helper re-executes itself** to disclaim responsibility (`vmm.swift`, `responsibility_spawnattrs_setdisclaim`);
  under the hardened runtime ad hoc that works (the VM boots, checked). Under notarisation it is unrun
  (integration plan §1, acceptance 2; doze-containers notes/HISTORY.md:308).
- **The tarball is not notarised** (a `.tar.gz` cannot carry a ticket). Its `doze` and engine are byte-identical to the
  notarised app's, and neither Homebrew nor install.sh's `curl` sets the quarantine attribute, so Gatekeeper does not
  assess them **(inferred)**.
- **Homebrew** may rewrite Mach-O load commands on install (`fix_dynamic_linkage`) when a binary links a Homebrew
  path; ours link only system libraries, so nothing should change **(inferred: verify with the first real `brew
  install`; a changed helper would be refused by the daemon's size check, loudly)**.

No signing secrets exist yet (2026-12-04): everything above that needs a Developer ID is unrun. Do a notarised dry
run (`gh workflow run release -f dry_run=true` with the secrets set) before W5 merges.

## 6. CI (W11; on main's planned jobs since 2026-12-05)

The table is as W11 built it, when the engine lived in doze-dev/doze. Since 2026-12-24 neither repository's CI has a
macOS job: `macos-app`'s checks are doze's `cargo xtask mac-check`, and this repository's macOS checks are its own
`cargo xtask mac-check`, both run on a Mac before a push. Only doze's release uses a macOS
runner, for the signed app; this repository's release does not (§12).

| Job | Where | What |
|---|---|---|
| `containers-kernel` | ubuntu-24.04-arm | the kernel (cached by its inputs' key) and the agent; `.config` against `config.lock`; the asset size lines; uploads the kernel for `macos-app`. Planned whenever `macos-app` is, and when the agent, the engine or `xtask containers-assets` changed (`tools/ci-plan`). In `all-green` |
| `containers-guest-root` | ubuntu-24.04-arm | doze-guest's ring (b) `#[ignore]` tests as root in a privileged container (`spikes/e0-containers/guest-boot/test-linux.sh`). Gating, in `all-green` since 2026-12-08 |
| `macos-app` | macos-latest | after the screens: the whole set signed as the app is, `app-bundle --containers`, `codesign --verify --deep --strict`, the helper's entitlement, `packaging/darwin/engine-smoke.sh` (the daemon started from the bundle: ping, version, its idle memory, idle exit; no VM) |
| `weight-containers` | ubuntu-24.04 | the `doze-containers` line (`doze-containerd`), planned when the daemon's build changed. In `all-green` |
| `check` | ubuntu-24.04 | also `tools/check-containers-trees.ts`: fails if doze, the app, the stack daemon or doze-aws links an engine crate |
| `check`, `windows`, `supply-chain` | as before | the ten containers crates are default members, so their unit tests (doze-guest's unprivileged ones included), clippy, docs, lint-size, `cargo deny` and the Windows check already run there |

**Stays manual:** anything that boots the VM (GitHub's macOS runners have no nested virtualization **(inferred,
the documented limit)**): `docker run`, published ports, sleep and wake, the head-to-head, the h2h memory rows. They
run on the owner's Mac, from a bundle's own files (§2). Also manual:
the notarised dry run (§5) and the Linux host's engine life tests (W6).

## 7. Checked on 2026-12-04 (the reference Mac, macOS 27, ad hoc)

- `cargo xtask containers-assets --only kernel,agent,helper,daemon`, then `app-bundle --containers`: the layout of §1;
  `codesign --verify --deep --strict` valid; `codesign -d --entitlements -` shows the virtualization entitlement on
  `doze-vmm` and none on `doze-containersd`; both `flags=0x10002(adhoc,runtime)`.
- The engine started from the bundle's files (its own run and data directories, `--assets` the bundle's
  `Contents/Resources/containers`): the manifest check passed through the links, `docker run --rm alpine echo ok`
  printed `ok` (the VM booted from the bundle's helper), and `docker run -d -p 127.0.0.1:18089:80 nginx:alpine`
  answered on the published port.
- `engine-smoke.sh` on the bundle: ping, version, 7,904 KB resident with the VM asleep, idle exit.

## 8. Linux (W6): the engine's tarball and packages

The owner's decisions (integration plan §0 and §6, D4): on Linux the engine is a root system service started by its
socket, for the members of a `doze-containers` group (as Kiri does; rootless later); a `doze-containers` package that
the `doze` package recommends; and for script installs, `doze containers install` fetching the matching tarball (§9).

### What the release carries

| File | What |
|---|---|
| `doze-containers_<v>_linux_{amd64,arm64}.tar.gz` | `cargo xtask containers-assets --only "" --linux <x86_64\|aarch64>`'s tarball, renamed: `doze-containers/` with `doze-containerd`, `doze-guest`, `dzc-test` (static musl), `manifest.json`, `VERSION`, `install.sh`, `uninstall.sh` and the two systemd units. What a script install fetches (§9) |
| `doze-containers_<v>_{amd64,arm64}.deb`, `doze-containers-<v>-1.{x86_64,aarch64}.rpm` | made from that tarball by `packaging/linux/doze-containers-pkg.sh` (nfpm, as `doze`'s own packages), so the package and the tarball carry the same bytes under one manifest |
| `doze_<v>_*.deb`, `doze-<v>-1.*.rpm` | as before, plus `Recommends: doze-containers` (unversioned: a recommends cannot hold two versions together; `doze` checks the engine's protocol at its hello) |

All of them are in `checksums.txt` (`assemble` takes every `*.tar.gz`, `*.deb`, `*.rpm`). They are built in
`linux-packages`, natively per arch (ubuntu-22.04 and -arm, clang and llvm installed when missing): the musl build
needs no Docker and no kernel, and the job then installs the deb it made on the same machine. Its test step installs
`doze` and `doze-containers` together, checks `Recommends`, the socket enabled and listening (660, the group's) with
no engine running, runs `alpine echo ok` through the socket (reported only: a runner's kernel may lack what the engine
needs, and its `--doctor --json` is printed above it), then removes (the group stays) and purges (group and data go).

`doze-containers-pkg.sh TARBALL VERSION ARCH OUT` checks before packaging that each program's sha256 is the one its
manifest names (the daemon only compares sizes at start) and that `doze-containerd` is an ELF for ARCH, and renders
the units from the tarball's (the files `install.sh` renders) for `/usr/libexec/doze-containers` and the group.

### The package

| Path | What |
|---|---|
| `/usr/libexec/doze-containers/{doze-containerd,doze-guest,dzc-test,manifest.json,VERSION}` | the engine (its assets directory is its program's: `host::default_dirs`). `dzc-test`, the engine's test client, is not on the PATH: the maintainer scripts stop the engine with it; `doze containers` is the person's command |
| `/usr/lib/systemd/system/doze-containers.{socket,service}` | the units: `/run/doze-containers/docker.sock`, mode 0660, group `doze-containers`; `--inherit`, `KillMode=process` |
| `/usr/lib/sysusers.d/doze-containers.conf` | `g doze-containers -` |
| `/etc/needrestart/conf.d/doze-containers.conf` | a conffile: Ubuntu's needrestart must not restart the engine after an upgrade (below) |
| `/usr/share/doc/doze-containers/{LICENSE,NOTICE}` | |

**Why `/usr/libexec` and not `/usr/lib` (the plan's path): SELinux.** Fedora's policy labels `/usr/libexec(/.*)?`
`bin_t` and `/usr/lib/...` `lib_t` (checked with `matchpathcon` on Fedora 44); systemd starts a `lib_t` program as
`init_t`, which may not connect to port 443, so every pull failed (3 Dec), and a `bin_t` one as
`unconfined_service_t`. In `/usr/libexec` the label is the distribution's own rule: rpm sets it at install, it
survives a relabel, and nothing needs `semanage` (policycoreutils-python-utils, absent on the Fedora VM; without it
`install.sh` falls back to `chcon`, which a relabel undoes). The postinstall still runs `restorecon` on the directory.
Debian and Ubuntu use `/usr/libexec` too (FHS 3.0). A bonus: `/usr/bin/doze`'s `../libexec/doze-containers` is the
engine, the same rule PACKAGING §4 gives a CLI-only install on macOS.

**The maintainer scripts** (`packaging/linux/doze-containers-{preinstall,postinstall,preremove,postremove}.sh`; one
script per step for both formats, told apart by their argument):

| Step | Install | Upgrade (deb `upgrade`, rpm `$1` ≥ 2 / 1) | Remove (deb `remove`, rpm `$1` = 0) | Purge (deb only) |
|---|---|---|---|---|
| preinstall | | marks the upgrade (Debian's postinst cannot tell an upgrade from a reinstall after `remove`) | | |
| postinstall | the group (`systemd-sysusers`, else `groupadd --system`); `restorecon`; `systemctl enable` + `start` of the socket only; prints the group line | the socket left as the administrator had it; an engine with no container is stopped (`dzc-test engine stop --exit`: the next connection starts the new programs); one with containers keeps the old programs until it is idle, and says so | | |
| preremove | | nothing | stops the engine (only if something of it runs: a connection would start it), disables and stops the units, then removes what a stopped engine can leave: agent, cgroups, `inet doze_containers` and `ip doze_containers_ports`, the forward-chain rules, `dzc0`/`dz-*`, `/run/doze-containers` | |
| postremove | | nothing | `daemon-reload`; data and group kept | data (`/var/lib/doze-containers`, refused if something is mounted under it) and the group removed |

rpm has no purge: after `dnf remove` the data and the group stay (Fedora's guidelines keep groups);
`sudo rm -rf /var/lib/doze-containers && sudo groupdel doze-containers` removes them (`doze containers uninstall
--delete-data` will, §9). The package never adds anyone to the group: membership is as good as root, as the docker
group's is, so it is the person's step (`sudo usermod -aG doze-containers $USER`) or `doze containers install`'s
(§9), which asks.

**Upgrades** follow the macOS rule (an engine is updated when idle, §4): the running daemon keeps its programs (the
package manager replaces files by rename) and, with containers running, keeps the agent it started. Restarting it
under running containers would leave them with the old agent, taken over by the new daemon, so Ubuntu's needrestart
(which restarted it after `apt install` on 24.04) is told not to.

The daemon had the name `doze-containersd` up to 0.1.10. The new package replaces the unit and the file (the package
manager removes what the new version no longer has; `install.sh` removes it itself). A daemon that runs through the
upgrade does so under the old name until it is idle, so what stops an engine looks for both.

**Beside a script install:** units in `/etc/systemd/system` (what `install.sh` writes) take precedence over the
package's; the postinstall says so and names `doze containers uninstall`. Beside Docker: separate sockets, units and
tables; nothing of Docker's is touched (J16).

### Checked on 2026-12-04 (Lima, arm64, the packages built from this tree, version 0.0.1-0.0.3)

**Ubuntu 24.04, kernel 6.8 (`dzlin-old`):** `apt install ./doze_*.deb` alone installs with the recommends unmet;
`apt install` of both: group created (`systemd-sysusers`), socket enabled and active, 660 and the group's, service
inactive, no engine process, no `/var/lib/doze-containers`. As a user added to the group: `docker run --rm alpine echo
ok` printed `ok` (pulled from Docker Hub); `nginx -p 18089:80` answered 200; a user not in the group gets "permission
denied". 22 s after, no daemon and no agent. **`scenarios.sh` against the package install: 31 pass, 0 fail.**
Upgrade with no container: the engine stopped and the next run started the new program; with a container running:
the same daemon kept serving and the container ran (before the needrestart file, needrestart had restarted the
daemon); with the socket disabled by the administrator, a version change (a downgrade, the same path as an
upgrade) left it disabled. `kill -9` of the daemon with a container on a published port, then `apt remove`: the container ended, and nothing was left (files but the conffile,
units, enable link, processes, cgroup, nft tables, `dzc0`, loop devices, mounts, `/run/doze-containers`); data (107 MB)
and group kept; `apt purge`: data, group, conffile gone, dpkg state `un`. `doze` stayed installed throughout.

**Fedora 44, kernel 6.19, SELinux enforcing (`dzlin-fedora`):** `dnf install ./doze-*.rpm` alone installs with the
weak dependency missing; both together: the five files `bin_t`, the daemon `unconfined_service_t`; the same run,
published port, idle and removal checks as on Ubuntu, all as expected; data and group kept after `dnf remove`, gone
with the two commands above. rpm upgrades (old `%preun`/`%postun` run with `$1` = 1): the socket stayed enabled and a
running container's daemon unchanged; a downgrade kept an administrator's disabled socket.

Not run: the release job itself (no tag or dry run yet: whether `ubuntu-22.04`'s clang 14 builds ring for musl as the
Mac's does is **(inferred)**; the job installs clang and llvm if missing), the x86_64 packages on a real x86_64 host
(Rosetta cannot run containers, README), and the CI step's container run on GitHub's kernel.

## 9. Script installs on Linux: the interface for `doze containers install` (W7)

`scripts/install.sh` stays rootless and installs `doze` only. The engine then comes from `doze containers install`,
through the channel `doze` came by, checked against the same `checksums.txt`, with one password prompt. Built
2026-12-05 (`crates/doze-cli/src/cmd/containers/{install,install_plan,uninstall}.rs`; checked below). The CLI's
doctor looks for the engine in `/usr/libexec/doze-containers` (the package) and `/usr/local/lib/doze-containers` (a
script install). On a Linux system install the CLI speaks the control protocol on `docker.sock`: systemd holds only
that socket, and every socket of the daemon speaks both protocols (`engine.sock` exists only for a hand-started
daemon).

```text
doze containers install [--dry-run] [--from FILE]
doze containers uninstall [--delete-data] [--force] [--dry-run]
```

As built, beside the steps below: a script install is refused when the package owns the engine and the reverse
(exit 2, `DZ0106`, with the command that removes the other first); `DOZE_RELEASES_URL` points the download at a
mirror or a `file://` folder; root's script compares the copied file's sha256 itself (`sha256sum | cut`, not
`sha256sum -c --quiet`, which BSD's lacks); `uninstall` refuses while containers run unless `--force`, `-y` or a yes
(exit 9, `DZ0714`), and `--delete-data` needs the word typed or `-y --force` (exit 9, `DZ0705`). It asks the engine
which containers run even when no daemon does (the socket starts one, which the uninstall stops a moment later): the
agent keeps containers after an idle daemon exits, and its lock is root's.

1. **Already there?** The package: `dpkg-query -W -f '${Version}' doze-containers` or `rpm -q --qf '%{VERSION}'
   doze-containers`. A script install: `/usr/local/lib/doze-containers/RELEASE` (written by step 4). The same version
   as this `doze` and the socket unit enabled → only the group step (5). The package installed and a script install
   asked for → refuse (exit 2): the package owns the engine, update it the way `doze` was updated.
2. **Which file.** The version is this `doze`'s own (`doze version`), never "latest": engine and CLI match. A build
   that is not a release (no version, a dev build) refuses with the build line (`cargo xtask containers-assets --only
   "" --linux`, then `sudo doze-containers/install.sh`) unless `--from` names a tarball. The arch from `uname -m`
   (`x86_64` → `amd64`, `aarch64` → `arm64`; anything else: exit 10, no engine build for it). If `/usr/bin/doze` is
   the running `doze` and a package owns it (`dpkg -S`, `rpm -qf`), the package: `doze-containers_<v>_<arch>.deb` or
   `doze-containers-<v>-1.<x86_64|aarch64>.rpm`, so that the package manager owns the engine and updates and removes
   it. Otherwise the tarball: `doze-containers_<v>_linux_<arch>.tar.gz`.
3. **Fetch and check** from `https://github.com/doze-dev/doze/releases/download/v<v>/`: the file and `checksums.txt`
   (as `scripts/install.sh`: the line whose name is the file's; none, or another sha256 → error, nothing installed).
   Into a private temporary directory.
4. **One privileged step**, everything root does in one command: `sudo` on a terminal, else `pkexec` in a graphical
   session, directly when already root; none of them → print the exact command and exit 10. Root copies the file into
   a directory of its own and checks its sha256 again there (the person's temporary directory is writable by their
   other processes), then:

   ```sh
   sudo sh -c 'set -e; d=$(mktemp -d); trap "rm -rf \"$d\"" EXIT
     cp "$1" "$d/e.tar.gz"; echo "$2  $d/e.tar.gz" | sha256sum -c --quiet
     tar -xzf "$d/e.tar.gz" -C "$d"
     "$d/doze-containers/install.sh" --prefix /usr/local
     install -m 0755 "$d/doze-containers/uninstall.sh" /usr/local/lib/doze-containers/uninstall.sh
     echo "$3" > /usr/local/lib/doze-containers/RELEASE
     [ -z "$4" ] || usermod -aG doze-containers "$4"' sh FILE SHA256 VERSION USER_OR_EMPTY
   ```

   For a package, the middle lines are `apt-get install -y "$d/<file>.deb"` or `dnf install -y "$d/<file>.rpm"`.
   `/usr/local` because a script install must not put files where the package manager owns them; its units go to
   `/etc/systemd/system` (`install.sh`), which a later package install warns about (§8). `install.sh` labels the
   programs `bin_t` on SELinux (semanage, else chcon).
5. **The group.** Added in that same command when the person is not a member (`id -nG`; `--dry-run` says it would).
   Then: "log out and in, or run `newgrp doze-containers`", and the socket (`doze containers env`).
6. **`--dry-run`** prints the URLs, the expected sha256 and the root command, and runs nothing.
7. **Uninstall.** A package: `sudo apt-get remove doze-containers` (`purge` with `--delete-data`) or `sudo dnf remove
   doze-containers` (and the two commands of §8 with `--delete-data`). A script install: `sudo
   /usr/local/lib/doze-containers/uninstall.sh [--purge]`.
8. **Updates.** A `doze` newer than the engine's `RELEASE` or package version says so once (and `doze doctor`'s
   engine row does): `doze containers install` updates it. The running engine keeps its programs until it is idle,
   as in §8.

**Checked on 2026-12-05** (Lima `dzlin-old`, Ubuntu 24.04 arm64, kernel 6.8; `doze` built as 0.9.0 against a
stand-in release folder through `DOZE_RELEASES_URL=file://…`): `--dry-run` in text and `-o json`; an install over an
older script install (no `RELEASE`), then `RELEASE` 0.9.0, `uninstall.sh` beside the programs, the socket enabled,
the person added to the group, no temporary directory left; a second `install` says it is installed and changes
nothing; `uninstall` with a container running and no terminal refused (exit 9), `--delete-data` without the typed word
refused (exit 9), `--force` removed everything (no daemon, agent, container process, nft table, cgroup or unit) and
kept the data (2.0 GB); `--delete-data -y --force` removed the data and the group; `uninstall` with nothing installed
says so (exit 1). `status -w -o json` counted 0 → 1 → 0 across `docker run -d` and `docker stop`, and `doze
containers stop` with nothing running ended the daemon with the socket left listening. Twice a first `docker pull`
right after an install failed with the registry's name not resolving (`EAI_AGAIN`); five pulls from a cold daemon
afterwards all worked, and it was not reproduced.

**The package path, checked on 2026-12-05** (Lima `dzlin-fedora`, Fedora 44 arm64, kernel 6.19, SELinux enforcing;
both rpms made in the VM by this tree's scripts and nfpm 2.49.0, `doze` installed from its rpm so `rpm -qf
/usr/bin/doze` owns it): over an older script install, `install` refused (exit 2, `DZ0106`, the fix naming
`uninstall` first); that install had no `uninstall.sh` (a development install from before 2026-12-04), so
`uninstall` now says so before any prompt (exit 10, `DZ0411`, naming a tarball's `uninstall.sh`) instead of root's
shell failing on the missing file. Then `install` fetched `doze-containers-0.9.0-1.aarch64.rpm`, checked it, and
`dnf install` ran the package's `%post` (socket enabled, group) with the person added; the five files `bin_t`, the
daemon `unconfined_service_t`; `alpine echo` and an nginx on a published port (200) as a group member; a second
`install` changed nothing. `uninstall` with nginx running refused (exit 9), `--force` was `dnf remove`: no daemon,
agent, container, nft table or cgroup left, data (566 MB) and group kept, `doze` still installed; `--delete-data -y
--force` removed the data and the group too. Not run: the deb path (`apt-get` of the engine's package), x86_64,
and `pkexec` in a graphical session.

## 10. Who is speaking: versions, and two front doors on one machine

One engine serves a machine, and two installs can bring one: doze-containers (the standalone download, `dzc`) and
Doze (the app and `doze containers`). Each must be able to tell what it is talking to, and which of the two provides
the engine.

### What says what (checked 2026-12-07, in this tree)

| Where | What it carries | Read by |
|---|---|---|
| The control protocol's hello, each way (`{"hello":{"proto":1,"version":"X.Y.Z"}}`) | the control protocol number (`CONTROL_PROTO`) and the sender's version: the engine's in its answer | every client, before its first request (`doze-containers-client`) |
| `engine.status` (`EngineView.version`) | the engine's version | the Engine page, `status`, doctor |
| The Docker API's `/version` | `29.0.0-doze.X.Y.Z` | `docker version` |
| `manifest.json` beside the engine | `engine` (the version), `commit`, `dirty`, `guest_proto`, the kernel's inputs, each file's size and sha256 | an installer before it copies or replaces a set; the daemon at start (`assets.rs`) |
| `doze-containerd --version` (new with this section) | `doze-containerd X.Y.Z`, then `control protocol N, guest protocol M, data format F`; starts nothing | an installer or a release check holding a program it has only unpacked |

All of them give the one version, `crates/doze-containers/Cargo.toml`'s. What none of the running engine's answers
carries is the commit: the daemon is not told it at build time (no crate here has a build script, and the planner's
guard keeps it so). The commit is the manifest's, beside the program that is running; a client that needs it reads
that file. If the hello should carry it, that is a field added to the protocol in doze's SDK (additive, no new
protocol number).

The engine refuses a hello of another control protocol with a `protocol` fault that names both numbers
(`control/mod.rs`), and the client refuses an engine's hello the same way, so neither side goes on with a peer it
cannot understand. The guest protocol never reaches a client: the engine and its agent are built together, the
manifest records the number, and the daemon refuses at start a set whose agent speaks another (§3, `assets.rs`).

### The rule

1. **One engine per machine, under one home.** macOS: `~/.doze/containers/` (the copies in `engine/`, §4). Linux:
   `/usr/libexec/doze-containers` or `/usr/local/lib/doze-containers`, with `/var/lib/doze-containers` and
   `/run/doze-containers` (§8, §9). Whichever front door is installed first puts it there; the second finds it and
   adopts it: no second daemon, no second data directory, no second socket.
2. **The newer of the two provides the engine.** A front door carries one engine set (§11) and reads two manifests:
   its own set's and the installed engine's. If its own `engine` version is higher, it installs its set (when the
   engine is idle, keeping the one before: §4, point 5); if it is the same or lower, it leaves the installed engine
   alone and uses it. Nothing ever replaces an engine with an older one, and the same version is not installed twice
   (a set whose manifest is byte-identical is already there). A set from a tree with uncommitted changes
   (`"dirty": true`) is a developer's: no release carries one, and an installer does not put one over a clean set.
3. **The other front door uses that engine over the protocol**, and `CONTROL_PROTO` is the compatibility line: a
   client and an engine with the same number work together whatever their versions. The number moves only when a
   field's meaning changes; additions (a new op, a new field with a default) do not move it, so an older client
   meets a newer engine without knowing, and a newer client asking an older engine for an op it lacks gets a fault
   for that request and says which side to update, by the version in the hello **(inferred: no two versions exist
   yet to run it with)**.
4. **When the numbers differ**, the front door that sees it says so once, names both versions, and names the
   update: the older side's. It does not start a second engine beside the first.
5. **On Linux the package manager owns the engine when a package installed it** (§9, step 1): "newer" is then the
   package's version, and a script install over a package, or the reverse, is refused by name.

Points 2 and 4 are the contract for the adoption work (track P1 of the build plan); what exists today is what the
table lists, the engine copy's design (§4) and the Linux install paths (§8, §9). Nothing here has run with two
front doors on one machine yet.

## 11. The release set

What a release of this repository is (`.github/workflows/engine-release.yml`, on a tag `engine/vX.Y.Z`), file by
file, and where an installer puts each. doze's installer, Doze.app's bundle and every package rely on this layout;
change it here first. The release is at
`https://github.com/doze-dev/doze-containers/releases/download/engine/v<v>/<file>`.

| File | For |
|---|---|
| `doze-containers-<v>-darwin-arm64.tar.gz` | macOS on Apple silicon |
| `doze-containers-<v>-linux-x86_64.tar.gz`, `doze-containers-<v>-linux-arm64.tar.gz` | a Linux script install (§9) |
| `doze-containers_<v>_amd64.deb`, `doze-containers_<v>_arm64.deb` | Debian, Ubuntu |
| `doze-containers-<v>-1.x86_64.rpm`, `doze-containers-<v>-1.aarch64.rpm` | Fedora, RHEL |
| `doze-containers.rb` | the Homebrew formula for the macOS tarball (below); a release asset, in no tap |
| `SHA256SUMS` | `sha256sum`'s format, one line per file above; `sha256sum -c SHA256SUMS` (`shasum -a 256 -c` on macOS) |

No Windows build. `<v>` is `X.Y.Z`, the version in `crates/doze-containers/Cargo.toml`, which the hello,
`engine.status`, `--version` and every manifest give (§10).

### The macOS tarball

One folder, `doze-containers/`:

| Path in the tarball | What | Mode |
|---|---|---|
| `libexec/doze-containers/doze-containerd` | the daemon; signed, hardened runtime, no entitlements | 0755 |
| `libexec/doze-containers/doze-vmm` | the VM helper; signed, hardened runtime, the virtualization entitlement only | 0755 |
| `libexec/doze-containers/Image` | the guest kernel | 0644 |
| `libexec/doze-containers/initramfs.cpio` | the agent | 0644 |
| `libexec/doze-containers/manifest.json` | `engine`, `commit`, `dirty` (false in a release), `guest_proto`, the kernel's inputs, each file's size and sha256 | 0644 |
| `bin/dzc` | the product's command (`crates/dzc`, built and signed by `cargo xtask dzc`: hardened runtime, no entitlement, identifier `dev.doze.containers.dzc`) | 0755 |
| `LICENSE`, `NOTICE`, `README.md` | | 0644 |

`libexec/doze-containers` is one whole engine set (§1): the directory the daemon's `--assets` takes, the one
`cargo xtask app-bundle --containers` takes, and the one the engine copy (§4) is made from. `bin/dzc` beside
`libexec/` is the rule §4 already gives `doze`: a command finds its engine at `<its directory>/../libexec/doze-containers`.
`bin/dzc` is not named by `manifest.json`, which describes the engine alone (the set that is copied and that the
daemon checks); the tarball's line in `SHA256SUMS` covers it.

The programs are signed by `containers-assets` before the manifest is written and never after (§3). Today that is
ad hoc: no Developer ID, no notarisation (§5 says what those need).

### The Linux tarballs

As §8 describes, unchanged, under their release names: one folder `doze-containers/` with `doze-containerd`,
`doze-guest`, `dzc-test`, `manifest.json`, `VERSION`, `install.sh`, `uninstall.sh`, `doze-containers.service` and
`doze-containers.socket`. `dzc-test` at the folder's top is **the engine's test client**, which the packages'
scripts and `uninstall.sh` stop the engine with (`dzc-test ps`, `dzc-test engine stop --exit`); it is not the
product's command and no installer puts it on a PATH. The product's command is `doze-containers/bin/dzc`, as in
the macOS tarball (a static musl build, beside the engine and not in its manifest). The test client was called `dzc` and `install.sh` linked it as `<prefix>/bin/dzc`
until the name was given up: `install.sh` and `uninstall.sh` now remove that link when it is still that link,
and the old program beside the daemon.

### Where an installer puts each file

| | macOS: a person's install (Homebrew, a script) | macOS: Doze.app | Linux: deb, rpm | Linux: script install |
|---|---|---|---|---|
| The engine set as shipped | `<prefix>/libexec/doze-containers/` | `Contents/Helpers` and `Contents/Resources/containers` (§1) | `/usr/libexec/doze-containers/` | `/usr/local/lib/doze-containers/` |
| The engine that runs | a copy: `~/.doze/containers/engine/<engine>-<commit, 12 hex>/` (§4) | the same copy | the package's files | the installed files |
| `bin/dzc` | `<prefix>/bin/dzc` (Homebrew: the keg's `bin`, linked) | not bundled: Doze has `doze containers` | `/usr/bin/dzc` | `<prefix>/lib/doze-containers/bin/dzc`, linked as `<prefix>/bin/dzc` unless that name is someone else's (`install.sh` then leaves it and says so) |
| Data, run, logs | `~/.doze/containers/{data,run,logs}` | the same | `/var/lib/doze-containers`, `/run/doze-containers`, the journal | the same |
| Activation | a per-user launchd job holding the socket (track E1) | the same job | `doze-containers.socket` (systemd) | the same unit, in `/etc/systemd/system` |

`~/.doze` follows `DOZE_HOME`. Both front doors use these paths and no others, which is what lets a later install
of the other one adopt the engine that is there (§10).

### Homebrew

`packaging/homebrew/doze-containers.rb.tmpl` is the formula; the release fills in the version and the macOS
tarball's sha256 (`packaging/homebrew/render.sh`) and uploads the result as the asset `doze-containers.rb`. It is
for macOS on Apple silicon only (on Linux the engine is a root system service: the deb or the rpm). It installs
`libexec/doze-containers` whole into the keg's `libexec`, and `bin/dzc` into the keg's `bin`. Its test asks the keg's
daemon and `dzc` for `--version` and reads the manifest. Its caveats say the first `dzc` sets the engine up (the
launchd job, no password; the formula itself installs no job: storyboard cli-01, no init step), that `dzc install`
offers names (one password), `dzc install` after
`brew upgrade`, and `dzc uninstall` before removing it.

`just release-mac` (§12) installs it for real, with a Homebrew cloned for the test and none of the person's own (`packaging/homebrew/smoke.sh`), from the tarball by a `file://`
url: once as released, checking afterwards that the keg's set is still its manifest's byte for byte and its
signatures valid (§5 had this as inferred: Homebrew rewrites only programs that link its own libraries), and that
`dzc` is linked onto Homebrew's PATH, still signed, and says the release's version.

**The tap.** After a real release the workflow's `tap` job opens a pull request on `doze-dev/homebrew-tap` (it holds
doze's own `doze.rb`) with `Formula/doze-containers.rb`, as doze's release does for its formula; the owner merges it.
It needs the secret `HOMEBREW_TAP_TOKEN` here (contents and pull-requests write on the tap), which does not exist yet
(2026-12-08): without it the job says so in a warning and the run's summary and ends green, so the release is not
held back, and the formula stays the release's asset for a person to use from a tap of their own. Nothing starts the engine after `brew install` alone: activation is the first `dzc`'s (doze-containers-cli's
`mac_first.rs`, in the first SDK tag after sdk-v0.9.0), `dzc install`'s or Doze's, never the formula's.

The packages: `packaging/linux/doze-containers-pkg.sh` packages the tarball's `bin/dzc` as `/usr/bin/dzc`; the
`linux` job looks into the deb (and the rpm where the runner has `rpm`) for it, and `smoke-linux` runs it against the
engine the deb installed.

### A newer install replaces the engine and keeps one step back (owner, D5)

On macOS the engine never runs from where it was installed. An installer (Homebrew's formula, a script, Doze.app)
only puts the set down; the front door then, at install and at its first use after an update:

1. reads its own set's manifest and the manifest of the engine in use (`~/.doze/containers/engine/<name>/`);
2. if its own is newer (§10, point 2), copies it to `engine/<its name>/` (staged as `.<name>.partial`, every file
   checked against the manifest's size and sha256, then renamed: §4, point 3) and points the launchd job at it;
   the running engine goes on with its own files until it is idle, and the next start is the new one;
3. keeps the copy in use and the one before it, and removes older ones that no daemon or helper holds (§4, point 5);
4. if its own is the same or older, changes nothing.

Going back one step is pointing the job at the copy before. An engine never opens data a newer one wrote: each daemon keeps
`DATA/FORMAT` (a number) and refuses, in words, a number above its own, so a step back cannot misread the data.
The number moves only when a kept file changes meaning (`crates/doze-containers/src/dataformat.rs`). On Linux the package manager replaces the files in
place and the engine changes programs when idle (§8, "Upgrades"); the step back is the package manager's
(`apt install doze-containers=<v>`), and a script install keeps none.

Steps 1 to 4 are designed, not built: the copy is track P1's, the launchd job track E1's. What the release fixes
today is the layout above, and that every set carries the manifest those steps read.

## 12. Cutting a release

A release is cut by the owner or the coordinator, never by a pull request. GitHub builds the kernel and the Linux
files; the owner's Mac builds the macOS tarball (owner 2026-12-24: GitHub rarely has a Mac runner free).

### The steps

```sh
# 1. In a pull request: the version, in crates/{doze-containers,doze-guest,dzc}/Cargo.toml, and what changed for
#    users, in packaging/release/notes/X.Y.Z.md (it goes on the release's page). Merge it.

#    Then main checked whole on this Mac: CI has no macOS job.
cargo xtask mac-check --all

# 2. If you like, a dry run of each half. Neither publishes anything.
gh workflow run engine-release --ref main -f version=X.Y.Z -f dry_run=true     # Linux, on GitHub
just release-mac --dry-run                                                     # macOS, here

# 3. The tag, on that commit of main. This starts the workflow.
git fetch origin
git tag engine/vX.Y.Z <commit> && git push origin engine/vX.Y.Z

# 4. The macOS files, on the Mac, in a clean checkout of the tag. The build has the kernel from the workflow's `kernel`
#    job, so give that job a few minutes if the kernel changed since the last release.
git switch --detach engine/vX.Y.Z
just release-mac engine/vX.Y.Z --upload

# 5. If the workflow finished before the upload, it is red at `mac-files` and has published nothing. Go on from there
#    (step 4 prints this line with the run's number):
gh run rerun <run> --failed -R doze-dev/doze-containers
```

The release is public once `publish` is green, and not before. Until then it is a draft that only the repository's
writers see. `just release-mac engine/vX.Y.Z` without `--upload` builds and checks and sends nothing;
`--upload` afterwards sends those same files without building again.

A rerun keeps what the first run built. GitHub allows one for 30 days, and keeps the files as long. After that, start
the workflow by hand on the tag: `gh workflow run engine-release --ref engine/vX.Y.Z -f version=X.Y.Z -f dry_run=false`.

A Mac needs, once: Xcode, `gh auth login`, `rustup target add aarch64-unknown-linux-musl` in this repository, and the
release key.

### Once: the release key

```sh
ssh-keygen -t ed25519 -f ~/.ssh/doze-release -C "doze release, owner's Mac"     # give it a passphrase
echo "owner-mac namespaces=\"doze-release-mac\" $(cut -d' ' -f1,2 ~/.ssh/doze-release.pub)" >> tools/release-mac/allowed-signers
```

Then merge that line in a pull request here, and the same line in doze, doze-cloud and doze-broker. The passphrase is
the point: a program running as you, an agent included, cannot sign a release without it. To take a key back, delete
its line from main; the check reads main, so it stops working at once, for old tags too. **Until a key is on main, no
release can be published.**

### What the Mac does

`tools/release-mac/release-mac.ts` refuses unless the tree is clean, HEAD is the commit the tag names here and on
GitHub, and that commit is on origin/main. With `--upload` it also refuses when the release is already published, and
when the key is not on main. Then, in a fresh clone in a temporary folder, with a cargo home, a home and a target
folder of its own and none of the shell's variables, it runs what the workflow's macOS jobs ran: the engine set,
`verify-set.sh`, `dzc`, `darwin-tarball.sh`, `packaging/darwin/smoke.sh` and `packaging/homebrew/smoke.sh`. Two
checks are new: no program asks for a newer macOS than before (26.0 for `doze-vmm`, 11.0 for the others), and none
holds a path under the owner's home.

It leaves the tarball and `mac-build.json` in `target/release-mac/<tag>/`: the tag, the commit, the versions of the
tools, the checks that passed, and the file's size and sha256. `--upload` signs that manifest and puts everything on
the tag's draft release. It never publishes. **No VM boots**: a container on macOS from a release's files is still
checked by hand (§6).

### What GitHub does

- `kernel`, `linux` and `smoke-linux` (x86_64 and arm64; `packaging/linux/smoke.sh`): the deb is installed, the socket
  unit is enabled and listening with no engine running, the runner's own `docker` pointed at
  `/run/doze-containers/docker.sock` runs `docker run --rm hello-world` and `docker ps`, the engine says its version
  both ways (§10), `/usr/bin/dzc` reads it (`--version`, the list, `status`, `status -o json`, none naming `doze
  containers`), and it is removed and purged. Not proved: the rpm (same staged files, never installed), an upgrade,
  published ports, `dzc top`.
- `mac-files` downloads the draft once and checks it (`tools/release-mac/check.ts`): the signature, by a key on main;
  the repository, tag, version and commit; that every check is there and passed; each size and sha256; the oldest macOS
  each program runs on. Then `packaging/release/verify-mac.sh` opens the tarball: its layout, the set against its
  manifest and size lines, and its kernel, which must be this run's own byte for byte.
- `assemble` makes the formula and `SHA256SUMS`, from the files `mac-files` checked and not from the draft.
- `publish` (`tools/release-mac/publish.ts`) puts every file on the draft, takes out any it does not know, reads the
  draft back, and publishes it only if each file is the one built. A published release is never changed.
- `tap` opens the formula's pull request, after `publish`.

A pull request that changes the workflow or `packaging/` is proved by the label `engine-release-dry-run` (after a new
push, take it off and put it back). It covers the Linux half; `just release-mac --dry-run` is the macOS half.

### Who vouches for what

| | Before (GitHub's Mac runner) | Now |
|---|---|---|
| Built from the tag's commit | the workflow's log | `mac-build.json`, under the owner's signature. GitHub did not see the build and says so in the run's summary and the release's notes |
| Not changed on the way | GitHub's own artifact store | the sha256 in that signed manifest, checked before publishing |
| The kernel | built by GitHub | still built by GitHub, and compared byte for byte |
| `codesign` | ad hoc: says the file is whole, not who made it | the same |
| `SHA256SUMS`, the formula, doze's pin | sums of what was published | the same; the pin also lists `mac-build.json` and its signature |
| Attestations, cosign | none | none |

Who can push a tag or edit a draft cannot, by that alone, get a macOS file of their own published by the workflow:
they do not have the key, and the list of keys is on main, which changes only through the merge queue. What this does
not stop, before or now: someone with write access to the repository can publish a release by hand, or push a tag on a
commit whose workflow they rewrote. Only GitHub's own settings can: a rule on who may create `engine/v*` tags, and
immutable releases. Neither is on (2026-12-24).
