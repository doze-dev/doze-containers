//! The macOS programs of a Doze Containers asset set (the helper `doze-vmm` and the daemon `doze-containerd`), how
//! they are signed, and the size lines every set is held to.
//!
//! Signing is done here, before the set's manifest is written: `cargo xtask app-bundle` and the CLI-only tarball carry
//! the set's programs byte for byte. Signing changes a program's size, and the daemon refuses a set whose files are not
//! the sizes its manifest says (`doze_containers::assets`), so whoever signs a program again corrects the manifest too.
//! A release does: `just release-mac` builds without being told an identity, then signs the programs with the
//! same identifiers and the owner's Developer ID (tools/release-mac/recipe.ts, docs/releasing.md). The build runs as the
//! same user, so what keeps it from the key is macOS's prompt.

use std::path::Path;
use std::process::Command;

use crate::containers_assets::{cargo, copy, repo, sh, work};

/// The helper's and the daemon's code-signing identifiers: fixed, so a signature names the program and not its hash.
pub(crate) const HELPER_ID: &str = "dev.doze.containers.vmm";
pub(crate) const DAEMON_ID: &str = "dev.doze.containers.daemon";
/// doze-containers' command, `dzc` (`cargo xtask dzc`): not part of the engine set, signed the same way.
pub(crate) const DZC_ID: &str = "dev.doze.containers.dzc";

/// Signs one of the engine's programs: with the hardened runtime always (a dev set runs as the shipped one does),
/// a secure timestamp when the identity is a real one (notarisation wants both), a fixed identifier, and the
/// entitlements given. The identity is `DOZE_SIGN_ID`, the one `cargo xtask app-bundle` signs Doze.app with; ad hoc
/// without it.
pub(crate) fn sign(
    program: &Path,
    identifier: &str,
    entitlements: Option<&Path>,
) -> Result<(), String> {
    let identity = std::env::var("DOZE_SIGN_ID")
        .ok()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| "-".into());
    let mut cmd = Command::new("codesign");
    cmd.args([
        "--force",
        "--options",
        "runtime",
        "--identifier",
        identifier,
    ])
    .args(["--sign", &identity]);
    if identity != "-" {
        cmd.arg("--timestamp");
    }
    if let Some(entitlements) = entitlements {
        cmd.arg("--entitlements").arg(entitlements);
    }
    sh(cmd.arg(program))
}

fn macos_only(what: &str) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        Ok(())
    } else {
        Err(format!(
            "{what} is built on macOS only (--only kernel,agent elsewhere)"
        ))
    }
}

/// The oldest macOS `doze-vmm` runs on. Without it swiftc takes the building machine's own, so a release built on a
/// newer Mac would not start on an older one. It is what the releases have had since the first (GitHub's macOS 26).
const HELPER_TARGET: &str = "arm64-apple-macosx26.0";

/// `doze-vmm`: `vmm/vmm.swift` (the program) with `vmm/dns.swift`, `vmm/dnsquestion.swift`, `vmm/hostloop.swift`,
/// `vmm/hostloopudp.swift`, `vmm/hostlooprequest.swift`, `vmm/socketends.swift`, `vmm/bindfolders.swift`, `vmm/lastflush.swift`,
/// `vmm/flushclock.swift`, `vmm/imageflush.swift`, `vmm/macsleep.swift` and the C header `vmm/dns.h`, by
/// `swiftc -O`, signed with `vmm/ent.plist` (the virtualization entitlement, and only it). Swift runs
/// top-level code only from a file called `main.swift`, so `vmm.swift` is compiled under that name.
pub(crate) fn helper(out: &Path) -> Result<(), String> {
    macos_only("the helper")?;
    let vmm = repo().join("crates/doze-containers/vmm");
    let staged = work().join("helper-src");
    std::fs::create_dir_all(&staged).map_err(|e| format!("{}: {e}", staged.display()))?;
    let main = staged.join("main.swift");
    std::fs::copy(vmm.join("vmm.swift"), &main).map_err(|e| format!("{}: {e}", main.display()))?;
    sh(Command::new("xcrun")
        .args(["swiftc", "-O", "-swift-version", "5"])
        .args(["-target", HELPER_TARGET])
        .arg(&main)
        .arg(vmm.join("dns.swift"))
        .arg(vmm.join("dnsquestion.swift"))
        .arg(vmm.join("socketends.swift"))
        .arg(vmm.join("bindfolders.swift"))
        .arg(vmm.join("lastflush.swift"))
        .arg(vmm.join("flushclock.swift"))
        .arg(vmm.join("imageflush.swift"))
        .arg(vmm.join("macsleep.swift"))
        .arg(vmm.join("hostloop.swift"))
        .arg(vmm.join("hostloopudp.swift"))
        .arg(vmm.join("hostlooprequest.swift"))
        .arg("-import-objc-header")
        .arg(vmm.join("dns.h"))
        .arg("-lresolv")
        .arg("-o")
        .arg(out))?;
    sign(out, HELPER_ID, Some(&vmm.join("ent.plist")))
}

