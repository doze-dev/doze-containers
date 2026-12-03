//! The manifest of a Doze Containers asset set (`manifest.json`), and the kernel configuration's comparison with
//! its lock. The daemon reads the manifest with `doze_containers::assets`; the two must agree on its fields.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

/// What a set is, as `manifest.json` says it.
#[derive(Debug, Clone)]
pub(crate) struct Manifest {
    engine: String,
    pub(crate) commit: String,
    pub(crate) dirty: bool,
    guest_proto: u32,
    kernel: Option<(String, String, String)>,
    files: Vec<(String, u64, String)>,
}

impl Manifest {
    pub(crate) fn new(engine: &str, commit: &str, dirty: bool, guest_proto: u32) -> Self {
        Self {
            engine: engine.to_owned(),
            commit: commit.to_owned(),
            dirty,
            guest_proto,
            kernel: None,
            files: Vec::new(),
        }
    }

    pub(crate) fn kernel(&mut self, version: &str, source_sha256: &str, inputs: &str) {
        self.kernel = Some((
            version.to_owned(),
            source_sha256.to_owned(),
            inputs.to_owned(),
        ));
    }

    /// Records a file of the set by its name, size and sha256.
    pub(crate) fn file(&mut self, name: &str, path: &Path) -> Result<(), String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        self.files
            .push((name.to_owned(), bytes.len() as u64, sha256(&bytes)?));
        Ok(())
    }

    pub(crate) fn json(&self) -> String {
        let mut out = String::from("{\n  \"format\": 1,\n");
        let _ = writeln!(out, "  \"engine\": {},", quote(&self.engine));
        let _ = writeln!(out, "  \"commit\": {},", quote(&self.commit));
        let _ = writeln!(out, "  \"dirty\": {},", self.dirty);
        let _ = writeln!(out, "  \"guest_proto\": {},", self.guest_proto);
        if let Some((version, source, inputs)) = &self.kernel {
            let _ = writeln!(
                out,
                "  \"kernel\": {{\"version\": {}, \"source_sha256\": {}, \"inputs_sha256\": {}}},",
                quote(version),
                quote(source),
                quote(inputs)
            );
        }
        out.push_str("  \"files\": {");
        for (i, (name, size, sha)) in self.files.iter().enumerate() {
            let _ = write!(
                out,
                "{}\n    {}: {{\"bytes\": {size}, \"sha256\": {}}}",
                if i == 0 { "" } else { "," },
                quote(name),
                quote(sha)
            );
        }
        out.push_str("\n  }\n}\n");
        out
    }
}

/// A JSON string. The values here are versions, hex digests and file names; anything else is escaped anyway.
fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// sha256 of `bytes` in hex, by the system's tool (`shasum` on macOS, `sha256sum` on Linux): xtask has no
/// dependencies.
pub(crate) fn sha256(bytes: &[u8]) -> Result<String, String> {
    use std::io::Write;
    let (tool, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("shasum", &["-a", "256"])
    } else {
        ("sha256sum", &[])
    };
    let mut child = Command::new(tool)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{tool}: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let input = bytes.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child
        .wait_with_output()
        .map_err(|e| format!("{tool}: {e}"))?;
    let _ = writer.join();
    let text = String::from_utf8_lossy(&out.stdout);
    let hex = text.split_whitespace().next().unwrap_or_default();
    (out.status.success() && hex.len() == 64)
        .then(|| hex.to_owned())
        .ok_or_else(|| format!("{tool} failed"))
}

/// Whether a configuration line belongs to the toolchain that built the kernel (the compiler's version, what it
/// supports) rather than to the kernel: those may change with the build container's packages.
fn toolchain(line: &str) -> bool {
    const PREFIXES: [&str; 9] = [
        "CONFIG_CC_",
        "CONFIG_GCC_",
        "CONFIG_CLANG_",
        "CONFIG_LD_",
        "CONFIG_LLD_",
        "CONFIG_AS_",
        "CONFIG_PAHOLE_",
        "CONFIG_RUSTC_",
        "CONFIG_TOOLS_SUPPORT_",
    ];
    PREFIXES.iter().any(|p| line.starts_with(p))
}

/// The options set in one configuration and not the other (`-` the lock's, `+` the build's), toolchain lines
/// and comments aside.
pub(crate) fn config_differences(locked: &str, made: &str) -> Vec<String> {
    let set = |text: &str| -> std::collections::BTreeSet<String> {
        text.lines()
            .map(str::trim)
            .filter(|l| l.starts_with("CONFIG_") && !toolchain(l))
            .map(str::to_owned)
            .collect()
    };
    let (a, b) = (set(locked), set(made));
    let mut out: Vec<String> = a.difference(&b).map(|l| format!("- {l}")).collect();
    out.extend(b.difference(&a).map(|l| format!("+ {l}")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn the_manifest_is_json_with_every_file() {
        let dir = std::env::temp_dir().join(format!("xtask-manifest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), b"abc").unwrap();
        let mut m = Manifest::new("0.1.0", "c0ffee", true, 2);
        m.kernel("6.18.58", "aa", "bb");
        m.file("Image", &dir.join("a")).unwrap();
        m.file("init\"x", &dir.join("a")).unwrap();
        let text = m.json();
        assert!(text.contains(
            r#""Image": {"bytes": 3, "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}"#
        ));
        assert!(text.contains(r#""init\"x""#));
        assert!(text.contains(r#""guest_proto": 2,"#) && text.contains(r#""dirty": true,"#));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_configuration_differs_by_its_options_not_its_toolchain() {
        let lock = "# c\nCONFIG_A=y\nCONFIG_CC_VERSION_TEXT=\"gcc 12\"\nCONFIG_B=y\n";
        let made = "CONFIG_A=y\nCONFIG_CC_VERSION_TEXT=\"gcc 13\"\nCONFIG_C=y\n";
        assert_eq!(
            config_differences(lock, made),
            ["- CONFIG_B=y", "+ CONFIG_C=y"]
        );
        assert!(config_differences(lock, lock).is_empty());
    }
}
