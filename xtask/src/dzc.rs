//! `cargo xtask dzc [--out FILE] [-j N]`: doze-containers' command for this machine, as a release carries it.
//!
//! The release build of `crates/dzc` (the workspace's release profile: fat LTO, stripped, `panic = "abort"`), copied to
//! FILE (default `target/containers-assets/dzc`). On macOS it is signed as the engine's programs are
//! (`containers_parts::sign`: the hardened runtime, a fixed identifier, `DOZE_SIGN_ID` or ad hoc) and checked with
//! `codesign --verify`; `packaging/release/darwin-tarball.sh` takes it as the tarball's `bin/dzc`. On Linux the
//! tarball's `bin/dzc` is built by `containers-assets --linux` with the engine's static programs, not here.
//!
//! `dzc` is not in an engine set's manifest: the manifest describes the engine alone (PACKAGING.md §11).

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::containers_assets::{cargo, copy, sh, work};
use crate::containers_parts::{DZC_ID, sign};

pub(crate) fn run(args: &[String]) -> ExitCode {
    match parse(args).and_then(|(out, jobs)| build(&out, &jobs).map(|()| out)) {
        Ok(out) => {
            eprintln!("dzc: {}", out.display());
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("dzc: {why}");
            ExitCode::FAILURE
        }
    }
}

fn parse(args: &[String]) -> Result<(PathBuf, String), String> {
    let mut out = work().join("dzc");
    let mut jobs = "4".to_owned();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = PathBuf::from(it.next().ok_or("--out needs a file")?),
            "-j" => jobs.clone_from(it.next().ok_or("-j needs a number")?),
            other => return Err(format!("unknown argument `{other}` (--out FILE, -j N)")),
        }
    }
    Ok((out, jobs))
}

fn build(out: &Path, jobs: &str) -> Result<(), String> {
    // The daemon's target directory (containers_parts.rs): the two share every crate of the SDK they both build.
    let target = work().join("cargo-mac");
    sh(cargo()
        .args([
            "build",
            "--release",
            "-j",
            jobs,
            "-p",
            "dzc",
            "--bin",
            "dzc",
        ])
        .arg("--target-dir")
        .arg(&target))?;
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    copy(&target.join("release/dzc"), out)?;
    if cfg!(target_os = "macos") {
        sign(out, DZC_ID, None)?;
        sh(Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(out))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn the_file_and_the_jobs_are_read() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let (out, jobs) = parse(&args(&["--out", "/tmp/x/dzc", "-j", "2"])).unwrap();
        assert_eq!((out, jobs.as_str()), (PathBuf::from("/tmp/x/dzc"), "2"));
        assert_eq!(parse(&args(&[])).unwrap().0, work().join("dzc"));
        assert!(parse(&args(&["--out"])).is_err());
        assert!(parse(&args(&["--wat"])).is_err());
    }
}
