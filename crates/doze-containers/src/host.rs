//! The Linux host the engine runs on when there is no VM: what it has (for `dzc doctor` and the daemon's refusal
//! to start without it), its routes and resolvers (for the engine's networks), and how its kernel mounts EROFS
//! layer files.
//!
//! Everything here reads files (`/proc`, `/sys`, `/boot`, `/etc`); the parsers are pure and tested on any
//! system. On a machine that is not Linux the readers find nothing, which the callers treat as "not known".

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use doze_runspec::net::Cidr;
use serde::Serialize;

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// The effective user id from `/proc/self/status`; `None` where there is no such file.
#[must_use]
pub fn effective_uid() -> Option<u32> {
    parse_effective_uid(&read("/proc/self/status"))
}

/// The second number of the `Uid:` line (real, effective, saved, file system).
#[must_use]
pub fn parse_effective_uid(status: &str) -> Option<u32> {
    let line = status.lines().find(|l| l.starts_with("Uid:"))?;
    line.split_whitespace().nth(2)?.parse().ok()
}

/// The kernel's architecture (`uname -m`, `/proc/sys/kernel/arch`); this build's where that is not readable. They
/// differ under a translator (an x86-64 build under Rosetta on an arm64 kernel).
#[must_use]
pub fn kernel_machine() -> String {
    let read = read("/proc/sys/kernel/arch").trim().to_owned();
    if read.is_empty() {
        std::env::consts::ARCH.to_owned()
    } else {
        read
    }
}

/// The kernel's release (`uname -r`).
#[must_use]
pub fn kernel_release() -> String {
    read("/proc/sys/kernel/osrelease").trim().to_owned()
}

/// The destinations of the IPv4 routing table (`/proc/net/route`), the default route and the engine's own
/// bridges (`dzc0`, `dz-...`) left out: what a new network's subnet must not overlap.
#[must_use]
pub fn routes() -> Vec<Cidr> {
    parse_routes(&read("/proc/net/route"))
}

/// Whether an interface is one of the engine's bridges on a Linux host.
#[must_use]
pub fn is_ours(interface: &str) -> bool {
    interface == crate::engine::HOST_BRIDGE
        || interface.starts_with(crate::engine::HOST_BRIDGE_PREFIX)
}

/// `/proc/net/route`: a header, then `Iface Destination Gateway Flags RefCnt Use Metric Mask ...`, addresses as
/// eight hexadecimal digits in the machine's byte order.
#[must_use]
pub fn parse_routes(table: &str) -> Vec<Cidr> {
    // The kernel prints each `__be32` as a number in the machine's own byte order: its bytes are the address.
    let hex = |text: &str| u32::from_str_radix(text, 16).ok();
    let mut all = Vec::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (Some(iface), Some(dest), Some(mask)) = (fields.first(), fields.get(1), fields.get(7))
        else {
            continue;
        };
        let (Some(dest), Some(mask)) = (hex(dest), hex(mask)) else {
            continue;
        };
        if mask == 0 || is_ours(iface) {
            continue;
        }
        let prefix = u8::try_from(mask.count_ones()).unwrap_or(32);
        if let Some(cidr) = Cidr::new(IpAddr::from(dest.to_ne_bytes()), prefix) {
            all.push(cidr);
        }
    }
    all
}

/// Docker's resolvers when the host has none a container can use.
pub const FALLBACK_RESOLVERS: [&str; 2] = ["8.8.8.8", "8.8.4.4"];

/// The resolvers containers on the default bridge are given, as Docker gives them on Linux: the host's
/// `/etc/resolv.conf`, or systemd-resolved's list of the real servers when that names only its loopback stub;
/// loopback addresses left out (a container has its own loopback); Google's when nothing is left.
#[must_use]
pub fn resolvers() -> Vec<IpAddr> {
    let plain = parse_resolvers(&read("/etc/resolv.conf"));
    let usable = if plain.iter().all(IpAddr::is_loopback) {
        parse_resolvers(&read("/run/systemd/resolve/resolv.conf"))
    } else {
        plain
    };
    let usable: Vec<IpAddr> = usable.into_iter().filter(|a| !a.is_loopback()).collect();
    if usable.is_empty() {
        FALLBACK_RESOLVERS
            .iter()
            .filter_map(|a| a.parse().ok())
            .collect()
    } else {
        usable
    }
}

