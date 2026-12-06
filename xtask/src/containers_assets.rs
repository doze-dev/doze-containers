//! `cargo xtask containers-assets`: the Doze Containers engine's assets, built in one place from pinned inputs.
//!
//! ```text
//! cargo xtask containers-assets [--out DIR] [--force] [--only kernel,agent,helper,daemon] [--linux [aarch64,x86_64]]
//!                               [-j N]
//! ```
//!
//! - **kernel** (`Image`): Linux [`KERNEL`] from kernel.org (the tarball's sha256 is checked), `allnoconfig` plus the
//!   fragments in `crates/doze-containers/assets/kernel/` (`mini`, `run`, `boundary`, `engine`), built for arm64 in a
//!   Debian container (pinned by digest) on the local Docker engine (`docker`, whatever context is current: the
//!   same runner the spike scripts used). The resulting `.config` must match `config.lock` there, option for
//!   option (toolchain lines aside), or the build fails. Kept in `target/containers-assets/kernel-<key>`, keyed by
//!   the inputs, so a second run with the same inputs does not rebuild it (about 3 minutes here).
//! - **agent** (`initramfs.cpio`): `doze-guest` for `aarch64-unknown-linux-musl`, static, `opt-level = "z"`, fat LTO,
//!   `panic = "abort"`, stripped, linked by the toolchain's `rust-lld`; the archive holds it as `/init` and a
//!   `/dev/console` node.
//! - **helper** (`doze-vmm`, macOS only): `vmm/vmm.swift` by `swiftc -O`, signed with `vmm/ent.plist` (the
//!   virtualization entitlement) and the hardened runtime, ad hoc unless `DOZE_SIGN_ID` names an identity.
//! - **daemon** (`doze-containersd`, macOS only, not built unless named): the release build, signed the same way
//!   with no entitlements. A set with it is the whole engine, what `cargo xtask app-bundle --containers` and the
//!   CLI-only tarball carry (containers_parts.rs; docs/port/containers/PACKAGING.md).
//! - **linux** (`doze-containers-linux-<arch>.tar.gz`): static musl builds of `doze-containersd`, `dzc` and
//!   `doze-guest`, with `assets/linux/` (install, uninstall, the systemd units) and a manifest of their own. ring's C
//!   is compiled by `clang` freestanding; an LLVM `ar` must be on the PATH (or `LLVM_AR`). `--only "" --linux ARCH`
//!   builds the tarball alone (no kernel, no agent for the VM), as the release's `linux-packages` job does.
//!
//! Every set gets `manifest.json`: the engine's version, the source commit and whether the tree was clean, the
//! guest protocol number, the kernel's inputs, and each file's size and sha256, written after the programs are
//! signed. Each file with a line in `xtask/containers-asset-limits.txt` must be within it. The daemon reads it at start
//! (`doze_containers::assets`). The set is written to `DIR.partial` and renamed to `DIR` when whole; an existing
//! `DIR` is refused without `--force`, so two builds never mix their files. The default `DIR` is
//! `target/containers-assets/<version>-<commit>[-dirty]`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::containers_kernel::{KERNEL, KERNEL_SHA256, kernel};
use crate::containers_manifest::Manifest;

struct Opts {
    out: Option<PathBuf>,
    force: bool,
    parts: Vec<String>,
    linux: Vec<String>,
    jobs: String,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        out: None,
        force: false,
        parts: if cfg!(target_os = "macos") {
            vec!["kernel".into(), "agent".into(), "helper".into()]
        } else {
            vec!["kernel".into(), "agent".into()]
        },
        linux: Vec::new(),
        jobs: std::env::var("CARGO_BUILD_JOBS").unwrap_or_else(|_| "8".into()),
    };
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => o.out = Some(PathBuf::from(it.next().ok_or("--out needs a value")?)),
            "--force" => o.force = true,
            "--only" => o.parts = list(it.next().ok_or("--only needs a value")?),
            "-j" | "--jobs" => o.jobs = it.next().ok_or("-j needs a value")?.clone(),
            "--linux" => {
                o.linux = match it.peek() {
                    Some(v) if !v.starts_with('-') => list(it.next().map_or("", String::as_str)),
                    _ => vec!["aarch64".into(), "x86_64".into()],
                };
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    for part in &o.parts {
        if !["kernel", "agent", "helper", "daemon"].contains(&part.as_str()) {
            return Err(format!(
                "--only: no part `{part}` (kernel, agent, helper, daemon)"
            ));
        }
    }
    for arch in &o.linux {
        if !["aarch64", "x86_64"].contains(&arch.as_str()) {
            return Err(format!("--linux: no arch `{arch}` (aarch64, x86_64)"));
        }
    }
    Ok(o)
}

