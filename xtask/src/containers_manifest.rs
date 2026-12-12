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

/// What a written `manifest.json` says, read back. doze's `cargo xtask app-bundle` (doze-dev/doze) reads the engine's
/// manifest with its own copy of this before bundling a release; here it is the tests' round trip, which holds
/// [`Manifest::json`] to the shape that reader takes (one file per line; anything else is refused).
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Written {
    pub(crate) engine: String,
    pub(crate) commit: String,
    pub(crate) dirty: bool,
    /// Each file's name, size and sha256.
    pub(crate) files: Vec<(String, u64, String)>,
}

#[cfg(test)]
impl Written {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let value = |key: &str| {
            let prefix = format!("\"{key}\": ");
            text.lines()
                .find_map(|l| l.trim().strip_prefix(prefix.as_str())?.strip_suffix(','))
                .ok_or_else(|| format!("manifest.json has no \"{key}\""))
        };
        let string = |key: &str| -> Result<String, String> {
            let v = value(key)?;
            v.strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .filter(|v| !v.contains(['"', '\\']))
                .map(str::to_owned)
                .ok_or_else(|| format!("manifest.json: \"{key}\" is not a plain string: {v}"))
        };
        let mut files = Vec::new();
        let mut inside = false;
        for line in text.lines().map(str::trim) {
            if line == "\"files\": {" {
                inside = true;
            } else if inside && line == "}" {
                inside = false;
            } else if inside {
                files.push(
                    file_line(line)
                        .ok_or_else(|| format!("manifest.json: unreadable file line {line}"))?,
                );
            }
        }
        Ok(Self {
            engine: string("engine")?,
            commit: string("commit")?,
            dirty: value("dirty")? == "true",
            files,
        })
    }

    /// A file's size and sha256, if the manifest names it.
    pub(crate) fn file(&self, name: &str) -> Option<(u64, &str)> {
        self.files
            .iter()
            .find(|(n, ..)| n == name)
            .map(|(_, bytes, sha)| (*bytes, sha.as_str()))
    }
}

/// `"name": {"bytes": N, "sha256": "hex"}`, with or without its comma.
#[cfg(test)]
fn file_line(line: &str) -> Option<(String, u64, String)> {
    let line = line.strip_suffix(',').unwrap_or(line);
    let (name, rest) = line.strip_prefix('"')?.split_once("\": {\"bytes\": ")?;
    let (bytes, rest) = rest.split_once(", \"sha256\": \"")?;
    let sha = rest.strip_suffix("\"}")?;
    let plain = !name.contains(['"', '\\']);
    let hex = sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if !(plain && hex) {
        return None;
    }
    Some((name.to_owned(), bytes.parse().ok()?, sha.to_owned()))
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
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn a_written_manifest_reads_back_and_a_foreign_one_is_refused() {
        let dir = std::env::temp_dir().join(format!("xtask-written-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), b"abc").unwrap();
        let mut m = Manifest::new("0.1.0", "c0ffee", false, 2);
        m.kernel("6.18.58", "aa", "bb");
        m.file("Image", &dir.join("a")).unwrap();
        m.file("doze-vmm", &dir.join("a")).unwrap();
        let read = Written::parse(&m.json()).unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(
            (read.engine.as_str(), read.commit.as_str(), read.dirty),
            ("0.1.0", "c0ffee", false)
        );
        assert_eq!(read.files.len(), 2);
        assert_eq!(read.file("doze-vmm"), Some((3, abc)));
        assert_eq!(read.file("initramfs.cpio"), None);
        // Not this task's shape: refused rather than half read.
        assert!(Written::parse("{\"engine\": \"0.1.0\"}").is_err());
        let odd = m.json().replace("\"bytes\": 3,", "\"bytes\": three,");
        assert!(
            Written::parse(&odd)
                .unwrap_err()
                .contains("unreadable file line")
        );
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

    /// The agent's nftables rules need these (`doze-guest`'s `nft`): a kernel without one refuses the whole batch,
    /// and a container loses its names' roads to the Mac. `ct mark` (the UDP road, decision 0026) was missing once,
    /// which only a Mac run found.
    #[test]
    fn the_kernel_has_every_firewall_feature_the_agents_rules_use() {
        let lock = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/doze-containers/assets/kernel/config.lock");
        let lock = std::fs::read_to_string(lock).unwrap();
        for option in [
            "NF_TABLES",
            "NF_TABLES_INET",
            "NF_CONNTRACK",
            "NF_CONNTRACK_MARK",
            "NFT_CT",
            "NFT_NAT",
            "NFT_MASQ",
        ] {
            let line = format!("CONFIG_{option}=y");
            assert!(
                lock.lines().any(|l| l == line),
                "{line} is not in config.lock"
            );
        }
    }
}