/// The `nameserver` lines of a resolv.conf.
#[must_use]
pub fn parse_resolvers(text: &str) -> Vec<IpAddr> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("nameserver"))
        .filter_map(|rest| rest.split_whitespace().next())
        .filter_map(|a| a.split('%').next()?.parse().ok())
        .collect()
}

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

/// One check of the host, as `dzc doctor` prints it.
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
/// (the daemon must be; `dzc doctor` need not be, and says what it could not see).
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
            "the daemon must run as root (namespaces, cgroups, mounts, netlink); dzc doctor need not"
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

/// About WSL, when this is WSL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Wsl {
    /// Whether this looks like WSL at all.
    pub is_wsl: bool,
    /// 1 or 2, when it can be told (WSL 1 has no real Linux kernel: `/proc/version` without `WSL2`).
    pub version: Option<u8>,
    /// `/proc/version`.
    pub proc_version: String,
    /// `WSL_DISTRO_NAME`.
    pub distro: Option<String>,
    /// Whether Windows programs can be started from here (`/proc/sys/fs/binfmt_misc/WSLInterop`, enabled).
    pub interop: Option<bool>,
    /// Whether systemd is process 1.
    pub systemd: bool,
}

/// Whether this is WSL, from `/proc/version` and the environment.
#[must_use]
pub fn wsl() -> Wsl {
    let proc_version = read("/proc/version").trim().to_owned();
    let lower = proc_version.to_ascii_lowercase();
    let is_wsl = lower.contains("microsoft") || std::env::var_os("WSL_DISTRO_NAME").is_some();
    let version = is_wsl.then(|| if lower.contains("wsl2") { 2 } else { 1 });
    let interop = ["WSLInterop", "WSLInterop-late"]
        .iter()
        .map(|n| read(format!("/proc/sys/fs/binfmt_misc/{n}")))
        .find(|t| !t.is_empty())
        .map(|t| t.starts_with("enabled"));
    Wsl {
        is_wsl,
        version,
        proc_version,
        distro: std::env::var("WSL_DISTRO_NAME").ok(),
        interop,
        systemd: read("/proc/1/comm").trim() == "systemd",
    }
}

/// The distribution's name (`PRETTY_NAME` of `/etc/os-release`).
#[must_use]
pub fn os_name() -> String {
    read("/etc/os-release")
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_owned())
        .unwrap_or_default()
}

/// How this kernel mounts an EROFS layer file, found by doing it: `file` (the kernel mounts the file itself),
/// `loop` (it says `ENOTBLK`: the agent puts layers behind loop devices), or why it could not be told. Needs root;
/// makes a tiny EROFS image in `scratch` and mounts it there for a moment. `scratch` must be on the file system
/// the layers are on: the kernel mounts a file only from a file system that reads pages through the page cache
/// (ext4, xfs, btrfs), and answers `ENOTBLK` for one on tmpfs as an older kernel does for any file.
///
/// # Errors
/// The probe could not be made or the kernel refused the mount for another reason.
pub fn probe_layer_mounts(scratch: &Path) -> Result<&'static str, String> {
    #[cfg(target_os = "linux")]
    {
        use doze_fs::fs::{Fs, RealFs};
        std::fs::create_dir_all(scratch).map_err(|e| e.to_string())?;
        let image = scratch.join("probe.erofs");
        let at = scratch.join("probe.mnt");
        let _ = rustix::mount::unmount(&at, rustix::mount::UnmountFlags::DETACH);
        std::fs::create_dir_all(&at).map_err(|e| e.to_string())?;
        let (file, _) = RealFs.open_or_create(&image).map_err(|e| e.to_string())?;
        // An empty layer: a tar of two zero blocks.
        let empty = [0u8; 1024];
        doze_oci::write_erofs(
            &empty[..],
            doze_oci::LayerKind::Tar,
            &doze_oci::LayerLimits::default(),
            &file,
            &mut doze_oci::DirIndex::new(),
        )
        .map_err(|e| format!("making a probe image: {e}"))?;
        let flags = rustix::mount::MountFlags::RDONLY;
        let answer = rustix::mount::mount(&image, &at, "erofs", flags, None::<&std::ffi::CStr>);
        let result = match answer {
            Ok(()) => {
                let _ = rustix::mount::unmount(&at, rustix::mount::UnmountFlags::empty());
                Ok("file")
            }
            Err(rustix::io::Errno::NOTBLK) => Ok("loop"),
            Err(rustix::io::Errno::NODEV) => {
                Err("the kernel has no EROFS (module not available)".to_owned())
            }
            Err(e) => Err(format!("mounting a probe EROFS image: {e}")),
        };
        let _ = std::fs::remove_dir(&at);
        let _ = std::fs::remove_file(&image);
        result
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = scratch;
        Err("not a Linux host".to_owned())
    }
}

