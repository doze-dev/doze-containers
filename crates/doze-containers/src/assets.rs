//! The daemon's look at its assets at start: the `manifest.json` that `cargo xtask containers-assets` writes beside
//! the kernel, the initramfs and the helper (macOS), or beside `doze-guest` (a Linux host's install).
//!
//! What it refuses, and why: an agent of another guest protocol (it would be refused at its hello, after a VM was
//! started for nothing, with a less helpful message), a file the manifest does not name (a set built in part), and
//! a file whose size is not the manifest's (a file copied over the set by hand: what this check is for; two builds
//! overwrote each other's files twice while the engine was a spike). What it only warns of: a set with no manifest
//! (made by hand), and a set built for another version of the engine. The files' sha256 are not computed here: that
//! is 12 MB read and hashed on every start, which the start after idle cannot spare; the size catches a file put in
//! another's place.

use std::path::Path;

use serde::Deserialize;

/// The files the engine needs from its assets directory.
#[must_use]
pub fn needed(hosted: bool) -> &'static [&'static str] {
    if hosted {
        &["doze-guest"]
    } else {
        &["Image", "initramfs.cpio", "doze-vmm"]
    }
}

#[derive(Debug, Deserialize)]
struct Manifest {
    engine: String,
    commit: String,
    guest_proto: u32,
    files: std::collections::BTreeMap<String, File>,
}

#[derive(Debug, Deserialize)]
struct File {
    bytes: u64,
    #[serde(default)]
    sha256: String,
}

/// Whether every file the manifest in `dir` names hashes to its `sha256`: the doctor's question, which may take
/// the time a start cannot (12 MB read and hashed). Run after [`check`] passed.
///
/// # Errors
/// The manifest cannot be read, or a file is missing or differs, said with its name.
pub fn matches(dir: &Path) -> Result<(), String> {
    let path = dir.join("manifest.json");
    let text = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let manifest: Manifest =
        serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    for (name, listed) in manifest.files.iter().filter(|(_, f)| !f.sha256.is_empty()) {
        let file = dir.join(name);
        let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        if doze_oci::Digest::of(&bytes).hex() != listed.sha256 {
            return Err(format!(
                "{} does not match the manifest: it was changed after the set was built (commit {}); \
                 install the engine again",
                file.display(),
                manifest.commit
            ));
        }
    }
    Ok(())
}

