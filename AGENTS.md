# doze-containers: notes for people and coding agents

`CLAUDE.md` imports this file; edit this one.

## What this repository is

The container engine behind doze: a Docker-compatible daemon (`doze-containerd`) that runs images in a small VM on
macOS (as root, without a VM, on Linux), sleeps when nothing uses it and wakes on the first connection. It has two
front doors: inside doze (the app and the CLI) it is simply "Containers", and on its own it ships as
doze-containers, a small download with a CLI and a terminal UI and no window. One engine per machine serves both; a
doze install adopts an engine that is already there. The standalone command is `dzc` (`crates/dzc`): a main of a few
lines over doze's `doze-containers-cli`, the same library as `doze containers`, so it has no behaviour of its own. The
engine has a release of its own (below), and `dzc` is in every file of it.

- **doze-dev/doze** is the platform. It holds the SDK, the crates other repositories use by git tag `sdk-vX.Y.Z`; this
  engine takes `doze-oci`, `doze-oci-registry` (the OCI registry over the engine's blob store, with its `NOTES.md` and
  `tests/real-clients.sh`), `doze-runspec`, `doze-containers-proto`, `doze-containers-client` and `doze-fs` from it. The
  `doze containers` commands and the app's containers pages live there, and doze bundles a pinned release of this engine.
- **doze-broker** is the kafka module (binary `doze-kafka`, module key `kafka`); **doze-cloud** is the aws module
  (binary `doze-aws`, key `aws`); **doze-examples** holds the example stacks (Market, shop); **doze-registry** signs
  module releases.
- Product names in prose: doze, doze-cloud, doze-broker. Docker, Kafka and AWS are named only as what a product is
  compatible with.

## Layout

| Path | What lives there |
|---|---|
| `crates/doze-containers` | the daemon and its test client `dzc-test` (never put on a PATH; `dzc` is the product's command, `crates/dzc`); `vmm/` the macOS VM helper (Swift); `assets/kernel/` the guest kernel's configuration and its lock; `assets/linux/` the Linux tarball's install files |
| `crates/dzc` | `dzc`, the product's command: `doze_containers_cli::process` with `Invocation::dzc()` and this release's version. Something it lacks is a change to doze-containers-cli in doze-dev/doze and a new SDK tag, never code here |
| `crates/doze-guest` | the agent: PID 1 in the VM and the container runtime (`seccomp/` the default profile) |
| `crates/doze-dockerapi` | the Docker Engine API's wire contract, no server; `spec/` Docker's own specification (vendored, pinned) and what the router answers to each of its operations |
| `crates/doze-ext4` | the ext4 formatter for data disks (`examples/mkdisk`) |
| `crates/doze-h2` | HTTP/2 frames, HPACK and one connection's state, blocking and by hand, for the engine's relay of BuildKit's gRPC (`doze-containers/src/build/kit`), with the relay itself and gRPC messages read field by field; `fuzz/` its fuzz targets |
| `crates/doze-session` | the frames and windows of one stream between the engine and the agent, used by both; `NOTES.md` has the wire; `fuzz/` its fuzz target |
| `crates/doze-containers-policy` | the sleep and wake state machines |
| `crates/doze-compose` | the Compose file reader (no other crate here uses it yet) |
| `xtask` | `gates`, `lint-size`, `fuzz-check`, `weight`, `containers-assets` (kernel, initramfs, helper, daemon), `dzc` (the command, signed on macOS) and the size lines |
| `tools/ci-plan` | what CI runs for a change (bun/TypeScript) |
| `tools/release-mac` | the macOS files of a release: built on the owner's Mac, checked and published by the release workflow (bun). The same in doze, doze-cloud and doze-broker, apart from `recipe.ts` and its test |
| `tools/compat` | the generator of `docs/port/containers/COMPATIBILITY.md`, the Docker API compatibility page, from the specification, the router's answers and `docs/port/containers/compatibility-notes.toml` |
| `.githooks` | the opt-in hooks and their test |
| `spikes/e0-containers` | the measurements behind the design; `guest-boot/test-linux.sh` runs doze-guest's root tests |
| `docs/port/containers` | plan, status, decisions, packaging |
| `packaging` | what the release workflow runs: `release/` (the version check, a set against its manifest, the macOS tarball), `linux/` (the deb and rpm, their scripts, the smoke test), `darwin/` (the tarball's README, the smoke test), `homebrew/` (the formula's template, its renderer and smoke test). No job of ci.yml runs them |

Each crate has a `NOTES.md`; the engine's design as built is `crates/doze-containers/ARCHITECTURE.md`.

## Build and check

The toolchain is pinned in `rust-toolchain.toml` (rustup installs it); `.prototools` pins `just` and `bun`.

```sh
cargo xtask gates              # fmt --check, clippy --workspace --all-targets -D warnings, lint-size, docs, fuzz-check, tests
cargo xtask gates --quick      # the same without the tests (stamps nothing)
cargo xtask mac-check          # on a Mac: what this branch needs of what CI cannot check there (below); stamps the tree
cargo xtask mac-check --all    # the same, both parts: for `main` before a release
just hooks                     # once per clone: the pre-commit and pre-push hooks (.githooks)
bun test tools/ci-plan         # the CI planner's rules, and its assumptions about this tree
bun tools/ci-plan/plan.ts      # what CI will run for this branch
just release-mac --dry-run     # on a Mac: the macOS files a release of HEAD would have, built and checked
bun tools/compat/generate.ts   # the Docker API compatibility page (--check: is it current; check.sh runs that)
cargo xtask weight doze-containers dzc                  # the daemon and dzc against xtask/weight-limits.txt (Linux)
cargo xtask containers-assets --only agent,helper,daemon   # macOS; the kernel needs Docker
cargo xtask dzc                                         # dzc as a release carries it (signed on macOS)
sh spikes/e0-containers/guest-boot/test-linux.sh        # doze-guest's root tests, in a privileged container
```

A full `gates` run that passes stamps the tree it checked in `<git-dir>/doze-gates-ok`. With the hooks installed,
`pre-commit` checks the format (it never rewrites a file) and `pre-push` refuses a commit whose tree has no stamp.
`DOZE_SKIP_GATES=1 git push` bypasses it and says so: for a docs-only push; CI still runs.

CI has no macOS job for any event, the nightly run included (owner 2026-12-24: GitHub rarely has a Mac runner free);
nor has the release, whose macOS files are built on the owner's Mac ("Releases"). The two jobs CI had (`macos-check`: lint and tests; `macos-assets`: the agent's
initramfs, the VM helper and the daemon, held to their size lines) are the parts of `cargo xtask mac-check`, run on a Mac. It runs those the
planner names for the branch against `origin/main` (`bun tools/ci-plan/plan.ts --mac-checks`), says which it runs and
which it leaves out, and writes what passed beside the tree's hash in `<git-dir>/doze-mac-ok`. `pre-push` asks the
planner again and wants all of it there; a second run on one tree runs only what is not stamped. `DOZE_SKIP_MAC=1 git push` bypasses it, from a machine that is not a Mac: then
nothing has checked the change on macOS, so say so in the pull request. No run looks at `main` on macOS either: run
`mac-check --all` on `main` before an engine release.