/// Where the engine keeps things on a Linux host when nothing else is said.
#[must_use]
pub fn default_dirs() -> (PathBuf, PathBuf, PathBuf) {
    let assets = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("/usr/local/lib/doze-containers"));
    (
        PathBuf::from("/var/lib/doze-containers"),
        PathBuf::from("/run/doze-containers"),
        assets,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_effective_uid_is_the_second_number() {
        let status = "Name:\tdzc\nUid:\t1000\t0\t0\t0\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_effective_uid(status), Some(0));
        assert_eq!(parse_effective_uid("Name:\tx\n"), None);
    }

    #[test]
    fn routes_are_read_without_the_default_and_our_bridges() {
        let table = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
            eth0\t00000000\t0105A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
            eth0\t0005A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n\
            docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n\
            dzc0\t0000D20A\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n\
            dz-0123456789ab\t0000D30A\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n";
        let got: Vec<String> = parse_routes(table)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(got, ["192.168.5.0/24", "172.17.0.0/16"]);
    }

    #[test]
    fn resolvers_skip_loopback_stubs_and_read_nameserver_lines() {
        let resolved = "# stub\nnameserver 127.0.0.53\noptions edns0 trust-ad\nsearch lan\n";
        assert_eq!(
            parse_resolvers(resolved),
            vec!["127.0.0.53".parse::<IpAddr>().unwrap()]
        );
        let real = "nameserver 192.168.5.3\nnameserver fe80::1%eth0\n";
        assert_eq!(
            parse_resolvers(real),
            vec![
                "192.168.5.3".parse::<IpAddr>().unwrap(),
                "fe80::1".parse().unwrap()
            ]
        );
    }

    #[test]
    fn a_kernel_configuration_says_y_m_or_not_set() {
        let config =
            "CONFIG_EROFS_FS=m\n# CONFIG_EROFS_FS_BACKED_BY_FILE is not set\nCONFIG_VETH=y\n";
        assert_eq!(config_value(config, "CONFIG_EROFS_FS"), Some('m'));
        assert_eq!(
            config_value(config, "CONFIG_EROFS_FS_BACKED_BY_FILE"),
            Some('n')
        );
        assert_eq!(config_value(config, "CONFIG_VETH"), Some('y'));
        assert_eq!(config_value(config, "CONFIG_BRIDGE"), None);
        // An option whose name begins another's is not taken for it.
        assert_eq!(
            config_value("CONFIG_EROFS_FS_XATTR=y\n", "CONFIG_EROFS_FS"),
            None
        );
    }
}

/// Another program's firewall that drops forwarded traffic, and the engine's way through it.
///
/// Every base chain on the forward hook sees each forwarded packet, and an accept in one table is not final: a
/// drop in another wins. Docker sets iptables' `FORWARD` policy to drop the first time it starts (and leaves it
/// so when it stops); ufw has it by default. The engine's containers would then reach nothing outside. Docker's
/// documented place for other programs' rules is its `DOCKER-USER` chain; without Docker, the top of `FORWARD`.
/// Two rules, with the host's own `iptables` (so iptables-nft and iptables-legacy hosts alike keep tables their
/// tools understand), for every engine bridge at once (`dz+` is `dzc0` and every `dz-...`): what leaves an engine
/// bridge, and replies coming back to one. Nothing new is let into a container: the engine's own forward chain
/// judges that, as before.
pub mod foreign {
    use std::process::Command;