/// Checks the assets in `dir` against their manifest. `Ok` with a warning to print, if any; `Err` with the reason
/// the daemon must not start.
///
/// # Errors
/// The manifest cannot be read, names another guest protocol, lacks a needed file, or a needed file is missing or
/// not the size it names.
pub fn check(dir: &Path, hosted: bool, engine_version: &str) -> Result<Option<String>, String> {
    let path = dir.join("manifest.json");
    let text = match std::fs::read(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(format!(
                "the assets in {} have no manifest.json (not built by `cargo xtask containers-assets`): their \
                 versions are not checked",
                dir.display()
            )));
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let manifest: Manifest =
        serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let ours = doze_containers_proto::GUEST_PROTO;
    if manifest.guest_proto != ours {
        return Err(format!(
            "the agent in {} speaks guest protocol {}, this engine {ours}: build the assets of this tree \
             (`cargo xtask containers-assets`)",
            dir.display(),
            manifest.guest_proto
        ));
    }
    for name in needed(hosted) {
        let Some(listed) = manifest.files.get(*name) else {
            return Err(format!(
                "{} names no {name}: the set was built in part",
                path.display()
            ));
        };
        let file = dir.join(name);
        let size = std::fs::metadata(&file)
            .map_err(|e| format!("{}: {e}", file.display()))?
            .len();
        if size != listed.bytes {
            return Err(format!(
                "{} is {size} bytes and the manifest says {}: it was changed after the set was built (commit {})",
                file.display(),
                listed.bytes,
                manifest.commit
            ));
        }
    }
    Ok((manifest.engine != engine_version).then(|| {
        format!(
            "the assets in {} were built for engine {} (commit {}), this is {engine_version}",
            dir.display(),
            manifest.engine,
            manifest.commit
        )
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // WHY: tests
mod tests {
    use super::*;

    fn set(name: &str, manifest: Option<&str>) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("doze-assets-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, bytes) in [("Image", 3), ("initramfs.cpio", 2), ("doze-vmm", 1)] {
            std::fs::write(dir.join(file), vec![0u8; bytes]).unwrap();
        }
        if let Some(manifest) = manifest {
            std::fs::write(dir.join("manifest.json"), manifest).unwrap();
        }
        dir
    }

    fn manifest(proto: u32, image_bytes: u64, engine: &str) -> String {
        format!(
            r#"{{"format": 1, "engine": "{engine}", "commit": "c0ffee", "dirty": false, "guest_proto": {proto},
               "kernel": {{"version": "6.18.58", "source_sha256": "a", "inputs_sha256": "b"}},
               "files": {{"Image": {{"bytes": {image_bytes}, "sha256": "x"}},
                          "initramfs.cpio": {{"bytes": 2, "sha256": "y"}}, "doze-vmm": {{"bytes": 1, "sha256": "z"}}}}}}"#
        )
    }

    /// The doctor's row (board cli-10): every file the manifest names hashes to its sha256; a file changed since is
    /// named.
    #[test]
    fn the_doctor_hashes_every_file_against_the_manifest() {
        let dir = set("hashes", None);
        let hex = |file: &str| {
            doze_oci::Digest::of(&std::fs::read(dir.join(file)).unwrap())
                .hex()
                .to_owned()
        };
        let manifest = format!(
            r#"{{"engine": "1.0.0", "commit": "c0ffee", "guest_proto": 2, "files": {{
                 "Image": {{"bytes": 3, "sha256": "{}"}}, "doze-vmm": {{"bytes": 1, "sha256": "{}"}}}}}}"#,
            hex("Image"),
            hex("doze-vmm")
        );
        std::fs::write(dir.join("manifest.json"), manifest).unwrap();
        assert_eq!(matches(&dir), Ok(()));
        std::fs::write(dir.join("doze-vmm"), [7u8]).unwrap();
        let changed = matches(&dir).unwrap_err();
        assert!(
            changed.contains("doze-vmm does not match the manifest"),
            "{changed}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_whole_set_of_this_engine_passes_and_another_version_is_a_warning() {
        let proto = doze_containers_proto::GUEST_PROTO;
        let dir = set("whole", Some(&manifest(proto, 3, "1.0.0")));
        assert_eq!(check(&dir, false, "1.0.0"), Ok(None));
        let warned = check(&dir, false, "1.0.1").unwrap().unwrap();
        assert!(warned.contains("built for engine 1.0.0"), "{warned}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_protocol_a_changed_file_or_a_part_set_is_refused() {
        let proto = doze_containers_proto::GUEST_PROTO;
        let old = set("proto", Some(&manifest(proto - 1, 3, "1.0.0")));
        assert!(
            check(&old, false, "1.0.0")
                .unwrap_err()
                .contains("guest protocol")
        );
        let changed = set("changed", Some(&manifest(proto, 4, "1.0.0")));
        assert!(
            check(&changed, false, "1.0.0")
                .unwrap_err()
                .contains("changed after")
        );
        // A Linux host needs doze-guest, which this set does not name.
        assert!(
            check(&changed, true, "1.0.0")
                .unwrap_err()
                .contains("names no doze-guest")
        );
        let broken = set("broken", Some("{"));
        assert!(check(&broken, false, "1.0.0").is_err());
        for dir in [old, changed, broken] {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_set_with_no_manifest_is_only_a_warning() {
        let dir = set("none", None);
        assert!(
            check(&dir, false, "1.0.0")
                .unwrap()
                .unwrap()
                .contains("no manifest.json")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