Not in gates and not in CI: running the fuzz targets themselves (they need nightly and `cargo fuzz`:
`cd crates/doze-h2/fuzz && cargo +nightly fuzz run fuzz_endpoint`; gates and CI check only that each marked parser has
one), `cargo deny` (`deny.toml` came with the split; no job runs it here), and the VM tests (the macOS engine
booting its VM needs a real Mac; mac-check does not run them either).

## Rules that will fail a review or CI

- Push only after `cargo xtask gates` exits 0. Afterwards `git status --short` must show only what you meant to change:
  gates can rewrite `Cargo.lock`.
- Linux differs from macOS, and most of the engine is `cfg`-split between them. Run clippy for Linux too
  (`cargo clippy --workspace --all-targets --locked -- -D warnings` on a Linux machine or VM) when you can. CI lints and
  tests on x86_64 Linux, and mac-check on arm64 macOS: a test must not assume the host architecture.
- No `.rs` file over 1000 lines (`cargo xtask lint-size`; it warns from 700). A file holds one concept and is named
  for it, never split for its size: `more`, `extras`, `other`, `misc`, `*_more`, `*_rest`, `*_a`/`*_b` halves,
  `*_part<n>`, `*_second` and `r<n>`/`*_r<n>` fail the same lint (a bare `rest`, a REST protocol, does not); merge a
  size split back, and split only at a concept boundary. Clippy also denies functions over 70 lines, `unwrap`,
  `expect`, `panic!` and indexing outside tests, and `unsafe` is forbidden (`Cargo.toml`, `clippy.toml`).
- Weight is a feature. The lines in `xtask/weight-limits.txt` and `xtask/containers-asset-limits.txt` move only with a
  dated, written reason in `docs/port/containers/WEIGHT.md`.
