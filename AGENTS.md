# doze-containers: rules for coding agents

A Docker-compatible container engine in Rust: the daemon `doze-containerd`, its agent `doze-guest`, and the command
`dzc`. Read [docs/development.md](docs/development.md) for where things are and how they are tested,
[docs/architecture.md](docs/architecture.md) before changing how parts work together, and
[CONTRIBUTING.md](CONTRIBUTING.md) for how a change is sent. This file has only what those leave out.

## The engine on this computer may be in use

- Never stop, restart, reset or prune an engine you did not start, and never touch `~/.doze`, launchd or
  `/var/run/docker.sock`. Run your own in a home of its own
  ([Run what you build](docs/development.md#run-what-you-build)), and stop it by its process id.
- `docker` follows the person's current context. Set `DOCKER_HOST` for every command.
- Some scripts in `spikes/` prune, kill or run as root. Read
  [their list](spikes/e0-containers/README.md) before you run one.

## Names

The products are doze, doze-containers, doze-cloud and doze-broker. Docker is named only as what a product is compatible
with. British spelling in docs and messages. Say what a thing does not do.

## Checking

- Push only after `cargo xtask gates` exits 0. Then look at `git status --short`: the gates can rewrite `Cargo.lock`.
- Most of the engine is `cfg`-split between macOS and Linux. Run
  `cargo clippy --workspace --all-targets --locked -- -D warnings` on Linux too when you can. CI tests on x86-64 Linux
  and `mac-check` on an arm64 Mac, so a test may not assume the architecture.
- `DOZE_SKIP_GATES=1 git push` is for a push that changes only docs.
- CI runs no macOS job and nothing in `packaging/`. A change there, or to `engine-release.yml`, needs a dry run
  ([Releasing](docs/releasing.md#trying-it-without-publishing)).

## Sockets on macOS

Read a Unix socket with `doze_session::unix::read` (or `Waited`), and end a connection with its `end`, not with
`shutdown(Both)`: macOS loses the wake-up of a plain read and refuses that shutdown. The helper has `readWaiting` and
`endBothWays`. `crates/doze-session/src/unix.rs` says why.

## Where a change needs a second change

- `dzc` has no behaviour of its own. What it lacks is a change to `doze-containers-cli` in doze, then a new SDK tag here.
- doze's SDK: one tag for all its crates, in the root `Cargo.toml`. Move them together. A change to the protocol starts in
  doze.
- The kernel's options: `crates/doze-containers/assets/kernel/config.lock` has to match the result, option for option.
- What the router answers to a Docker call: `crates/doze-dockerapi/spec/answers.tsv`, then
  `bun tools/compat/generate.ts`. Never edit `COMPATIBILITY.md` by hand.
- `docs/port/containers/COMPATIBILITY.md`: doze's website reads its path, its headings and its tables.
- A parser of bytes from outside: mark it `// fuzz:parser <target>` and add the target in the crate's `fuzz/`.
- A crate that reads a file outside its own folder, or a new top-level path: a line in `tools/ci-plan/rules.ts`.
- More weight: raise the line in `xtask/weight-limits.txt` or `xtask/containers-asset-limits.txt` and write why beside
  it.
- A kept file that changes its meaning: `DATA_FORMAT` in `crates/doze-containers/src/dataformat.rs`, with the way from
  the old one.

## Files

- One idea in a file, and its name says which. Never split one because it is long. Names such as `more.rs`, `misc.rs` or
  `part2.rs` fail `cargo xtask lint-size`.
- `tools/release-mac` and `xtask/src/size_names.rs` are the same, word for word, in doze's other repositories, apart
  from `recipe.ts` and its test. Change them everywhere or not at all.
- Tools are bun and TypeScript. The Python in `spikes/` is a record of measurements; add none.

## Git

- Never `git stash`: every worktree of a clone shares one stash. Commit work in progress instead.
- `main` changes only through the merge queue. CI starts with the label `ci`; after another push, take it off and put it
  on again. `ci-all` runs every job.
- An agent does not tag, sign or upload a release ([docs/releasing.md](docs/releasing.md)).
