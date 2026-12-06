//! What the engine's build records about the tree it was built from: doze-containers' version, and the guest protocol
//! of the doze-containers-proto it builds against (doze's SDK, by git: wherever cargo checked it out).

use crate::containers_assets::{output, repo};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The `version` of `crates/doze-containers/Cargo.toml` (the workspace's, if it inherits it).
pub(crate) fn crate_version() -> Result<String, String> {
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
pub(crate) fn guest_proto() -> Result<u32, String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn the_version_and_protocol_are_read_from_the_tree() {
        assert!(!crate_version().unwrap().is_empty());
        assert!(guest_proto().unwrap() >= 2);
    }
}
