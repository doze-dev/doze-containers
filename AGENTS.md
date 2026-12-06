# doze-containers: notes for people and coding agents

`CLAUDE.md` imports this file; edit this one.

## What this repository is

The container engine behind doze: a Docker-compatible daemon (`doze-containersd`) that runs images in a small VM on
macOS (as root, without a VM, on Linux), sleeps when nothing uses it and wakes on the first connection. It has two
front doors: inside doze (the app and the CLI) it is simply "Containers", and on its own it is to ship as
doze-containers, a small download with a CLI and a terminal UI and no window. One engine per machine serves both; a
doze install adopts an engine that is already there. The standalone CLI is not built yet: promise no date.

- **doze-dev/doze** is the platform. It holds the SDK, the crates other repositories use by git tag `sdk-vX.Y.Z`; this
  engine takes `doze-oci`, `doze-runspec`, `doze-containers-proto`, `doze-containers-client` and `doze-fs` from it. The
  `doze containers` commands and the app's containers pages live there, and doze bundles a pinned release of this engine.
- **doze-broker** is the kafka module (binary `doze-kafka`, module key `kafka`); **doze-cloud** is the aws module
  (binary `doze-aws`, key `aws`); **doze-examples** holds the example stacks (Market, shop); **doze-registry** signs
  module releases.
- Product names in prose: doze, doze-cloud, doze-broker. Docker, Kafka and AWS are named only as what a product is
  compatible with.

## Layout

| Path | What lives there |
|---|---|
| `crates/doze-containers` | the daemon and its test client `dzc`; `vmm/` the macOS VM helper (Swift); `assets/kernel/` the guest kernel's configuration and its lock; `assets/linux/` the Linux tarball's install files |
| `crates/doze-guest` | the agent: PID 1 in the VM and the container runtime (`seccomp/` the default profile) |
| `crates/doze-dockerapi` | the Docker Engine API's wire contract, no server |
| `crates/doze-oci-registry` | an OCI Distribution registry over the engine's blob store |
| `crates/doze-ext4` | the ext4 formatter for data disks (`examples/mkdisk`) |
| `crates/doze-containers-policy` | the sleep and wake state machines |
| `crates/doze-compose` | the Compose file reader (no other crate here uses it yet) |
| `xtask` | `gates`, `lint-size`, `fuzz-check`, `weight`, `containers-assets` (kernel, initramfs, helper, daemon) and the size lines |
| `tools/ci-plan` | what CI runs for a change (bun/TypeScript) |
| `.githooks` | the opt-in hooks and their test |
| `spikes/e0-containers` | the measurements behind the design; `guest-boot/test-linux.sh` runs doze-guest's root tests |
| `docs/port/containers` | plan, status, decisions, packaging |
| `packaging/linux` | the deb and rpm scripts (no CI job runs them) |

Each crate has a `NOTES.md`; the engine's design as built is `crates/doze-containers/ARCHITECTURE.md`.

## Build and check

The toolchain is pinned in `rust-toolchain.toml` (rustup installs it); `.prototools` pins `just` and `bun`.

```sh
cargo xtask gates              # fmt --check, clippy --workspace --all-targets -D warnings, lint-size, tests
cargo xtask gates --quick      # the same without the tests (stamps nothing)
just hooks                     # once per clone: the pre-commit and pre-push hooks (.githooks)
bun test tools/ci-plan         # the CI planner's rules, and its assumptions about this tree
bun tools/ci-plan/plan.ts      # what CI will run for this branch
cargo xtask weight doze-containers                      # the daemon against xtask/weight-limits.txt (Linux)
cargo xtask containers-assets --only helper,daemon      # macOS; `--only kernel,agent` needs Docker
sh spikes/e0-containers/guest-boot/test-linux.sh        # doze-guest's root tests, in a privileged container
```

A full `gates` run that passes stamps the tree it checked in `<git-dir>/doze-gates-ok`. With the hooks installed,
`pre-commit` checks the format (it never rewrites a file) and `pre-push` refuses a commit whose tree has no stamp.
`DOZE_SKIP_GATES=1 git push` bypasses it and says so: for a docs-only push; CI still runs.

Not in gates and not in CI: `cargo xtask fuzz-check` (no parser here is marked `// fuzz:parser` yet and no crate has a
fuzz target), `cargo deny` (`deny.toml` came with the split; no job runs it here), and the VM tests (the macOS engine
booting its VM needs a real Mac; GitHub's macOS runners have no nested virtualisation).

## Rules that will fail a review or CI

- Push only after `cargo xtask gates` exits 0. Afterwards `git status --short` must show only what you meant to change:
  gates can rewrite `Cargo.lock`.
- Linux differs from macOS, and most of the engine is `cfg`-split between them. Run clippy for Linux too
  (`cargo clippy --workspace --all-targets --locked -- -D warnings` on a Linux machine or VM) when you can. CI lints and
  tests on x86_64 Linux and on arm64 macOS: a test must not assume the host architecture.
- No `.rs` file over 450 lines (`cargo xtask lint-size`; it warns from 300). Clippy also denies functions over 70
  lines, `unwrap`, `expect`, `panic!` and indexing outside tests, and `unsafe` is forbidden (`Cargo.toml`, `clippy.toml`).
- Weight is a feature. The lines in `xtask/weight-limits.txt` and `xtask/containers-asset-limits.txt` move only with a
  written reason in `docs/port/weight.md` of doze-dev/doze ("Doze Containers: the engine's lines"); that file is not in
  this repository.
- A parser marked `// fuzz:parser <target>` needs that fuzz target (`cargo xtask fuzz-check`). There are none today;
  the first one must also put fuzz-check back into gates and `check.sh`.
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
which runs everything, as does the nightly run. `all-green` is the one required check. Never merge red.

## Releases

This repository has no release workflow and cuts no tags of its own today. `cargo xtask containers-assets` builds the
asset set (kernel, initramfs, helper, daemon, and the Linux tarballs with `--linux`) with a manifest; doze's release
bundles it. How doze pins and ships it: `docs/port/containers/PACKAGING.md`.

## Where to read more

- `crates/doze-containers/ARCHITECTURE.md`: the engine as built. `docs/port/containers/decisions/`: the major choices.
- `docs/port/containers/PLAN.md` and `STATUS.md`: the design, and what is built and how each piece was checked.
- `docs/port/containers/PACKAGING.md`, `INTEGRATION-MAP.md`, `INTEGRATION-PLAN.md`: how the engine fits into doze.
- `spikes/e0-containers/REPORT.md`: the measurements. `tools/ci-plan/README.md`: the CI plan's rules.
- `SECURITY.md`: how to report a vulnerability.
