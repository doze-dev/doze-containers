//! `doze-containersd --doctor --json`: what this host has for the engine, as one JSON document, so that `doze
//! doctor` can show it without linking the engine. On a Linux host the checks the daemon refuses to start without
//! (`checks`); on macOS virtualization and the data directory's file system. Both add the asset set and the
//! socket's path.

use std::path::Path;

use serde_json::{Value, json};

use super::{Check, Found, missing};
use crate::config::Config;

/// The file system a path is on (`apfs`, `hfs`, `smbfs`), read from the nearest directory of it that exists;
/// `None` where it cannot be told (another system than macOS, or nothing of the path exists).
#[must_use]
pub fn filesystem_of(path: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let existing = path.ancestors().find(|p| p.exists())?;
        let found = rustix::fs::statfs(existing).ok()?;
        let name: Vec<u8> = found
            .f_fstypename
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| c.to_ne_bytes()[0])
            .collect();
        Some(String::from_utf8_lossy(&name).into_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

/// Why DATA cannot be on a file system: the VM's data disk is a 64 GiB sparse file, which only APFS keeps sparse
/// on a Mac (HFS+ and exFAT write every byte of it out; a network file system has neither its flushes nor its
/// renames). `None` for APFS.
#[must_use]
pub fn data_refusal(filesystem: &str, data: &Path) -> Option<String> {
    (filesystem != "apfs").then(|| {
        format!(
            "the data directory {} is on {filesystem}, not APFS: the VM's data disk is a 64 GiB sparse file, which \
             only APFS keeps sparse. Put it on an APFS volume (--data DIR)",
            data.display()
        )
    })
}

fn check(name: &str, found: Found, detail: String) -> Check {
    Check {
        name: name.to_owned(),
        found,
        required: true,
        detail,
    }
}

fn mac_checks(config: &Config) -> Vec<Check> {
    let hv = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.hv_support"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    let virtualization = match hv.as_deref() {
        Some("1") => check("virtualization", Found::Yes, "kern.hv_support is 1".into()),
        Some(other) => check(
            "virtualization",
            Found::No,
            format!("kern.hv_support is {other:?}: this Mac cannot run a VM"),
        ),
        None => check(
            "virtualization",
            Found::Unknown,
            "sysctl kern.hv_support did not answer".into(),
        ),
    };
    let data = match filesystem_of(&config.data) {
        Some(fs) => match data_refusal(&fs, &config.data) {
            None => check(
                "data on APFS",
                Found::Yes,
                config.data.display().to_string(),
            ),
            Some(why) => check("data on APFS", Found::No, why),
        },
        None => check(
            "data on APFS",
            Found::Unknown,
            format!(
                "the file system of {} could not be read",
                config.data.display()
            ),
        ),
    };
    vec![virtualization, data]
}

/// Whether the range new networks take their addresses from (the kept setting, else the engine's own) overlaps
/// one of the machine's own ranges: traffic to one of the two would go astray. A warning, never a failure: the
/// engine runs, and the range is a setting (`engine.configure`'s `address_pool`). Networks that exist already are
/// not looked at here (the engine's `engine.settings` does).
#[must_use]
pub fn address_range(
    kept: Option<&str>,
    hosted: bool,
    machine: &[crate::settings::pool::Route],
) -> Check {
    use crate::settings::pool;
    let ranges = pool::in_force(kept, hosted);
    let said = kept.map_or_else(|| pool::own_range(hosted).to_owned(), str::to_owned);
    let found = pool::overlaps(&ranges, machine);
    if found.is_empty() {
        return check(
            "address range",
            Found::Yes,
            format!("{said} overlaps none of this machine's networks"),
        );
    }
    let theirs: Vec<String> = found
        .iter()
        .map(|o| format!("{} ({})", o.subnet, o.interface))
        .collect();
    Check {
        required: false,
        ..check(
            "address range",
            Found::Unknown,
            format!(
                "{said}, where containers' networks get their addresses, overlaps this machine's {}: one of the \
                 two may not be reached. Set another range in the engine's settings (address pool)",
                theirs.join(", ")
            ),
        )
    }
}

