//! What the kernel can do, read from the text of a few `/proc` and cgroup files, and what the agent needs of it.

use doze_containers_proto::guest::Capabilities;
use doze_containers_proto::{ErrorCode, Fault};

/// The texts the probe reads, each empty when its file is missing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Evidence {
    /// `uname -r`
    pub kernel: String,
    /// `uname -m`
    pub machine: String,
    /// `/proc/filesystems`
    pub filesystems: String,
    /// `cgroup.controllers` of the cgroup that holds the containers.
    pub controllers: String,
    /// `/proc/meminfo`
    pub meminfo: String,
    /// How many CPUs are online.
    pub cpus: u32,
    /// Whether the containers' cgroup has a `cgroup.freeze` file (made for the probe in a child cgroup).
    pub freezer: bool,
    /// Whether `/proc/sys/kernel/seccomp` is there.
    pub seccomp: bool,
    /// Whether the kernel took a device program for a cgroup (`bpf(2)` with `BPF_PROG_TYPE_CGROUP_DEVICE`):
    /// found out by loading one.
    pub device_filter: bool,
    /// Whether `/proc/self/ns/user` is there.
    pub userns: bool,
    /// Whether `/proc/sys/fs/binfmt_misc` is there.
    pub binfmt_misc: bool,
    /// The text of the kernel's `binfmt_misc` entry for Rosetta (`translate::NAME`); empty when there is none.
    pub rosetta: String,
}

fn has_filesystem(filesystems: &str, name: &str) -> bool {
    filesystems
        .lines()
        .any(|line| line.split_whitespace().next_back() == Some(name))
}

/// The architecture as images name it.
#[must_use]
pub fn architecture(machine: &str) -> String {
    match machine {
        "aarch64" | "arm64" => "arm64".to_owned(),
        "x86_64" => "amd64".to_owned(),
        other => other.to_owned(),
    }
}

/// The architectures of images this agent runs, as images name them: its own first, then `amd64` when Rosetta
/// is the kernel's interpreter for x86-64 programs (which only an arm64 machine can have).
#[must_use]
pub fn architectures(machine: &str, rosetta: bool) -> Vec<String> {
    let own = architecture(machine);
    let translated = (rosetta && own == "arm64").then(|| "amd64".to_owned());
    std::iter::once(own).chain(translated).collect()
}

/// The capabilities frame for this kernel.
#[must_use]
pub fn capabilities(evidence: &Evidence) -> Capabilities {
    let mut features = Vec::new();
    let mut add = |name: &str, there: bool| {
        if there {
            features.push(name.to_owned());
        }
    };
    let fs = |name: &str| has_filesystem(&evidence.filesystems, name);
    add("erofs", fs("erofs"));
    add("overlayfs", fs("overlay"));
    add("cgroup2", fs("cgroup2"));
    add("cgroup.freeze", evidence.freezer);
    add("cgroup.devices", evidence.device_filter);
    for controller in evidence.controllers.split_whitespace() {
        add(&format!("cgroup.{controller}"), true);
    }
    add("seccomp", evidence.seccomp);
    add("userns", evidence.userns);
    add("virtiofs", fs("virtiofs"));
    add("binfmt_misc", evidence.binfmt_misc || fs("binfmt_misc"));
    let rosetta = crate::translate::registered(&evidence.rosetta, crate::translate::INTERPRETER);
    add("rosetta", rosetta);
    let memory_kb = evidence
        .meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kb| kb.parse::<u64>().ok())
        .unwrap_or(0);
    Capabilities {
        kernel: evidence.kernel.clone(),
        features,
        architectures: architectures(&evidence.machine, rosetta),
        cpus: evidence.cpus,
        memory_bytes: memory_kb.saturating_mul(1024),
    }
}

/// What a container cannot be run without. `erofs` is needed only where layers arrive as block devices (the VM).
#[must_use]
pub fn required(block_layers: bool) -> Vec<&'static str> {
    let mut needed = vec![
        "overlayfs",
        "cgroup2",
        "cgroup.freeze",
        "cgroup.devices",
        "cgroup.memory",
        "cgroup.pids",
        "seccomp",
    ];
    if block_layers {
        needed.insert(0, "erofs");
    }
    needed
}

/// The needed features this kernel lacks, by name; empty when it can run containers.
#[must_use]
pub fn missing(capabilities: &Capabilities, block_layers: bool) -> Vec<String> {
    required(block_layers)
        .into_iter()
        .filter(|name| !capabilities.features.iter().any(|f| f == name))
        .map(str::to_owned)
        .collect()
}

