# ci-plan: what CI runs for a change

CI does not run every job for every pull request. The `plan` job in `.github/workflows/ci.yml` reads what the change
touches and runs the jobs that change can reach; its summary shows every job and why it runs or not. The merge queue,
the nightly run and a run started by hand run everything, and so does a pull request with the `ci-all` label.

```sh
bun tools/ci-plan/plan.ts                     # what CI will run for this branch (against origin/main)
bun tools/ci-plan/plan.ts --base A --head B   # between two commits
bun tools/ci-plan/plan.ts --mac-checks        # the parts of `cargo xtask mac-check` it needs
bun tools/ci-plan/replay.ts 200               # what it would have run for the last 200 commits on main
bun test tools/ci-plan                        # the rules' tests, and the rules' assumptions checked against the tree
```

## How a change becomes a plan

Each changed file (`git diff --no-renames`, so a moved file counts at both paths) is placed by the first rule that
matches, in this order (`rules.ts`):

| Rule | Paths | Runs |
|---|---|---|
| everything | `.github/`, `xtask/`, `tools/ci-plan/`, `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `.cargo/` | every job |
| scoped | `crates/doze-containers/assets/kernel/` (the kernel's configuration and its lock) | containers-kernel |
| scoped | `crates/doze-containers/vmm/` (the VM helper's Swift source and entitlements) | macos-assets |
| scoped | `spikes/e0-containers/guest-boot/` (the guest tests' script) | containers-guest-root |
| scoped | `.githooks/` (an xtask test runs the hooks' test) | check, macos-check |
| inert | `*.md`, `docs/`, `LICENSE`, `NOTICE`, the rest of `spikes/`, `packaging/`, `crates/doze-containers/assets/linux/`, `.gitignore`, `justfile`, `.prototools` | nothing |
| a crate's tests | `crates/<c>/{tests,examples,benches,proptest-regressions}/` | that crate is reached |
| a crate's source | anything else under `crates/<c>/` (its `Cargo.toml`, `src/`, a `#[cfg(test)]` module too) | that crate and every crate that depends on it are reached |
| none | any other path | **every job** |

Then, from the crates (`decide.ts`; the graph is read from the members' manifests, `graph.ts`):

| Job | Runs when |
|---|---|
| check; macos-check | any crate is reached (they lint and test the whole workspace), or `.githooks/` changed |
| weight-containers | the source of doze-containers, or of a crate it is built from, changed (today: doze-containers-policy, doze-dockerapi, doze-ext4, doze-h2, doze-session; the SDK's crates move only with the root `Cargo.toml`, which runs every job) |
| macos-assets | the same (it builds the daemon), the source of doze-guest or of a crate it is built from (the agent), or the VM helper changed |
| containers-kernel | the kernel's configuration changed, or the source of doze-guest (the agent in the initramfs, held to its size line there) or of a crate it is built from |
| containers-guest-root | doze-guest or doze-ext4 is reached (its script compiles doze-guest's tests and doze-ext4's `mkdisk`), or its script changed |

**The `macos-*` names are not CI jobs.** CI has no macOS job for any event (owner 2026-12-24). They are the parts of
`cargo xtask mac-check` (`MAC_CHECKS` in `rules.ts`), planned by the same rules into the plan's `mac`, apart from its
`jobs`, so `all-green` never looks for them. mac-check runs the ones `plan.ts --mac-checks` prints and stamps those that
passed, and `.githooks/pre-push` wants every one of them in the stamp.

"Built from" follows normal and build dependencies only: a test, an example or a dev-dependency never reaches a built
program. "Reached" follows every kind of dependency. The kernel job's own inputs outside the crates
(`xtask/src/containers_kernel.rs`, the size lines in `xtask/`) are under `xtask/`, which runs everything.

`all-green` is the one required check. It passes when every job the plan asked for succeeded and every other job was
skipped; a job skipped because the plan failed, or cancelled, fails it. `containers-guest-root` reports only (it is not
yet gating), planned or not.

## What keeps it from under-testing

- **A file nobody thought of** runs everything: an unplaced path, a deleted crate's files, a new top-level folder.
- **The SDK and third-party crates** change through `Cargo.toml` and `Cargo.lock`: everything.
- **A crate reading another's files** would escape the graph. `guard.test.ts` fails if any `include_str!`,
  `include_bytes!` or `include!` in a crate leaves that crate's own source and tests, if a crate builds a path that
  climbs out of `CARGO_MANIFEST_DIR`, or if a crate gains a build script. It runs in the `plan` job, before the plan.
- **The graph going stale**: it is read from the manifests at the change's head, and `guard.test.ts` holds it to
  `cargo metadata` in the `check` job (the `plan` job has no toolchain) and on a developer's machine.
- **ci.yml drifting from the rules**: `guard.test.ts` fails if a job in ci.yml is not in `rules.ts` (or the reverse),
  if a planned job lacks its `if:`, or if `all-green` does not wait for every gating job.
- **The rules themselves being wrong**: a change to `tools/ci-plan/` or `.github/` runs everything, the merge queue
  runs everything before anything reaches `main`, and the nightly run does it again.

A change under `packaging/` runs no job here: the release workflow is what runs those files, and its dry run (the
`engine-release-dry-run` label on the pull request) is their check. `.github/workflows/engine-release.yml` is under
`.github/`, so a change to it runs everything here as well.

What the plan does not do: it does not narrow `check` to the reached crates (the workspace is small; the job is all or
nothing), and it does not look inside `src/` to tell a test module from source.
