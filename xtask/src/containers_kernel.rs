//! The engine VM's kernel for `cargo xtask containers-assets`: Linux from kernel.org with `doze-fsnotify.patch` and
//! the pinned fragments, built in a container on the local Docker engine, checked against its lock, and cached by
//! its inputs.

use std::path::PathBuf;
use std::process::Command;

use crate::containers_assets::{repo, sh, work};
use crate::containers_manifest::sha256;

/// The kernel and its source's sha256 (kernel.org's `sha256sums.asc`).
pub(crate) const KERNEL: &str = "6.18.58";
pub(crate) const KERNEL_SHA256: &str =
    "069b19f9032c4dac8149ae4b6520c35debca0f42a9f6d52ee55ba6ca9b818013";
/// The build container: Debian 12, by digest.
const BUILDER: &str =
    "debian@sha256:1d04200c2ece1d4d75a2a6f8e11ebce7d86a2ae28b34bb2c9cbb3ee9f4953e75";
/// What the kernel's build would otherwise take from the clock and the machine (its version banner), so that the
/// same inputs give the same `Image`.
const KBUILD: &str =
    "KBUILD_BUILD_TIMESTAMP=2026-01-01 KBUILD_BUILD_USER=doze KBUILD_BUILD_HOST=doze";
/// The fragments, in the order they are applied.
const FRAGMENTS: [&str; 4] = [
    "mini.config",
    "run.config",
    "boundary.config",
    "engine.config",
];

/// Applied to the source with `patch -p1` before the configuration is made: the device through which the agent has
/// the kernel raise file events for changes made on the Mac (`fs/fuse/doze_notify.c`, `CONFIG_DOZE_FUSE_NOTIFY`).
const PATCH: &str = "doze-fsnotify.patch";

/// Appended to `arch/arm64/Kconfig` before the configuration is made: options upstream offers other architectures
/// only (the memory `probe` file, decision 0020).
const KCONFIG: &str = "arm64.Kconfig";

/// The kernel, from the cache when its inputs are the same: its `Image` and the key of its inputs.
pub(crate) fn kernel() -> Result<(PathBuf, String), String> {
    let dir = repo().join("crates/doze-containers/assets/kernel");
    let mut inputs = format!("{KERNEL} {KERNEL_SHA256} {BUILDER} {KBUILD}\n").into_bytes();
    for name in FRAGMENTS.iter().chain(&[KCONFIG, PATCH, "config.lock"]) {
        inputs.extend(std::fs::read(dir.join(name)).map_err(|e| format!("{name}: {e}"))?);
    }
    let key = sha256(&inputs)?;
    let cache = work().join(format!("kernel-{}", key.get(..16).unwrap_or(&key)));
    let image = cache.join("Image");
    if image.exists() {
        eprintln!("containers-assets: kernel from {}", cache.display());
        return Ok((image, key));
    }
    let staging = work().join(format!("kernel-{}.partial", std::process::id()));
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let script = format!(
        r#"set -eu
apt-get -o Acquire::Retries=5 update -qq && apt-get -o Acquire::Retries=5 install -y -qq build-essential flex bison bc libssl-dev libelf-dev curl xz-utils python3 >/dev/null
mkdir -p /build && cd /build
curl -fsSL --http1.1 --retry 8 --retry-all-errors -o linux.tar.xz https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-{KERNEL}.tar.xz
echo "{KERNEL_SHA256}  linux.tar.xz" | sha256sum -c -
tar xJf linux.tar.xz && cd linux-{KERNEL}
patch -p1 --forward --no-backup-if-mismatch < /cfg/{PATCH}
cat /cfg/{KCONFIG} >> arch/arm64/Kconfig
cat {fragments} > /tmp/all.config
make -s ARCH=arm64 allnoconfig KCONFIG_ALLCONFIG=/tmp/all.config
for l in $(grep -E "^CONFIG_[A-Z0-9_]+=y" /tmp/all.config); do grep -qx "$l" .config || {{ echo "NOT APPLIED: $l"; exit 1; }}; done
{KBUILD} make -s -j"$(nproc)" ARCH=arm64 Image
cp arch/arm64/boot/Image /out/Image; cp .config /out/config"#,
        fragments = FRAGMENTS.map(|f| format!("/cfg/{f}")).join(" ")
    );
    sh(Command::new("docker")
        .args(["run", "--rm", "--name"])
        .arg(format!("doze-containers-kernel-{}", std::process::id()))
        .arg("-v")
        .arg(format!("{}:/cfg:ro", dir.display()))
        .arg("-v")
        .arg(format!("{}:/out", staging.display()))
        .args([BUILDER, "sh", "-c", &script]))?;
    let made = std::fs::read_to_string(staging.join("config")).map_err(|e| e.to_string())?;
    let locked = std::fs::read_to_string(dir.join("config.lock")).map_err(|e| e.to_string())?;
    let differ = crate::containers_manifest::config_differences(&locked, &made);
    if !differ.is_empty() {
        return Err(format!(
            "the kernel's configuration is not config.lock's (update the lock if this is meant: {}):\n{}",
            staging.join("config").display(),
            differ.join("\n")
        ));
    }
    let _ = std::fs::remove_dir_all(&cache);
    std::fs::rename(&staging, &cache).map_err(|e| e.to_string())?;
    Ok((image, key))
}
