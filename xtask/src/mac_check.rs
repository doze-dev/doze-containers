//! `cargo xtask mac-check` (`just mac-check`): CI's two macOS jobs, run on this Mac, and a pass stamps the tree in
//! `<git-dir>/doze-mac-ok` (`stamp.rs`).
//!
//! Since 2026-12-15 (the owner's call, as doze-dev/doze did on 2026-12-11) pull requests and the merge queue do not run
//! the macOS jobs: GitHub's free macOS runners left merge-queue runs waiting until they were cancelled unstarted, and
//! development happens on a Mac (`MACOS_ON_PRS` in `tools/ci-plan/decide.ts`). `.githooks/pre-push` asks for this
//! stamp instead, when the planner says the change would have run a macOS job. The nightly run and a run by hand still
//! run both on macOS. Elsewhere this refuses to run: the stamp says a Mac checked the tree.

use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Instant;

use crate::stamp;

/// One step: what it stands in for, the program and its arguments, and the environment it adds.
struct Step {
    job: &'static str,
    program: &'static str,
    args: Vec<String>,
    env: &'static [(&'static str, &'static str)],
}

/// ci.yml's `macos-check` (lint and tests, `CI_PLATFORM_ONLY`) and `macos-assets` (the VM helper and the daemon, built,
/// signed and held to their lines), in that order. The assets go to `out`, outside `target/`, as CI's do.
fn steps(out: &Path) -> Vec<Step> {
    vec![
        Step {
            job: "macos-check",
            program: ".github/ci/check.sh",
            args: Vec::new(),
            env: &[("CI_PLATFORM_ONLY", "true")],
        },
        Step {
            job: "macos-assets",
            program: "cargo",
            args: [
                "xtask",
                "containers-assets",
                "--only",
                "helper,daemon",
                "--out",
            ]
            .iter()
            .map(ToString::to_string)
            .chain([out.display().to_string()])
            .collect(),
            env: &[],
        },
    ]
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    if let Some(other) = args.first() {
        eprintln!("mac-check: unknown argument `{other}` (it takes none)");
        return ExitCode::from(2);
    }
    if !cfg!(target_os = "macos") {
        eprintln!("mac-check: this is not a Mac: CI's macOS jobs can only be checked on one");
        return ExitCode::FAILURE;
    }
    let before = stamp::tree_hash(Path::new(".")).ok();
    let out = std::env::temp_dir().join(format!("doze-mac-check-{}", std::process::id()));
    let ok = steps(&out).iter().all(run_step);
    let _ = std::fs::remove_dir_all(&out);
    if !ok {
        println!("mac-check: failed; nothing is stamped");
        return ExitCode::FAILURE;
    }
    let Some(before) = before else {
        println!("mac-check: passed; not stamped (not a git checkout)");
        return ExitCode::SUCCESS;
    };
    match stamp::stamp(Path::new("."), &stamp::MAC, &before) {
        Ok(line) => {
            println!("mac-check: passed; {line}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("mac-check: passed; not stamped: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_step(step: &Step) -> bool {
    let started = Instant::now();
    let ok = Command::new(step.program)
        .args(&step.args)
        .envs(step.env.iter().copied())
        .status()
        .is_ok_and(|s| s.success());
    println!(
        "mac-check {:<13} {:<5} {:>6.1}s",
        step.job,
        if ok { "ok" } else { "FAIL" },
        started.elapsed().as_secs_f32()
    );
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The steps are ci.yml's macOS jobs, word for word: a local pass vouches for what a pull request's CI skips.
    #[test]
    fn the_steps_are_the_macos_jobs_of_ci() {
        let ci = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.github/workflows/ci.yml"
        ))
        .unwrap();
        let job = |name: &str| {
            let start = ci.find(&format!("\n  {name}:\n")).unwrap();
            let rest = &ci[start + 1..];
            let end = rest.find("\n\n").unwrap_or(rest.len());
            rest[..end].to_string()
        };
        let check = job("macos-check");
        assert!(check.contains("- run: .github/ci/check.sh\n"));
        assert!(check.contains("CI_PLATFORM_ONLY: true"));
        let assets = job("macos-assets");
        assert!(
            assets.contains("- run: cargo xtask containers-assets --only helper,daemon --out ")
        );
        let all = steps(Path::new("/x"));
        assert_eq!(
            all.iter().map(|s| s.job).collect::<Vec<_>>(),
            ["macos-check", "macos-assets"]
        );
        assert_eq!(all[0].env, [("CI_PLATFORM_ONLY", "true")]);
        assert_eq!(all[1].args.last().map(String::as_str), Some("/x"));
    }
}