/// Refuses a kernel that lacks a needed feature, naming every one that is missing.
///
/// # Errors
/// [`ErrorCode::Host`] with the names.
pub fn check(capabilities: &Capabilities, block_layers: bool) -> Result<(), Fault> {
    let missing = missing(capabilities, block_layers);
    if missing.is_empty() {
        return Ok(());
    }
    let message = format!(
        "the kernel {} cannot run containers: it lacks {}",
        capabilities.kernel,
        missing.join(", ")
    );
    let hint = "build the guest kernel with the options in crates/doze-containers/assets/kernel/run.config";
    let mut fault = Fault::new(ErrorCode::Host, message);
    fault.hint = Some(hint.to_owned());
    Err(fault)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ours() -> Evidence {
        Evidence {
            kernel: "6.18.58".into(),
            machine: "aarch64".into(),
            filesystems: "nodev\tsysfs\nnodev\ttmpfs\nnodev\tproc\nnodev\tcgroup2\nnodev\tdevpts\n\terofs\nnodev\toverlay\n".into(),
            controllers: "cpuset cpu memory pids\n".into(),
            meminfo: "MemTotal:        1013572 kB\nMemFree:          980000 kB\n".into(),
            cpus: 2,
            freezer: true,
            seccomp: true,
            device_filter: true,
            userns: true,
            binfmt_misc: false,
            rosetta: String::new(),
        }
    }

    #[test]
    fn rosetta_adds_amd64_and_only_when_the_kernel_says_it_is_in_force() {
        let entry = "enabled\ninterpreter /run/rosetta/rosetta\nflags: OCF\n";
        let mut evidence = ours();
        evidence.binfmt_misc = true;
        evidence.rosetta = entry.into();
        let caps = capabilities(&evidence);
        assert_eq!(caps.architectures, vec!["arm64", "amd64"]);
        assert!(
            caps.features
                .ends_with(&["binfmt_misc".to_owned(), "rosetta".to_owned()])
        );
        evidence.rosetta = entry.replace("enabled", "disabled");
        let caps = capabilities(&evidence);
        assert_eq!(caps.architectures, vec!["arm64"]);
        assert!(!caps.features.contains(&"rosetta".to_owned()));
        // Another translator under the same name is not Rosetta.
        evidence.rosetta = "enabled\ninterpreter /usr/bin/qemu-x86_64\n".into();
        assert_eq!(capabilities(&evidence).architectures, vec!["arm64"]);
        assert_eq!(architectures("aarch64", true), ["arm64", "amd64"]);
        assert_eq!(architectures("aarch64", false), ["arm64"]);
        assert_eq!(
            architectures("x86_64", true),
            ["amd64"],
            "an x86-64 machine needs no translator"
        );
    }

    #[test]
    fn our_kernel_passes_and_is_described() {
        let caps = capabilities(&ours());
        assert_eq!(caps.kernel, "6.18.58");
        assert_eq!(caps.architectures, vec!["arm64"]);
        assert_eq!(caps.cpus, 2);
        assert_eq!(caps.memory_bytes, 1_013_572 * 1024);
        assert_eq!(
            caps.features,
            [
                "erofs",
                "overlayfs",
                "cgroup2",
                "cgroup.freeze",
                "cgroup.devices",
                "cgroup.cpuset",
                "cgroup.cpu",
                "cgroup.memory",
                "cgroup.pids",
                "seccomp",
                "userns"
            ]
        );
        assert!(check(&caps, true).is_ok());
    }

    #[test]
    fn a_missing_feature_is_refused_by_name() {
        let mut evidence = ours();
        evidence.filesystems = "nodev\tproc\nnodev\tcgroup2\n\text4\n".into();
        evidence.controllers = "cpu pids".into();
        let caps = capabilities(&evidence);
        let fault = check(&caps, true).unwrap_err();
        assert_eq!(fault.code, ErrorCode::Host);
        assert_eq!(
            fault.message,
            "the kernel 6.18.58 cannot run containers: it lacks erofs, overlayfs, cgroup.memory"
        );
        // On a Linux host with directory layers, erofs is not asked for.
        assert!(
            check(&caps, false)
                .unwrap_err()
                .message
                .ends_with("lacks overlayfs, cgroup.memory")
        );
        // A name that merely contains another is not a match.
        evidence.filesystems = "nodev\toverlayfs2\n".into();
        assert!(
            !capabilities(&evidence)
                .features
                .contains(&"overlayfs".to_owned())
        );
    }

    #[test]
    fn nothing_readable_is_everything_missing() {
        let caps = capabilities(&Evidence::default());
        assert!(caps.features.is_empty());
        assert_eq!(caps.memory_bytes, 0);
        assert!(check(&caps, false).is_err());
        assert_eq!(architecture("x86_64"), "amd64");
        assert_eq!(architecture("riscv64"), "riscv64");
    }
}
