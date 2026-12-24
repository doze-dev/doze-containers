//! Repository tasks. Run as `cargo xtask <task>`.
//!
//! - `fuzz-check`: every parser marked `// fuzz:parser <target>` has that fuzz target.
//! - `lint-size`: no `.rs` file may grow past the hard line limit (and files past
//!   the soft limit are listed, so they get split before they hurt), nor be named for its size.
//! - `weight`: release size, package count and idle memory against `xtask/weight-limits.txt`.
//! - `gates`: the checks before a push, in order; a pass stamps the tree for `.githooks/pre-push`.
//! - `mac-check`: what only a Mac can check, which CI does not run: the parts the change needs, or `--all`. What passed is
//!   stamped beside the tree for the hook.
//! - `containers-assets`: the Doze Containers engine's kernel, initramfs, VM helper, daemon and Linux tarballs, with a
//!   manifest.
//! - `dzc`: doze-containers' command for this machine, built and (on macOS) signed as a release carries it.

mod containers_assets;
mod containers_kernel;
mod containers_manifest;
mod containers_parts;
mod containers_tree;
mod cpio;
mod dzc;
mod fuzz_check;
mod gates;
mod lint_size;
mod mac_check;
mod mac_parts;
mod stamp;
mod weight;

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("lint-size") => lint_size::run(args.collect()),
        Some("fuzz-check") => fuzz_check::run(),
        Some("weight") => weight::run(&args.collect::<Vec<_>>()),
        Some("gates") => gates::run(&args.collect::<Vec<_>>()),
        Some("mac-check") => mac_check::run(&args.collect::<Vec<_>>()),
        Some("containers-assets") => containers_assets::run(&args.collect::<Vec<_>>()),
        Some("dzc") => dzc::run(&args.collect::<Vec<_>>()),
        Some(other) => usage(&format!("unknown task `{other}`")),
        None => usage("no task given"),
    }
}

fn usage(problem: &str) -> ExitCode {
    eprintln!(
        "xtask: {problem}\n\ntasks:\n  \
         lint-size [--soft N] [--hard N]   file-size gate\n  \
         fuzz-check                        every marked parser has a fuzz target\n  \
         weight [package ...]              binary size, packages, idle memory against the limits file\n  \
         gates [--quick] [--keep-going]    fmt, clippy, lint-size, docs, tests\n  \
         mac-check [--all]                 what the change needs checked on a Mac (CI has no macOS job), or every part\n  \
         containers-assets [--out DIR] [--force] [--only kernel,agent,helper,daemon] [--linux [ARCHES]] [-j N]   engine assets\n  \
         dzc [--out FILE] [-j N]           doze-containers' command, release build (signed on macOS)"
    );
    ExitCode::from(2)
}