fn list(value: &str) -> Vec<String> {
    value
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    match parse(args).and_then(|o| build(&o)) {
        Ok(out) => {
            eprintln!("containers-assets: {}", out.display());
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("containers-assets: {why}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

pub(crate) fn work() -> PathBuf {
    repo().join("target").join("containers-assets")
}

pub(crate) fn sh(cmd: &mut Command) -> Result<(), String> {
    let status = cmd.status().map_err(|e| format!("{cmd:?}: {e}"))?;
    status
        .success()
        .then_some(())
        .ok_or(format!("{cmd:?}: {status}"))
}

fn output(cmd: &mut Command) -> Result<String, String> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd:?}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn build(o: &Opts) -> Result<PathBuf, String> {
    let commit = output(
        Command::new("git")
            .arg("-C")
            .arg(repo())
            .args(["rev-parse", "HEAD"]),
    )?;
    let dirty = !output(Command::new("git").arg("-C").arg(repo()).args([
        "status",
        "--porcelain",
        "--",
        "crates",
        "xtask",
        "Cargo.lock",
    ]))?
    .is_empty();
    let version = crate_version()?;
    let short = commit.get(..12).unwrap_or(&commit);
    let out = o.out.clone().unwrap_or_else(|| {
        work().join(format!(
            "{version}-{short}{}",
            if dirty { "-dirty" } else { "" }
        ))
    });
    if out.exists() && !o.force {
        return Err(format!(
            "{} exists (use --force to replace it)",
            out.display()
        ));
    }
    let partial = PathBuf::from(format!("{}.partial", out.display()));
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial).map_err(|e| format!("{}: {e}", partial.display()))?;
    let mut manifest = Manifest::new(&version, &commit, dirty, guest_proto()?);
    if o.parts.iter().any(|p| p == "kernel") {
        let (image, key) = kernel()?;
        copy(&image, &partial.join("Image"))?;
        manifest.kernel(KERNEL, KERNEL_SHA256, &key);
        manifest.file("Image", &partial.join("Image"))?;
    }
    if o.parts.iter().any(|p| p == "agent") {
        let agent = vm_agent(&o.jobs)?;
        let cpio = crate::cpio::initramfs(
            &std::fs::read(&agent).map_err(|e| format!("{}: {e}", agent.display()))?,
        );
        std::fs::write(partial.join("initramfs.cpio"), cpio).map_err(|e| e.to_string())?;
        manifest.file("initramfs.cpio", &partial.join("initramfs.cpio"))?;
    }
    if o.parts.iter().any(|p| p == "helper") {
        crate::containers_parts::helper(&partial.join("doze-vmm"))?;
        manifest.file("doze-vmm", &partial.join("doze-vmm"))?;
    }
    if o.parts.iter().any(|p| p == "daemon") {
        crate::containers_parts::daemon(&partial.join("doze-containersd"), &o.jobs)?;
        manifest.file("doze-containersd", &partial.join("doze-containersd"))?;
    }
    // Written last, over the files as they are now: the programs above are signed already and nothing signs them
    // again (containers_parts.rs).
    std::fs::write(partial.join("manifest.json"), manifest.json()).map_err(|e| e.to_string())?;
    for arch in &o.linux {
        linux(
            arch,
            &o.jobs,
            &partial,
            &Manifest::new(&version, &commit, dirty, guest_proto()?),
        )?;
    }
    crate::containers_parts::check_sizes(&partial)?;
    if out.exists() {
        std::fs::remove_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    std::fs::rename(&partial, &out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(out)
}

pub(crate) fn copy(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()))
}

/// The `version` of `crates/doze-containers/Cargo.toml` (the workspace's, if it inherits it).
fn crate_version() -> Result<String, String> {
    let read =
        |p: PathBuf| std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()));
    let own = read(repo().join("crates/doze-containers/Cargo.toml"))?;
    let text = if own
        .lines()
        .any(|l| l.trim_start().starts_with("version.workspace"))
    {
        read(repo().join("Cargo.toml"))?
    } else {
        own
    };
    text.lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("version = \"")?
                .strip_suffix('"')
                .map(str::to_owned)
        })
        .ok_or_else(|| "no version in doze-containers' Cargo.toml".into())
}

