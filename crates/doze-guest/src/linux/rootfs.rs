//! `prepare` and `release`: a container's root, made from its layers and taken apart again.

use std::fs;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};

use doze_containers_proto::guest::LayerSource;
use doze_containers_proto::{ErrorCode, Fault};
use rustix::fs::CWD;
use rustix::io::Errno;
use rustix::mount::{
    FsMountFlags, FsOpenFlags, MountAttrFlags, MountFlags, MoveMountFlags, UnmountFlags,
    fsconfig_create, fsconfig_set_string, fsmount, fsopen, mount, move_mount, unmount,
};

use crate::ids::{DeviceRef, Layout, device_ref, shown};
use crate::linux::host;

/// The device node of a virtio block device by its serial number.
fn by_serial(serial: &str) -> Result<PathBuf, Fault> {
    let entries = fs::read_dir("/sys/block").map_err(|e| host("reading /sys/block", e))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let known = fs::read_to_string(entry.path().join("serial")).unwrap_or_default();
        if known.trim() == serial {
            return Ok(Path::new("/dev").join(name));
        }
    }
    Err(Fault::new(
        ErrorCode::NotFound,
        format!("no block device has the serial {serial:?}"),
    ))
}

fn mount_erofs(source: &Path, at: &Path) -> Result<(), Fault> {
    fs::create_dir_all(at).map_err(|e| host(format!("making {}", shown(at)), e))?;
    match mount(
        source,
        at,
        "erofs",
        MountFlags::RDONLY | MountFlags::NODEV | MountFlags::NOSUID,
        None,
    ) {
        Ok(()) => Ok(()),
        Err(Errno::NOTBLK) => Err(Fault::new(
            ErrorCode::Unsupported,
            format!(
                "this kernel cannot mount the EROFS image {} from a file (Linux 6.12 can)",
                shown(source)
            ),
        )),
        Err(e) => Err(host(
            format!("mounting the layer {} as EROFS", shown(source)),
            e,
        )),
    }
}

/// Makes one layer available as a directory: a block device or an image file is mounted; a directory is used as
/// it is (a layer already unpacked, on a Linux host).
fn layer(layout: &Layout, id: &str, index: usize, source: &LayerSource) -> Result<PathBuf, Fault> {
    let at = layout.layer(id, index);
    match source {
        LayerSource::Device { device } => {
            let node = match device_ref(device)? {
                DeviceRef::Node(path) => path,
                DeviceRef::Serial(serial) => by_serial(&serial)?,
            };
            mount_erofs(&node, &at)?;
            Ok(at)
        }
        LayerSource::File { path } => {
            let path = Path::new(path);
            if !path.is_absolute() {
                return Err(Fault::new(
                    ErrorCode::Invalid,
                    format!("layer path {path:?} is not absolute"),
                ));
            }
            if path.is_dir() {
                return Ok(path.to_path_buf());
            }
            mount_erofs(path, &at)?;
            Ok(at)
        }
    }
}

/// Stacks the layers with the new mount API: one `lowerdir+` per layer, top first, so that neither the number of
/// layers nor a comma or colon in a path meets the one-page limit and the escaping of a mount option string.
fn overlay(lowers: &[PathBuf], writable: &Path, at: &Path) -> Result<(), Errno> {
    let fs = fsopen("overlay", FsOpenFlags::FSOPEN_CLOEXEC)?;
    fsconfig_set_string(&fs, "source", "overlay")?;
    for lower in lowers.iter().rev() {
        fsconfig_set_string(&fs, "lowerdir+", lower.as_path())?;
    }
    fsconfig_set_string(&fs, "upperdir", writable.join("upper"))?;
    fsconfig_set_string(&fs, "workdir", writable.join("work"))?;
    fsconfig_create(&fs)?;
    let mounted = fsmount(&fs, FsMountFlags::FSMOUNT_CLOEXEC, MountAttrFlags::empty())?;
    move_mount(
        mounted.as_fd(),
        "",
        CWD,
        at,
        MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH,
    )
}

fn build(layout: &Layout, id: &str, layers: &[LayerSource], read_only: bool) -> Result<(), Fault> {
    let dir = |path: &Path| {
        fs::create_dir_all(path).map_err(|e| host(format!("making {}", shown(path)), e))
    };
    let root = layout.root(id);
    dir(&root)?;
    dir(&layout.container(id).join("etc"))?;
    let mut lowers = Vec::with_capacity(layers.len());
    for (index, source) in layers.iter().enumerate() {
        lowers.push(layer(layout, id, index, source)?);
    }
    // A root prepared read-only still gets a writable layer, a small one: the mount points a container needs
    // (`/etc/hosts`, say, which node:22-slim does not have) cannot be made on a root that was never writable.
    // The child makes the root read-only once they exist (`LinuxRuntime::start` sees to it), so the program
    // never writes there.
    let writable = layout.writable(id);
    dir(&writable)?;
    let options = if read_only {
        c"mode=755,size=1m"
    } else {
        c"mode=755"
    };
    mount(
        "tmpfs",
        &writable,
        "tmpfs",
        MountFlags::NOSUID | MountFlags::NODEV,
        Some(options),
    )
    .map_err(|e| host("mounting the writable layer", e))?;
    dir(&writable.join("upper"))?;
    dir(&writable.join("work"))?;
    overlay(&lowers, &writable, &root).map_err(|e| {
        host(
            format!("stacking {} layers with overlayfs", lowers.len()),
            e,
        )
    })
}

/// Mounts the layers (lowest first) and stacks them into the container's root. On any failure everything made
/// so far is undone and the first failure is reported.
pub(crate) fn prepare(
    layout: &Layout,
    id: &str,
    layers: &[LayerSource],
    read_only: bool,
) -> Result<(), Fault> {
    if layout.container(id).exists() {
        // Left by an agent that died: the engine tells a new agent everything again, so start clean.
        release(layout, id)?;
    }
    build(layout, id, layers, read_only).inspect_err(|_| drop(release(layout, id)))
}

fn unmount_if_mounted(at: &Path) -> Result<(), Fault> {
    match unmount(at, UnmountFlags::NOFOLLOW) {
        // EINVAL: not a mount point. ENOENT: never made.
        Ok(()) | Err(Errno::INVAL | Errno::NOENT) => Ok(()),
        Err(e) => Err(host(format!("unmounting {}", shown(at)), e)),
    }
}

fn remove_dir(at: &Path) -> Result<(), Fault> {
    match fs::remove_dir(at) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(host(format!("removing {}", shown(at)), e)),
    }
}

/// Unmounts and removes everything `prepare` made. Nothing is ever removed recursively: each directory is
/// unmounted and then removed empty, so a mount that is still busy stops the release instead of being emptied.
pub(crate) fn release(layout: &Layout, id: &str) -> Result<(), Fault> {
    let base = layout.container(id);
    if !base.exists() {
        return Ok(());
    }
    unmount_if_mounted(&layout.root(id))?;
    remove_dir(&layout.root(id))?;
    unmount_if_mounted(&layout.writable(id))?;
    remove_dir(&layout.writable(id))?;
    let layers = base.join("l");
    if let Ok(entries) = fs::read_dir(&layers) {
        for entry in entries.flatten() {
            unmount_if_mounted(&entry.path())?;
            remove_dir(&entry.path())?;
        }
    }
    remove_dir(&layers)?;
    let etc = base.join("etc");
    for name in ["hosts", "hostname", "resolv.conf"] {
        let _ = fs::remove_file(etc.join(name));
    }
    remove_dir(&etc)?;
    remove_dir(&base)
}
