//! What the host has, checked one thing at a time: root, cgroup v2 and its controllers, the kernel's modules
//! and options; for `dzc-test doctor` and the daemon's refusal to start without them.

use std::path::Path;

use serde::Serialize;

use super::{effective_uid, kernel_release, read};

/// What is known of one thing the engine needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Found {
    /// There.
    Yes,
    /// Not there: the kernel's configuration or the module list says so.
    No,
    /// Could not be told from what this user can read.
    Unknown,
}

/// One check of the host, as `dzc-test doctor` prints it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// What is checked (`overlayfs`, `cgroup2 memory`).
    pub name: String,
    /// The answer.
    pub found: Found,
    /// Whether the engine cannot run without it.
    pub required: bool,
    /// Where the answer came from, or what to do.
    pub detail: String,
}

/// The kernel's build configuration: `/proc/config.gz` or `/boot/config-RELEASE`; empty when neither is readable.
#[must_use]
pub fn kernel_config() -> (String, String) {
    if let Ok(bytes) = std::fs::read("/proc/config.gz") {
        let mut text = String::new();
        if std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&bytes[..]), &mut text)
            .is_ok()
        {
            return (text, "/proc/config.gz".to_owned());
        }
    }
    let boot = format!("/boot/config-{}", kernel_release());
    let text = read(&boot);
    if text.is_empty() {
        (String::new(), String::new())
    } else {
        (text, boot)
    }
}

/// `y`, `m`, `n` (not set) or `None` (the option is not in the text) for one option of a kernel configuration.
#[must_use]
pub fn config_value(config: &str, option: &str) -> Option<char> {
    for line in config.lines() {
        if let Some(rest) = line.strip_prefix(option) {
            if let Some(value) = rest.strip_prefix('=') {
                return value.chars().next();
            }
        } else if line == format!("# {option} is not set") {
            return Some('n');
        }
    }
    None
}

/// What the host says about a kernel module or built-in: loaded (`/sys/module`), a file system the kernel lists,
/// built in or loadable per `/lib/modules`, or set in the kernel's configuration.
struct Kernel {
    config: String,
    config_from: String,
    filesystems: String,
    builtin: String,
    modules: String,
}

impl Kernel {
    fn read() -> Self {
        let (config, config_from) = kernel_config();
        let release = kernel_release();
        Self {
            config,
            config_from,
            filesystems: read("/proc/filesystems"),
            builtin: read(format!("/lib/modules/{release}/modules.builtin")),
            modules: read(format!("/lib/modules/{release}/modules.dep")),
        }
    }

    /// `module` (`erofs`, `nf_tables`), its configuration `option`, and for a file system its name.
    fn has(&self, module: &str, option: &str, filesystem: Option<&str>) -> (Found, String) {
        let listed = filesystem.is_some_and(|fs| {
            self.filesystems
                .lines()
                .any(|l| l.split_whitespace().last() == Some(fs))
        });
        if listed {
            return (Found::Yes, "/proc/filesystems".to_owned());
        }
        if Path::new("/sys/module").join(module).exists() {
            return (Found::Yes, format!("/sys/module/{module}"));
        }
        let file = format!("/{module}.ko");
        let in_list = |list: &str| {
            list.lines().any(|l| {
                let path = l.split(':').next().unwrap_or_default();
                path.ends_with(&file)
                    || path.contains(&format!("{file}."))
                    || path.ends_with(&file.replace('_', "-"))
            })
        };
        if in_list(&self.builtin) {
            return (Found::Yes, "built in (modules.builtin)".to_owned());
        }
        if in_list(&self.modules) {
            return (Found::Yes, "a module, loaded on first use".to_owned());
        }
        match config_value(&self.config, option) {
            Some('y') => (Found::Yes, format!("{option}=y ({})", self.config_from)),
            Some('m') => (Found::Yes, format!("{option}=m ({})", self.config_from)),
            Some(_) => (
                Found::No,
                format!("{option} is not set ({})", self.config_from),
            ),
            None if !self.modules.is_empty() => (
                Found::No,
                "neither loaded, built in nor among the modules".to_owned(),
            ),
            None => (
                Found::Unknown,
                "no kernel configuration or module list readable".to_owned(),
            ),
        }
    }

    fn option(&self, option: &str) -> (Found, String) {
        match config_value(&self.config, option) {
            Some('y' | 'm') => (Found::Yes, format!("{option} ({})", self.config_from)),
            Some(_) => (
                Found::No,
                format!("{option} is not set ({})", self.config_from),
            ),
            None if self.config.is_empty() => (
                Found::Unknown,
                "the kernel's configuration is not readable".to_owned(),
            ),
            None => (
                Found::No,
                format!("{option} is not in {}", self.config_from),
            ),
        }
    }
}

fn check(name: &str, required: bool, (found, detail): (Found, String)) -> Check {
    Check {
        name: name.to_owned(),
        found,
        required,
        detail,
    }
}

fn exists(path: &str) -> (Found, String) {
    if Path::new(path).exists() {
        (Found::Yes, path.to_owned())
    } else {
        (Found::No, format!("{path} is not there"))
    }
}

