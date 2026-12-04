# Doze Containers: packaging (W4) and CI (W11)

Status: built on branch `containers-doze`, 2026-12-04. What the release puts where, how the engine is signed, why the
manifest stays true after signing, what notarisation needs, the interface `doze containers install` (W5) uses to copy
the engine out of an install, and what CI checks. The decisions behind it are the owner's of 2026-12-03/04
([INTEGRATION-PLAN.md](INTEGRATION-PLAN.md) §0 and §6: bundled, D3, D5). Sizes are in
[weight.md](../weight.md), "Doze Containers: the engine's lines". **(inferred)** marks what was not run.

## 1. What ships where

The engine is one **asset set**, built by `cargo xtask containers-assets --only kernel,agent,helper,daemon` (on a Mac):

| File | What | Signed |
|---|---|---|
| `doze-containersd` | the daemon (release profile) | yes: hardened runtime, no entitlements, identifier `dev.doze.containers.daemon` |
| `doze-vmm` | the VM helper (Swift) | yes: hardened runtime, `com.apple.security.virtualization` only, identifier `dev.doze.containers.vmm` |
| `Image` | Linux 6.18.58, arm64 | no: data |
| `initramfs.cpio` | the agent (`doze-guest`, static musl) | no: data |
| `manifest.json` | engine version, commit, clean or dirty, guest protocol, kernel inputs, each file's size and sha256 | no: data |

`dzc` (the test client) is not shipped. Every install carries the same set, byte for byte:

**Doze.app** (`cargo xtask app-bundle --containers DIR`, `xtask/src/app_containers.rs`):

```text
Contents/Helpers/doze-containersd
Contents/Helpers/doze-vmm
Contents/Resources/containers/Image
Contents/Resources/containers/initramfs.cpio
Contents/Resources/containers/manifest.json
Contents/Resources/containers/doze-containersd -> ../../Helpers/doze-containersd
Contents/Resources/containers/doze-vmm         -> ../../Helpers/doze-vmm
```

Programs go to `Contents/Helpers` (Apple's place for helper tools, sealed as nested code); the kernel and initramfs
to `Contents/Resources` (sealed as resources). The two relative links make `Contents/Resources/containers` one whole
asset set, which is what the daemon's `--assets` takes (its manifest check follows them) and the one directory the
engine copy (§4) is made from. Links inside a bundle that stay inside it pass `codesign --verify --deep --strict`.

**The macOS CLI-only tarball** `doze_<v>_darwin_arm64.tar.gz` (owner, D3): `doze`, `LICENSE`, `NOTICE` and
`libexec/doze-containers/{doze-containersd,doze-vmm,Image,initramfs.cpio,manifest.json}` (real files). The `doze` in
it is the one signed inside Doze.app (identifier `dev.doze.cli`, hardened runtime), so it is the notarised binary.

- **Homebrew formula**: `bin.install "doze"`, and on macOS `libexec.install "libexec/doze-containers"`, so the engine
  is at `<keg>/libexec/doze-containers` beside `<keg>/bin/doze`; its test checks the manifest is there.
- **install.sh**: on macOS also installs the set to `<dir>/../libexec/doze-containers` (`~/.local/libexec/doze-containers`
  by default), whole or not at all (staged beside it, then renamed). A running engine is never touched: it runs from its
  copy (§4).
- **Cask**: `uninstall launchctl:` adds `dev.doze.containers`; `zap` adds `~/.doze/containers` and the agent's plist.
  Running `doze containers uninstall` from the cask's `uninstall` waits for that command (W5).

Linux tarballs and packages are W6.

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
macOS tarball from the same set. GitHub's macOS runners have no Docker, which is why the kernel alone is built on Linux.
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
release identity, which the release workflow does in the job that holds it.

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
4. **Run**: the job's program is `<copy>/doze-containersd` with `--assets <copy>`; the daemon's start check applies
   to the copy as it does to any set.
5. **One step back**: keep the copy in use and the one before; remove older ones not held by a running daemon or
   helper (`<run>/daemon.lock`, `vmm.lock`).

To check in W5 **(inferred risks)**: whether the clone of an app copied from a quarantined DMG carries
`com.apple.quarantine` onto the copies, and whether Gatekeeper then assesses the bare helper when launchd starts it
(notarised: its ticket is found online by cdhash; ad hoc: refused). If so, clear the attribute on the copies after
their sha256 matched the manifest of the already-approved app.

## 5. Notarisation

- **Every Mach-O** (`doze-app`, `doze`, `doze-containersd`, `doze-vmm`) is signed with the Developer ID, the hardened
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

## 6. CI (W11)

| Job | Where | What |
|---|---|---|
| `containers-kernel` | ubuntu-24.04-arm | the kernel (cached by its inputs' key) and the agent; `.config` against `config.lock`; the asset size lines; uploads the kernel for `macos`. In `all-green` |
| `containers-guest-root` | ubuntu-24.04-arm | doze-guest's ring (b) `#[ignore]` tests as root in a privileged container (`spikes/e0-containers/guest-boot/test-linux.sh`). `continue-on-error`, not in `all-green` until it has been green on GitHub's kernel |
| `macos` | macos-latest | after the screens: the whole set signed as the app is, `app-bundle --containers`, `codesign --verify --deep --strict`, the helper's entitlement, `packaging/darwin/engine-smoke.sh` (the daemon started from the bundle: ping, version, its idle memory, idle exit; no VM) |
| `weight` | ubuntu-24.04 | the `doze-containers` line (`doze-containersd`); fails if doze, the app, the stack daemon or doze-aws links an engine crate |
| `check`, `windows`, `supply-chain` | as before | the ten containers crates are default members, so their unit tests (doze-guest's unprivileged ones included), clippy, docs, lint-size, `cargo deny` and the Windows check already run there |

**Stays manual:** anything that boots the VM (GitHub's macOS runners have no nested virtualization **(inferred,
the documented limit)**): `docker run`, published ports, sleep and wake, the head-to-head, the h2h memory rows. They
run on the owner's Mac, from a bundle's own files (§2), until a self-hosted Apple-silicon runner exists. Also manual:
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
