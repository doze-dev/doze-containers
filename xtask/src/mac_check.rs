//! `cargo xtask mac-check` (`just mac-check`): everything CI's two macOS jobs ran, on this Mac; a pass stamps the tree in
//! `<git-dir>/doze-mac-ok` (`stamp.rs`).
//!
//! CI has no macOS job for any event since 2026-12-24 (the owner's call: GitHub rarely has a Mac runner free), so this
//! is the only thing that checks a change on macOS before a release builds it. `.githooks/pre-push` asks for the stamp
//! when the planner says the change could reach macOS (`MAC_CHECKS` in `tools/ci-plan/rules.ts`; the steps below are
//! held to that list). Elsewhere this refuses to run: the stamp says a Mac checked the tree.
//!
//! It builds with CI's settings, so apart from what the gates built, and takes four jobs unless `CARGO_BUILD_JOBS` and
//! `RUST_TEST_THREADS` say otherwise; run it under `nice -n 10` on a Mac in use.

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

/// ci.yml's `env:`, so that a warning fails a build here as it does there.
const CI_ENV: &[(&str, &str)] = &[
    ("RUSTFLAGS", "-D warnings"),
    ("CARGO_PROFILE_DEV_DEBUG", "0"),
    ("CARGO_PROFILE_TEST_DEBUG", "0"),
];

/// What was CI's `macos-check` (lint and tests, `CI_PLATFORM_ONLY`) and `macos-assets` (the VM helper and the daemon,
/// built, signed and held to their lines), in that order. The assets go to `out`, outside `target/`, and are deleted.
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
        eprintln!("mac-check: this is not a Mac, and only a Mac can run these checks");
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
    let mut command = Command::new(step.program);
    command
        .args(&step.args)
        .envs(CI_ENV.iter().copied())
        .envs(step.env.iter().copied());
    for name in ["CARGO_BUILD_JOBS", "RUST_TEST_THREADS"] {
        if std::env::var_os(name).is_none() {
            command.env(name, "4");
        }
    }
    let ok = command.status().is_ok_and(|s| s.success());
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

    fn read(path: &str) -> String {
        std::fs::read_to_string(format!("{}/../{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// The hook asks for the stamp by the planner's list, so a part the planner names must be one that runs here.
    #[test]
    fn the_steps_are_the_parts_the_planner_asks_for() {
        let rules = read("tools/ci-plan/rules.ts");
        let list = rules
            .split_once("export const MAC_CHECKS = [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .unwrap()
            .0;
        let asked: Vec<&str> = list
            .split(',')
            .map(|n| n.trim().trim_matches('"'))
            .collect();
        let run: Vec<&str> = steps(Path::new("/x")).iter().map(|s| s.job).collect();
        assert_eq!(asked, run);
    }

    #[test]
    fn the_scripts_are_there_and_build_with_cis_settings() {
        let all = steps(Path::new("/x"));
        assert!(read(all[0].program).contains("CI_PLATFORM_ONLY"));
        assert_eq!(all[0].env, [("CI_PLATFORM_ONLY", "true")]);
        assert_eq!(all[1].args.last().map(String::as_str), Some("/x"));
        let ci = read(".github/workflows/ci.yml");
        for (name, value) in CI_ENV {
            assert!(ci.contains(&format!("\n  {name}: {value}\n")), "{name}");
        }
    }
}
