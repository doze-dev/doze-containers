//! The Linux host the engine runs on when there is no VM: what it has (for `dzc-test doctor` and the daemon's refusal
//! to start without it), its routes and resolvers (for the engine's networks), and how its kernel mounts EROFS
//! layer files.
//!
//! Everything here reads files (`/proc`, `/sys`, `/boot`, `/etc`); the parsers are pure and tested on any
//! system. On a machine that is not Linux the readers find nothing, which the callers treat as "not known".

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use doze_runspec::net::Cidr;
use serde::Serialize;

mod checks;
pub mod doctor;
pub mod foreign;

pub use checks::{Check, Found, cgroup_controllers, checks, config_value, kernel_config, missing};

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
    parse_route_table(table)
        .into_iter()
        .map(|(_, cidr)| cidr)
        .collect()
}

/// [`parse_routes`], each with the interface it goes out of.
#[must_use]
pub fn parse_route_table(table: &str) -> Vec<(String, Cidr)> {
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
            all.push(((*iface).to_owned(), cidr));
        }
    }
    all
}

/// The IPv4 routing table with interfaces (`/proc/net/route`), the engine's own bridges left out.
#[must_use]
pub fn route_table() -> Vec<(String, Cidr)> {
    parse_route_table(&read("/proc/net/route"))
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