/// The report: `{"platform", "ok", "checks": [{name, found, required, detail}]}`.
#[must_use]
pub fn report(config: &Config) -> Value {
    let mut checks = if config.hosted {
        super::checks()
    } else {
        mac_checks(config)
    };
    let version = env!("CARGO_PKG_VERSION");
    // The program and its set: the board's row (cli-10), `doze-containersd 0.1.2, files match the manifest`, for
    // which every file is hashed (the start checks sizes only).
    checks.push(
        match crate::assets::check(&config.assets, config.hosted, version).and_then(|warned| {
            match warned {
                None => crate::assets::matches(&config.assets).map(|()| None),
                some => Ok(some),
            }
        }) {
            Ok(None) => check(
                "program",
                Found::Yes,
                format!("doze-containersd {version}, files match the manifest"),
            ),
            Ok(Some(warning)) => Check {
                required: false,
                ..check("program", Found::Unknown, warning)
            },
            Err(why) => check("program", Found::No, why),
        },
    );
    let socket = config.control_socket();
    let fits = socket.as_os_str().len() <= doze_containers_client::dirs::MAX_SOCKET_PATH;
    checks.push(check(
        "socket path",
        if fits { Found::Yes } else { Found::No },
        format!(
            "{} ({} bytes; at most {})",
            socket.display(),
            socket.as_os_str().len(),
            doze_containers_client::dirs::MAX_SOCKET_PATH
        ),
    ));
    checks.push(address_range(
        crate::settings::read(config).address_pool.as_deref(),
        config.hosted,
        &crate::settings::pool::machine(),
    ));
    let ok = missing(&checks).is_empty();
    json!({
        "platform": if config.hosted { "linux" } else { "macos" },
        "version": version,
        "ok": ok,
        "checks": checks,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn only_apfs_is_taken_for_the_data_directory_and_the_refusal_says_why() {
        assert_eq!(data_refusal("apfs", Path::new("/d")), None);
        let why = data_refusal("hfs", Path::new("/Volumes/Old/data")).unwrap();
        assert!(why.contains("/Volumes/Old/data is on hfs, not APFS") && why.contains("sparse"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_file_system_of_a_path_not_made_yet_is_its_nearest_parents() {
        let home = std::env::var("HOME").unwrap();
        let fs = filesystem_of(&Path::new(&home).join("no-such-dir/below")).unwrap();
        assert_eq!(fs, "apfs", "a Mac's home is on APFS");
        assert_eq!(
            filesystem_of(Path::new("/dev/null")).as_deref(),
            Some("devfs")
        );
    }

    #[test]
    fn an_address_range_that_meets_the_machines_own_is_a_warning_not_a_failure() {
        let machine = crate::settings::pool::parse_netstat(
            "Destination Gateway Flags Netif\n172.17.4/24 172.17.4.1 UGSc utun4\n192.168.1 link#1 UCS en0\n",
        );
        let clear = address_range(Some("10.200.0.0/16"), false, &machine);
        assert_eq!((clear.found, clear.required), (Found::Yes, true));
        assert!(clear.detail.starts_with("10.200.0.0/16 overlaps none"));
        let met = address_range(None, false, &machine);
        assert_eq!((met.found, met.required), (Found::Unknown, false));
        assert!(
            met.detail.contains("172.17.4.0/24 (utun4)"),
            "{}",
            met.detail
        );
        assert!(
            !met.detail.contains("192.168.1.0"),
            "the fallback range is not held against it"
        );
        assert!(missing(&[met]).is_empty(), "it fails nothing");
    }

    #[test]
    fn the_report_names_each_check_and_says_whether_all_required_ones_pass() {
        let mut config = Config::new(
            Path::new("/nonexistent/data"),
            Path::new("/r"),
            Path::new("/nope"),
        );
        config.hosted = cfg!(target_os = "linux");
        let report = report(&config);
        let names: Vec<&str> = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"program") && names.contains(&"socket path"),
            "{names:?}"
        );
        // A missing asset set has no manifest: a warning, not a failure; the socket path fits.
        let assets = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "program")
            .unwrap();
        assert_eq!(assets["required"], false);
        assert!(report["ok"].is_boolean());
    }
}