/// The cgroup v2 controllers available at the root (`/sys/fs/cgroup/cgroup.controllers`); `None` without a
/// cgroup v2 hierarchy there.
#[must_use]
pub fn cgroup_controllers() -> Option<Vec<String>> {
    std::fs::read_to_string("/sys/fs/cgroup/cgroup.controllers")
        .ok()
        .map(|text| text.split_whitespace().map(str::to_owned).collect())
}

/// Everything the engine needs of a Linux host, and what helps to know. `root` is whether this process is root
/// (the daemon must be; `dzc-test doctor` need not be, and says what it could not see).
#[must_use]
pub fn checks() -> Vec<Check> {
    let kernel = Kernel::read();
    let mut all = vec![root_check()];
    all.extend(cgroup_checks());
    all.extend(kernel_checks(&kernel));
    all
}

fn root_check() -> Check {
    let found = if effective_uid() == Some(0) {
        (Found::Yes, "the daemon runs as root".to_owned())
    } else {
        (
            Found::No,
            "the daemon must run as root (namespaces, cgroups, mounts, netlink); dzc-test doctor need not"
                .to_owned(),
        )
    };
    check("root", true, found)
}

fn cgroup_checks() -> Vec<Check> {
    let controllers = cgroup_controllers();
    let mut all = vec![check(
        "cgroup v2",
        true,
        match &controllers {
            Some(list) => (Found::Yes, format!("/sys/fs/cgroup: {}", list.join(" "))),
            None => (
                Found::No,
                "no cgroup v2 hierarchy at /sys/fs/cgroup (cgroup v1 or hybrid is not supported)"
                    .to_owned(),
            ),
        },
    )];
    for (controller, required) in [
        ("memory", true),
        ("pids", true),
        ("cpu", false),
        ("io", false),
        ("cpuset", false),
    ] {
        let found = match &controllers {
            Some(list) if list.iter().any(|c| c == controller) => {
                (Found::Yes, "at the root".to_owned())
            }
            Some(_) => (Found::No, "not available at the root".to_owned()),
            None => (Found::Unknown, "no cgroup v2".to_owned()),
        };
        all.push(check(&format!("cgroup {controller}"), required, found));
    }
    all.push(check("cgroup freezer", true, freezer()));
    all
}

fn kernel_checks(kernel: &Kernel) -> Vec<Check> {
    let mut all = vec![
        check(
            "overlayfs",
            true,
            kernel.has("overlay", "CONFIG_OVERLAY_FS", Some("overlay")),
        ),
        check(
            "EROFS",
            true,
            kernel.has("erofs", "CONFIG_EROFS_FS", Some("erofs")),
        ),
        check(
            "EROFS from a file (kernel option)",
            false,
            kernel.option("CONFIG_EROFS_FS_BACKED_BY_FILE"),
        ),
        check(
            "loop devices",
            false,
            kernel.has("loop", "CONFIG_BLK_DEV_LOOP", None),
        ),
        check(
            "nftables",
            true,
            kernel.has("nf_tables", "CONFIG_NF_TABLES", None),
        ),
        check(
            "nftables NAT",
            true,
            kernel.has("nft_nat", "CONFIG_NFT_NAT", None),
        ),
        check(
            "nftables masquerade",
            true,
            kernel.has("nft_masq", "CONFIG_NFT_MASQ", None),
        ),
        check(
            "connection tracking",
            true,
            kernel.has("nf_conntrack", "CONFIG_NF_CONNTRACK", None),
        ),
        check("veth", true, kernel.has("veth", "CONFIG_VETH", None)),
        check("bridge", true, kernel.has("bridge", "CONFIG_BRIDGE", None)),
        check("network namespaces", true, exists("/proc/self/ns/net")),
        check("pid namespaces", true, exists("/proc/self/ns/pid")),
        check("cgroup namespaces", true, exists("/proc/self/ns/cgroup")),
        check("user namespaces", false, exists("/proc/self/ns/user")),
    ];
    let seccomp = read("/proc/self/status")
        .lines()
        .find(|l| l.starts_with("Seccomp:"))
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "));
    all.push(check(
        "seccomp filters",
        true,
        match seccomp {
            Some(line) => (Found::Yes, line),
            None => (Found::No, "no Seccomp line in /proc/self/status".to_owned()),
        },
    ));
    all.push(check(
        "BPF device filter (cgroup BPF)",
        true,
        kernel.option("CONFIG_CGROUP_BPF"),
    ));
    all
}

/// The cgroup v2 freezer: `cgroup.freeze` in any cgroup below the root (the root has none).
fn freezer() -> (Found, String) {
    let Ok(entries) = std::fs::read_dir("/sys/fs/cgroup") else {
        return (Found::Unknown, "/sys/fs/cgroup is not readable".to_owned());
    };
    for entry in entries.flatten() {
        if entry.path().join("cgroup.freeze").exists() {
            return (
                Found::Yes,
                entry.path().join("cgroup.freeze").display().to_string(),
            );
        }
    }
    (
        Found::No,
        "no cgroup.freeze under /sys/fs/cgroup (Linux 5.2 has it)".to_owned(),
    )
}

/// The required checks that say "missing": the daemon refuses to start, naming each.
#[must_use]
pub fn missing(all: &[Check]) -> Vec<&Check> {
    all.iter()
        .filter(|c| c.required && c.found == Found::No)
        .collect()
}
