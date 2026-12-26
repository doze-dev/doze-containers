//! What is looked at before the daemon serves: the host (Linux), the data directory's file system (macOS), the
//! asset set.

use doze_containers::config::Config;

use super::HOSTED;

/// On a Linux host: refuses a host that lacks what the engine needs (naming each), and finds how the kernel
/// mounts layer files, by doing it. Says both on standard error, and keeps them in `RUN/host.json` for
/// `dzc-test doctor`.
pub(super) fn preflight(config: &Config) -> Result<Option<&'static str>, String> {
    use doze_containers::host;
    // What this boot of this kernel was found to have is known already: a daemon started by a connection (systemd
    // activation, after every idle exit) does not read the kernel's configuration and module lists and mount a
    // probe again (about 9 ms of each start, measured). A new boot, or another kernel, looks again.
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
    let known: Option<serde_json::Value> = std::fs::read(config.run.join("host.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    if let Some(known) = known.filter(|k| {
        !boot.is_empty()
            && k.get("boot_id").and_then(serde_json::Value::as_str) == Some(boot.trim())
            && k.get("kernel").and_then(serde_json::Value::as_str) == Some(&host::kernel_release())
    }) {
        return Ok(
            match known
                .get("layer_mounts")
                .and_then(serde_json::Value::as_str)
            {
                Some("file") => Some("file"),
                Some("loop") => Some("loop"),
                _ => None,
            },
        );
    }
    let checks = host::checks();
    let missing = host::missing(&checks);
    if !missing.is_empty() {
        let names: Vec<String> = missing
            .iter()
            .map(|c| format!("{} ({})", c.name, c.detail))
            .collect();
        return Err(format!(
            "this host cannot run Doze Containers; it lacks: {}. `dzc-test doctor` (beside the daemon) says more",
            names.join("; ")
        ));
    }
    // On the data directory's file system, where the layers are: a file-backed mount needs a file system that
    // reads pages (ext4, xfs, btrfs); tmpfs (where RUN is) is refused with the same ENOTBLK as an old kernel.
    let probed = host::probe_layer_mounts(&config.data.join(doze_containers::private::PROBE));
    let layers = match &probed {
        Ok("file") => "file-backed EROFS (the kernel mounts layer files directly)",
        Ok(_) => "EROFS through loop devices (this kernel cannot mount EROFS from a file)",
        Err(why) => why.as_str(),
    };
    eprintln!(
        "doze-containerd: Linux host, kernel {}, {}; layers: {layers}",
        host::kernel_release(),
        host::os_name()
    );
    let report = serde_json::json!({
        "kernel": host::kernel_release(),
        "os": host::os_name(),
        "layer_mounts": probed.as_ref().ok(),
        "layer_mounts_detail": layers,
        "boot_id": boot.trim(),
        "checked_ms": doze_containers::util::now_ms(),
    });
    let _ = std::fs::write(config.run.join("host.json"), report.to_string());
    match probed {
        Ok(method) => Ok(Some(method)),
        Err(why) if why.contains("no EROFS") => {
            Err(format!("this host cannot run Doze Containers: {why}"))
        }
        // Not told: the agent tries a file first and falls back to a loop device by the kernel's answer.
        Err(_) => Ok(None),
    }
}

/// The assets against their manifest (`doze_containers::assets`): a refusal stops the start, a warning is said.
pub(super) fn check_assets(config: &Config) -> Result<(), String> {
    let version = env!("CARGO_PKG_VERSION");
    if let Some(warning) = doze_containers::assets::check(&config.assets, HOSTED, version)? {
        eprintln!("doze-containerd: {warning}");
    }
    Ok(())
}

/// On macOS: DATA must be on APFS (`host::doctor::data_refusal` says why). Read once at start: a `statfs`.
pub(super) fn data_filesystem(config: &Config) -> Result<(), String> {
    if HOSTED {
        return Ok(());
    }
    match doze_containers::host::doctor::filesystem_of(&config.data) {
        Some(fs) => {
            doze_containers::host::doctor::data_refusal(&fs, &config.data).map_or(Ok(()), Err)
        }
        None => Ok(()),
    }
}
