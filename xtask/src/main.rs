//! Repository tasks. Run as `cargo xtask <task>`.
//!
//! - `fuzz-check`: every parser marked `// fuzz:parser <target>` has that fuzz target.
//! - `lint-size`: no `.rs` file may grow past the hard line limit (and files past
//!   the soft limit are listed, so they get split before they hurt).
//! - `weight`: release size, package count and idle memory against `xtask/weight-limits.txt`.
//! - `gates`: the checks before a push, in order; a pass stamps the tree for `.githooks/pre-push`.
//! - `containers-assets`: the Doze Containers engine's kernel, initramfs, VM helper, daemon and Linux tarballs, with a
//!   manifest.

mod containers_assets;
mod containers_kernel;
mod containers_manifest;
mod containers_parts;
mod containers_tree;
mod cpio;
mod fuzz_check;
mod gates;
mod lint_size;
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
        Some("containers-assets") => containers_assets::run(&args.collect::<Vec<_>>()),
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
         gates [--quick] [--keep-going]    fmt, clippy, lint-size, fuzz-check, tests
         containers-assets [--out DIR] [--force] [--only kernel,agent,helper,daemon] [--linux [ARCHES]] [-j N]   engine assets"
    );
    ExitCode::from(2)
}
