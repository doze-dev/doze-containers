# Contributing

Bug reports are welcome as [issues](https://github.com/doze-dev/doze-containers/issues). The most useful ones have the
output of `dzc doctor`, the smallest command or compose file that shows the problem, and, if Docker behaves differently,
what Docker does. Security problems go through [SECURITY.md](SECURITY.md).

For a larger change, open an issue first, so nobody builds something we would have to turn down.

## Build

You need Rust, which `rustup` fetches at the version in `rust-toolchain.toml`. On a Mac you also need Xcode's command
line tools, for a small helper in Swift.

```sh
git clone https://github.com/doze-dev/doze-containers && cd doze-containers
cargo build --workspace
```

That builds and type-checks everything, but on a Mac the engine also needs a Linux kernel and a virtual machine helper
to run. [docs/development.md](docs/development.md#run-what-you-build) says how to get them, and how to run your engine
without touching the one you use. [`just`](https://just.systems) is optional; it lists shortcuts for the commands here.

## Check

```sh
cargo xtask gates
```

This runs the formatter's check, clippy, a few checks of our own, the API docs and all the tests. It takes some minutes;
`--quick` leaves out the tests. If you change what a Docker client can see, add a test, and say in the pull request what
Docker does.

`just hooks` turns on the git hooks, which refuse a push that has not passed. There is a second check for Macs,
`cargo xtask mac-check`, because CI has none. If you have no Mac, push with `DOZE_SKIP_MAC=1` and say so in the pull
request.

A few rules the checks enforce:

- No `unwrap`, `expect`, `panic!` or indexing outside tests. `unsafe` is allowed in one place,
  `crates/doze-guest/src/sys`, with a comment that says why it is sound.
- Functions stay under 70 lines and files under 1,000. Split a file where it holds two ideas, and name each part for its
  idea.
- The programs' size and memory have limits ([Weight](docs/development.md#weight)).
- Code that reads bytes from outside has a fuzz target.
- New scripts are TypeScript, run with bun.

## Send it

Open a pull request against `main`. A maintainer adds the label `ci`, which starts the checks your change can affect.
Once it is approved it goes through a merge queue that runs all of them.

Write the commit's subject as an instruction ("Wait for a UDP socket before delivering to it") and give the reason in the
body.