/// `GUEST_PROTO` as `doze-containers-proto` defines it: the copy this workspace builds against (doze's SDK, by git), so
/// its source is wherever cargo checked it out, asked of `cargo metadata`.
fn guest_proto() -> Result<u32, String> {
    let path = proto_source()?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    text.lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("pub const GUEST_PROTO: u32 = ")?
                .strip_suffix(';')?
                .parse()
                .ok()
        })
        .ok_or_else(|| format!("no GUEST_PROTO in {}", path.display()))
}

/// `src/lib.rs` of the doze-containers-proto this workspace builds. xtask has no JSON parser: the manifest path is the
/// one string in `cargo metadata`'s output that ends in `/doze-containers-proto/Cargo.toml`.
fn proto_source() -> Result<PathBuf, String> {
    let meta = output(
        Command::new("cargo")
            .args(["metadata", "--format-version", "1"])
            .current_dir(repo()),
    )?;
    const END: &str = "/doze-containers-proto/Cargo.toml\"";
    let at = meta
        .find(END)
        .ok_or("cargo metadata does not name doze-containers-proto")?;
    let start = meta
        .get(..at)
        .and_then(|s| s.rfind('"'))
        .ok_or("cargo metadata: unreadable manifest path")?;
    let manifest = meta
        .get(start + 1..at + END.len() - 1)
        .ok_or("cargo metadata: unreadable manifest path")?;
    let dir = Path::new(manifest)
        .parent()
        .ok_or("cargo metadata: a manifest path with no folder")?;
    Ok(dir.join("src").join("lib.rs"))
}

fn rust_lld() -> Result<PathBuf, String> {
    let sysroot = output(Command::new("rustc").args(["--print", "sysroot"]))?;
    let host = output(Command::new("rustc").arg("-vV"))?
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_owned))
        .ok_or("rustc -vV names no host")?;
    Ok(Path::new(&sysroot)
        .join("lib/rustlib")
        .join(host)
        .join("bin/rust-lld"))
}

pub(crate) fn cargo() -> Command {
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.current_dir(repo());
    cmd
}

/// The agent for the VM: small (`opt-level = "z"`), as the spike's private workspace built it.
fn vm_agent(jobs: &str) -> Result<PathBuf, String> {
    let triple = "aarch64-unknown-linux-musl";
    let target = work().join("cargo-vm");
    sh(cargo()
        .env(
            "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER",
            rust_lld()?,
        )
        .args([
            "build",
            "--release",
            "-p",
            "doze-guest",
            "--bin",
            "doze-guest",
            "--target",
            triple,
            "-j",
            jobs,
        ])
        .args([
            "--config",
            "profile.release.opt-level=\"z\"",
            "--config",
            "profile.release.lto=\"fat\"",
        ])
        .args([
            "--config",
            "profile.release.codegen-units=1",
            "--config",
            "profile.release.panic=\"abort\"",
        ])
        .args(["--config", "profile.release.strip=true", "--target-dir"])
        .arg(&target))?;
    Ok(target.join(triple).join("release/doze-guest"))
}

