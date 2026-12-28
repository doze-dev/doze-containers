# Development

How the code is laid out, how to run what you build, and how it is tested. For what a pull request goes through, see
[CONTRIBUTING.md](../CONTRIBUTING.md); for how the parts work together, [Architecture](architecture.md).

## Where things are

| Path | |
|---|---|
| `crates/doze-containers` | the daemon, `doze-containerd`, and `dzc-test`, a bare client for tests |
| `crates/doze-containers/vmm` | the virtual machine helper, in Swift |
| `crates/doze-containers/assets` | the kernel's configuration, and what a Linux install consists of |
| `crates/doze-guest` | the agent and container runtime. All `unsafe` code is in its `src/sys` |
| `crates/doze-containers-policy` | when to sleep and wake: state machines without a clock or I/O |
| `crates/doze-dockerapi` | Docker's API: routes and types, and Docker's specification to test them against. No server |
| `crates/doze-ext4` | makes an empty ext4 disk |
| `crates/doze-session` | one stream between the daemon and the agent: its frames, and how much each side may send. Used by both |
| `crates/doze-h2` | the part of HTTP/2 that BuildKit's calls need |
| `crates/doze-compose` | reads Compose files. Nothing in this repository uses it yet |
| `crates/dzc` | the command: a few lines over doze's `doze-containers-cli` |
| `xtask/` | the checks and builds behind `cargo xtask` |
| `tools/` | [what CI runs for a change](../tools/ci-plan/README.md), the compatibility page's generator, release files for macOS |
| `packaging/` | packages, the Homebrew formula and the release's own checks |
| `spikes/e0-containers` | [scripts that check a whole engine](../spikes/e0-containers/README.md), and the measurements behind the design |

Crates whose names start with `doze-` and are not in `crates/` come from [doze](https://github.com/doze-dev/doze) by git
tag. The ones to know: `doze-oci` (images, layers), `doze-runspec` (from an image and a request to what the kernel is
asked for), `doze-containers-proto` (both protocols), `doze-containers-cli` (everything `dzc` does) and `doze-fs` (all
file access, so tests can swap the disk for a simulated one).

`compose`, `dockerapi`, `ext4` and `h2` each have a `NOTES.md` with what they cover and how that was checked.

## Run what you build

On a Mac the daemon needs its set: the kernel, the agent, the helper and itself, in one folder with a manifest.

```sh
rustup target add aarch64-unknown-linux-musl     # once, for the agent
cargo xtask containers-assets --only kernel,agent,helper,daemon    # prints the folder it made, in target/containers-assets
cargo xtask dzc
```

The kernel is built in a container, so that needs `docker` pointed at some engine, and takes a few minutes the first
time. To do without, use the kernel of the last release, as long as `assets/kernel` has not changed since: unpack the
release and copy its `Image` to `target/containers-assets/kernel-<key>/Image`, where the key is the first 16 characters
of `inputs_sha256` in its `manifest.json`.

Then run it in a home of its own, so it shares nothing with the engine you use:

```sh
export DOZE_HOME=$(mktemp -d) DOZE_ZONE=off          # DOZE_ZONE=off: no .doze names
export DOZE_CONTAINERS_RUN=$DOZE_HOME/containers/run  # dzc then never sets up launchd
set=$(dirname "$(ls -t target/containers-assets/*/manifest.json | head -1)")
"$set"/doze-containerd --home "$DOZE_HOME" --idle-exit-secs never &

target/containers-assets/dzc run --rm alpine echo hello
export DOCKER_HOST=$(target/containers-assets/dzc env --host)     # for docker
```

`engine stop` ends the containers, the virtual machine and the daemon. Do not only `kill` the daemon: that is how a
newer one takes its place, so the virtual machine (`doze-vmm`) stays for the next daemon. While a container runs it stays
until something stops it, and otherwise until its warm time is over, half an hour. The daemon's log says which.

```sh
target/containers-assets/dzc engine stop --force
rm -rf "$DOZE_HOME"
```

`$DOZE_HOME/containers/logs/engine.log` has the daemon's log. `DOZE_CONTAINERS_TRACE=1` adds a line for each request.
More switches of this kind are at the top of `src/bin/daemon/main.rs` and `vmm/vmm.swift`.

On Linux, `cargo xtask containers-assets --linux` builds the same tarballs a release has. Install one in a virtual
machine, not on your own computer: the engine is a root service there.

## The tests

`cargo test --workspace` needs nothing but Rust. Most of the engine is tested against a stand-in for the virtual machine
and the agent (`src/testkit`), and against a simulated disk that loses power after any operation.

| What | How |
|---|---|
| The runtime, on a real kernel as root | `sh spikes/e0-containers/guest-boot/test-linux.sh [name]`, in a privileged container of any Docker engine. CI runs it |
| The agent in a real virtual machine | `cargo run --release -p doze-guest --example vmtest -- <set>`. `examples/vmtest/main.rs` says how to prepare it |
| A whole engine with real clients | the scripts in [`spikes/e0-containers`](../spikes/e0-containers/README.md) |
| Parsers of bytes from outside | `cd crates/doze-h2/fuzz && cargo +nightly fuzz run fuzz_endpoint`, and the same in `doze-guest` and `doze-session`. Those of the helper, in `crates/doze-containers/fuzz`, are Swift |

Neither CI nor `cargo xtask mac-check` starts a virtual machine. If you change `vmm/`, the kernel, the agent or anything
about sleep, run your engine on a Mac and try it.

Tests that publish ports take them from 20000 to 32000. Timings on a busy Mac are not worth much; the scripts print the
load for that reason. Measure memory with `footprint`, not `ps`, which leaves out what macOS has compressed.

## Held to Docker

- **The API.** Docker's specification is vendored in `crates/doze-dockerapi/spec`. A test fails when one of its
  operations has no answer here, and `bun tools/compat/generate.ts` makes
  [the compatibility page](port/containers/COMPATIBILITY.md) from it.
- **Real clients.** `crates/doze-dockerapi/tests/fixtures` has the requests that `docker`, Compose, buildx and
  Testcontainers were seen to send.
- **Behaviour.** `spikes/e0-containers/engine/differential.py` runs the same commands against this engine and a Docker
  engine and compares. `spikes/e0-containers/parity` does it for `cp`, ports, prunes and `compose watch`.

## Weight

Small and idle is what the engine is for, so its size has limits that CI and the builds enforce:

- `cargo xtask weight doze-containers dzc` holds the programs to `xtask/weight-limits.txt`. The limits are for Linux on
  x86-64, where CI measures.
- `cargo xtask containers-assets` holds a Mac's set to `xtask/containers-asset-limits.txt`.

If a change needs more, raise the limit in the same commit and write the reason beside it. A Mac's program grows in steps
of 16 KiB, so a small change can seem to cost a lot or nothing: `size -m` and `cargo bloat` show the truth.

There is no limit for memory in CI, because the daemon needs root on Linux. On a Mac expect about 8 MB for the daemon
with nothing done yet, 9 MB for the helper, and about 110 MB for a virtual machine that has just started.