    /// The rules, as `iptables` arguments after the chain.
    pub const RULES: [&[&str]; 3] = [
        &["-i", "dz+", "-j", "ACCEPT"],
        // A published port the kernel translated into a container (the agent's `doze_containers_ports` table).
        &[
            "-o",
            "dz+",
            "-m",
            "conntrack",
            "--ctstate",
            "DNAT",
            "-j",
            "ACCEPT",
        ],
        &[
            "-o",
            "dz+",
            "-m",
            "conntrack",
            "--ctstate",
            "RELATED,ESTABLISHED",
            "-j",
            "ACCEPT",
        ],
    ];

    fn iptables(args: &[&str]) -> Option<(bool, String)> {
        let out = Command::new("iptables")
            .arg("-w")
            .args(args)
            .output()
            .ok()?;
        Some((
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ))
    }

    /// Whether a `FORWARD` listing (`iptables -S FORWARD`) drops what it does not know: its policy, or a last
    /// rule that drops or rejects everything.
    #[must_use]
    pub fn drops(listing: &str) -> bool {
        let policy = listing.lines().any(|l| l.trim() == "-P FORWARD DROP");
        let last = listing
            .lines()
            .rfind(|l| l.starts_with("-A FORWARD"))
            .unwrap_or_default();
        policy || last == "-A FORWARD -j DROP" || last.starts_with("-A FORWARD -j REJECT")
    }

    /// The chain the rules go in, if any must: `DOCKER-USER` when Docker made it, else `FORWARD` when it drops;
    /// `None` when nothing drops or there is no `iptables`.
    #[must_use]
    pub fn chain() -> Option<&'static str> {
        let (ok, listing) = iptables(&["-S", "FORWARD"])?;
        if !ok || !drops(&listing) {
            return None;
        }
        if listing.contains("-j DOCKER-USER") {
            Some("DOCKER-USER")
        } else {
            Some("FORWARD")
        }
    }

    /// Puts the rules in where they are needed and not there yet. Says what it did, for the daemon's log.
    #[must_use]
    pub fn let_through() -> Option<String> {
        let chain = chain()?;
        let mut added = 0;
        for rule in RULES.iter().rev() {
            let check: Vec<&str> = [&["-C", chain][..], rule].concat();
            if iptables(&check).is_some_and(|(present, _)| !present) {
                let insert: Vec<&str> = [&["-I", chain, "1"][..], rule].concat();
                if iptables(&insert).is_some_and(|(ok, _)| ok) {
                    added += 1;
                }
            }
        }
        (added > 0).then(|| {
            format!(
                "iptables' FORWARD drops what it does not know (Docker or ufw): {added} rule(s) added to {chain} for the engine's bridges (dz+)"
            )
        })
    }

    /// Takes the rules out again, from both places: the engine is stopping for good.
    pub fn withdraw() {
        for chain in ["DOCKER-USER", "FORWARD"] {
            for rule in RULES {
                let delete: Vec<&str> = [&["-D", chain][..], rule].concat();
                while iptables(&delete).is_some_and(|(ok, _)| ok) {}
            }
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn a_forward_chain_that_drops_is_told_by_its_policy_or_its_last_rule() {
            let docker =
                "-P FORWARD DROP\n-A FORWARD -j DOCKER-USER\n-A FORWARD -j DOCKER-FORWARD\n";
            assert!(super::drops(docker));
            assert!(!super::drops("-P FORWARD ACCEPT\n"));
            assert!(super::drops(
                "-P FORWARD ACCEPT\n-A FORWARD -i lo -j ACCEPT\n-A FORWARD -j DROP\n"
            ));
            assert!(super::drops(
                "-P FORWARD ACCEPT\n-A FORWARD -j REJECT --reject-with icmp-host-prohibited\n"
            ));
        }
    }
}