/// The engine's static binaries for `arch`: where cargo put them.
fn linux_build(arch: &str, jobs: &str) -> Result<PathBuf, String> {
    let triple = format!("{arch}-unknown-linux-musl");
    let (upper, lower) = (
        triple.to_uppercase().replace('-', "_"),
        triple.replace('-', "_"),
    );
    let clang = std::env::var("CLANG").unwrap_or_else(|_| "clang".into());
    let ar = std::env::var("LLVM_AR").unwrap_or_else(|_| "llvm-ar".into());
    let target = work().join("cargo-linux");
    sh(cargo()
        .env(format!("CARGO_TARGET_{upper}_LINKER"), rust_lld()?)
        .env(format!("CC_{lower}"), clang)
        .env(format!("AR_{lower}"), ar)
        .env(
            format!("CFLAGS_{lower}"),
            format!("--target={arch}-unknown-linux-gnu -ffreestanding -DRING_CORE_NOSTDLIBINC=1"),
        )
        .args(["build", "--release", "-j", jobs, "--target", &triple])
        .args([
            "-p",
            "doze-containers",
            "--bin",
            "doze-containersd",
            "--bin",
            "dzc",
            "-p",
            "doze-guest",
            "--bin",
            "doze-guest",
        ])
        .arg("--target-dir")
        .arg(&target))?;
    Ok(target.join(&triple).join("release"))
}

/// One Linux tarball: the engine's static binaries, the install files, a manifest.
fn linux(arch: &str, jobs: &str, out: &Path, manifest: &Manifest) -> Result<(), String> {
    let release = linux_build(arch, jobs)?;
    let stage_root = out.join(format!("stage-{arch}"));
    let stage = stage_root.join("doze-containers");
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let mut manifest = manifest.clone();
    for bin in ["doze-containersd", "dzc", "doze-guest"] {
        copy(&release.join(bin), &stage.join(bin))?;
        manifest.file(bin, &stage.join(bin))?;
    }
    let files = repo().join("crates/doze-containers/assets/linux");
    for f in [
        "install.sh",
        "uninstall.sh",
        "doze-containers.service",
        "doze-containers.socket",
    ] {
        copy(&files.join(f), &stage.join(f))?;
    }
    std::fs::write(stage.join("manifest.json"), manifest.json()).map_err(|e| e.to_string())?;
    let short = manifest
        .commit
        .get(..12)
        .unwrap_or(&manifest.commit)
        .to_owned();
    let version = format!(
        "{short}{}\n",
        if manifest.dirty {
            "\nplus uncommitted changes"
        } else {
            ""
        }
    );
    std::fs::write(stage.join("VERSION"), version).map_err(|e| e.to_string())?;
    let mut tar = Command::new("tar");
    // macOS's tar would also store extended attributes (com.apple.provenance) as headers that GNU tar warns about
    // for every file it extracts; COPYFILE_DISABLE alone does not stop that, nor `--no-mac-metadata` alone on macOS
    // 27 (2026-12-05: ten `LIBARCHIVE.xattr` headers in the tarball); `--no-xattrs` does.
    if cfg!(target_os = "macos") {
        tar.args(["--no-mac-metadata", "--no-xattrs"]);
    }
    sh(tar
        .env("COPYFILE_DISABLE", "1")
        .arg("-C")
        .arg(&stage_root)
        .arg("-czf")
        .arg(out.join(format!("doze-containers-linux-{arch}.tar.gz")))
        .arg("doze-containers"))?;
    std::fs::remove_dir_all(&stage_root).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn parts_and_arches_are_checked() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let o = parse(&args(&["--only", "kernel,agent", "--linux", "--force"])).unwrap();
        assert_eq!(o.parts, ["kernel", "agent"]);
        assert_eq!(o.linux, ["aarch64", "x86_64"]);
        assert!(o.force);
        assert_eq!(
            parse(&args(&["--linux", "x86_64"])).unwrap().linux,
            ["x86_64"]
        );
        assert_eq!(
            parse(&args(&["--only", "kernel,agent,helper,daemon"]))
                .unwrap()
                .parts,
            ["kernel", "agent", "helper", "daemon"]
        );
        // The Linux tarball alone (release.yml's linux-packages): no part of the VM's set.
        let linux_only = parse(&args(&["--only", "", "--linux", "aarch64"])).unwrap();
        assert!(linux_only.parts.is_empty());
        assert_eq!(linux_only.linux, ["aarch64"]);
        assert!(parse(&args(&["--only", "initrd"])).is_err());
        assert!(parse(&args(&["--linux", "riscv64"])).is_err());
    }

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn the_version_and_protocol_are_read_from_the_tree() {
        assert!(!crate_version().unwrap().is_empty());
        assert!(guest_proto().unwrap() >= 2);
    }
}