- A parser marked `// fuzz:parser <target>` needs that fuzz target (`cargo xtask fuzz-check`, in gates and in
  `check.sh`). A new parser of bytes from outside is marked and gets one; `crates/doze-h2/fuzz` is the model.
- No Python for new tooling: bun/TypeScript, or xtask. The exceptions are the record: the spike scripts in
  `spikes/e0-containers/*.py`, and one `python3` line in `guest-boot/test-linux.sh`.
- The SDK is pinned by tag in `[workspace.dependencies]`, one spelling for every crate. A protocol change is made in
  doze-dev/doze, tagged there, and the tag is moved here.
- The kernel's configuration must match `crates/doze-containers/assets/kernel/config.lock` option for option; change
  both together.
- A new file outside the crates needs a rule in `tools/ci-plan/rules.ts`; until it has one, a change to it runs every
  job. A crate may not read files outside its own folder (`guard.test.ts` holds that).
- Never `git stash` in a shared checkout; use a WIP commit. Commits: an imperative subject that says what changed, a
  body that says why.
- British spelling in docs and messages. Say what a thing does not do.

## How a change lands

A pull request. The `ci` label starts CI; after each push, take it off and put it back
(`gh pr edit N --remove-label ci && gh pr edit N --add-label ci`). The `plan` job decides which jobs the change can
reach (its summary says why); `ci-all` in place of `ci` runs every job. `main` changes only through the merge queue,
which runs everything, as does the nightly run; none of it on macOS (`cargo xtask mac-check`, above). `all-green` is the one required check. Never merge red.

## Releases

A tag `engine/vX.Y.Z` on a commit of main releases the engine, which is also the standalone product doze-containers
(`.github/workflows/engine-release.yml`), with the macOS files built on the owner's Mac by `just release-mac engine/vX.Y.Z
--upload` (`docs/port/containers/PACKAGING.md` §12, the steps). It publishes the macOS arm64 tarball, the Linux x86_64 and arm64 tarballs, debs and rpms,
the Homebrew formula and `SHA256SUMS`, on a GitHub release, each with `dzc`. After a real release the workflow proposes
the formula to doze-dev/homebrew-tap with the secret `HOMEBREW_TAP_TOKEN`, and says so and skips without it.
**Pushing that tag is the owner's or the coordinator's call, never a pull request's or an agent's.**

- The version is the tag's and must be the tree's (`crates/doze-containers/Cargo.toml`, `crates/doze-guest/Cargo.toml`
  and `crates/dzc/Cargo.toml`): bump all three in a pull request first. The workflow refuses a mismatch and names the
  fix, refuses a commit that is not on main, and refuses a set built from a tree with uncommitted changes.
- A dry run publishes nothing. Linux: the label `engine-release-dry-run` on a pull request (after a new push, take it off and
  put it back), or `gh workflow run engine-release --ref main -f version=X.Y.Z -f dry_run=true`. macOS, on a Mac:
  `just release-mac --dry-run`. A change to the
  workflow or to `packaging/` needs one: ci.yml runs none of it. ci.yml answers any label but `ci` with a red
  `all-green` (it must: that check is required), so put `ci` back after the dry-run label, not before.
- Nothing is published unless the smoke jobs pass: on Linux the deb is installed, a container runs through the
  engine's socket and `dzc` reads it; on the owner's Mac the tarball is checked, its daemon answers `dzc` and the formula
  installs, but **no VM boots**, so a container on macOS is checked by hand. The macOS files must be signed by a key
  `tools/release-mac/allowed-signers` on main lists; an agent never signs or uploads them.
- The programs are signed ad hoc; there is no Developer ID or notarisation yet.

The layout of every released file, where an installer puts it, and how doze pins and ships the engine:
`docs/port/containers/PACKAGING.md` (§11 "The release set", §12 "Cutting a release", §10 for versions and the two front doors).

## Where to read more

- `crates/doze-containers/ARCHITECTURE.md`: the engine as built. `docs/port/containers/decisions/`: the major choices.
- `docs/port/containers/PLAN.md` and `STATUS.md`: the design, and what is built and how each piece was checked.
- `docs/port/containers/PACKAGING.md`, `INTEGRATION-MAP.md`, `INTEGRATION-PLAN.md`: how the engine fits into doze.
- `spikes/e0-containers/REPORT.md`: the measurements. `tools/ci-plan/README.md`: the CI plan's rules.
- `SECURITY.md`: how to report a vulnerability.