/// `doze-containerd` for this Mac (release profile), signed with no entitlements: what Doze.app and the CLI-only
/// tarball carry, so that the set is the whole engine (`doze containers install` copies the set as it is).
pub(crate) fn daemon(out: &Path, jobs: &str) -> Result<(), String> {
    macos_only("the daemon")?;
    let target = work().join("cargo-mac");
    sh(cargo()
        .args(["build", "--release", "-j", jobs])
        .args(["-p", "doze-containers", "--bin", "doze-containerd"])
        .arg("--target-dir")
        .arg(&target))?;
    copy(&target.join("release/doze-containerd"), out)?;
    sign(out, DAEMON_ID, None)
}

/// The size lines of a set (`xtask/containers-asset-limits.txt`, with their reasons): a file it built
/// over its line fails the build. Files with no line are not judged.
pub(crate) fn check_sizes(set: &Path) -> Result<(), String> {
    let path = repo().join("xtask/containers-asset-limits.txt");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut over = Vec::new();
    for (name, max) in limits(&text)? {
        let Ok(meta) = std::fs::metadata(set.join(&name)) else {
            continue;
        };
        eprintln!("containers-assets: {name} {} B (line {max} B)", meta.len());
        if meta.len() > max {
            over.push(format!(
                "{name} is {} B, over its line of {max} B",
                meta.len()
            ));
        }
    }
    if over.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} (xtask/containers-asset-limits.txt: a line moves only with its reason written beside it)",
        over.join("; ")
    ))
}

/// `name max_bytes` per line; `#` starts a comment.
fn limits(text: &str) -> Result<Vec<(String, u64)>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(name), Some(max), None) = (words.next(), words.next(), words.next()) else {
            return Err(format!(
                "containers-asset-limits.txt line {}: expected `name max_bytes`",
                n + 1
            ));
        };
        let max = max.parse().map_err(|_| {
            format!(
                "containers-asset-limits.txt line {}: `{max}` is not a number",
                n + 1
            )
        })?;
        out.push((name.to_owned(), max));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn size_lines_are_read_and_the_file_in_the_tree_is_valid() {
        let text = "# what\nImage 100 # the kernel\n\ninitramfs.cpio 7\n";
        assert_eq!(
            limits(text).unwrap(),
            [("Image".to_owned(), 100), ("initramfs.cpio".to_owned(), 7)]
        );
        assert!(limits("Image").unwrap_err().contains("line 1"));
        assert!(limits("Image ten").unwrap_err().contains("not a number"));
        let ours =
            std::fs::read_to_string(repo().join("xtask/containers-asset-limits.txt")).unwrap();
        let names: Vec<String> = limits(&ours).unwrap().into_iter().map(|(n, _)| n).collect();
        for name in ["Image", "initramfs.cpio", "doze-vmm", "doze-containerd"] {
            assert!(names.iter().any(|n| n == name), "no line for {name}");
        }
    }

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn a_file_over_its_line_fails_and_one_without_a_line_is_not_judged() {
        let dir = std::env::temp_dir().join(format!("xtask-sizes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("unjudged"), vec![0u8; 64]).unwrap();
        assert!(check_sizes(&dir).is_ok());
        let max = limits(
            &std::fs::read_to_string(repo().join("xtask/containers-asset-limits.txt")).unwrap(),
        )
        .unwrap()
        .into_iter()
        .find(|(n, _)| n == "doze-vmm")
        .unwrap()
        .1;
        let file = std::fs::File::create(dir.join("doze-vmm")).unwrap();
        file.set_len(max + 1).unwrap();
        assert!(check_sizes(&dir).unwrap_err().contains("doze-vmm is"));
        file.set_len(max).unwrap();
        assert!(check_sizes(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
