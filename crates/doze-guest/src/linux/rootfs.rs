//! `prepare` and `release`: a container's root, made from its layers and taken apart again.

use std::collections::BTreeSet;
use std::fs;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};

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
use crate::linux::volume::remove_tree;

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

/// A layer file that is not there may be one the host has just put back under the same name: the guest's
/// kernel keeps virtio-fs's answer "no such file" for a name for about a second (the time the host's file
/// server gives it; virtio-fs takes no mount option for it, and listing the directory does not replace it). So
/// on a miss the kernel's cache of names it does not hold onto is dropped (`drop_caches` 2: unused dentries
/// and inodes, the negative ones among them; no file data), and the path is looked up once more. Paid only
/// when a layer is missing; measured in `vmtest layer-relookup`.
fn looked_again(path: &Path) -> bool {
    // `doze.layers=no-relookup` on the kernel's command line turns this off, for a measurement only.
    if fs::read_to_string("/proc/cmdline")
        .is_ok_and(|line| line.contains("doze.layers=no-relookup"))
    {
        return false;
    }
    let began = std::time::Instant::now();
    let _ = fs::write("/proc/sys/vm/drop_caches", "2");
    let found = fs::metadata(path).is_ok_and(|meta| meta.is_file());
    crate::linux::log(&format!(
        "layer {} missing; looked again after dropping cached names ({:?}): {}",
        shown(path),
        began.elapsed(),
        if found { "there" } else { "still missing" }
    ));
    found
}

fn mount_erofs(source: &Path, at: &Path) -> Result<(), Fault> {
    fs::create_dir_all(at).map_err(|e| host(format!("making {}", shown(at)), e))?;
    let flags = MountFlags::RDONLY | MountFlags::NODEV | MountFlags::NOSUID;
    // An image FILE is read with direct I/O: without it every page is held twice, once as the file's own and
    // once as EROFS's (measured: 428 MB against 750 MB). A
    // kernel that does not know the option says EINVAL, and the mount is made without it.
    let direct: Option<&std::ffi::CStr> = source.is_file().then_some(c"directio");
    let mounted = match mount(source, at, "erofs", flags, direct) {
        Err(Errno::INVAL) if direct.is_some() => {
            mount(source, at, "erofs", flags, None::<&std::ffi::CStr>)
        }
        other => other,
    };
    // The file was replaced on the host under the same name and the guest still holds the old one's name:
    // look once more (see `looked_again`) and mount again.
    let mounted = match mounted {
        Err(Errno::NOENT) if direct.is_some() && looked_again(source) => {
            mount(source, at, "erofs", flags, direct)
        }
        other => other,
    };
    match mounted {
        Ok(()) => Ok(()),
        // A kernel without file-backed EROFS: through a loop device (`linux::layers`).
        Err(Errno::NOTBLK) if source.is_file() => crate::linux::layers::mount_file(source, at),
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
            if !path.exists() && !looked_again(path) {
                return Err(Fault::new(
                    ErrorCode::NotFound,
                    format!("no layer at {}", shown(path)),
                ));
            }
            if path.is_dir() {
                return Ok(path.to_path_buf());
            }
            // On a host, one mount of each layer file for every container that stacks it.
            if crate::linux::on_host() {
                return crate::linux::layers::acquire(&layout.state, id, path);
            }
            mount_erofs(path, &at)?;
            Ok(at)
        }
    }
}

/// Stacks the layers with the new mount API: one `lowerdir+` per layer, top first, so that neither the number of
/// layers nor a comma or colon in a path meets the one-page limit and the escaping of a mount option string.
pub(crate) fn overlay(lowers: &[PathBuf], writable: &Path, at: &Path) -> Result<(), Errno> {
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

/// What a container's root is stacked from: enough to mount it again (`linux::reserve` does).
#[derive(Debug, Clone)]
pub(crate) struct Stack {
    /// The layers as directories, lowest first.
    pub(crate) lowers: Vec<PathBuf>,
    /// The directory that holds `upper` and `work`.
    pub(crate) writable: PathBuf,
    /// Whether that is on the data disk (and not a tmpfs).
    pub(crate) on_disk: bool,
}

fn build(
    layout: &Layout,
    id: &str,
    layers: &[LayerSource],
    read_only: bool,
    fresh: bool,
) -> Result<Stack, Fault> {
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
    let (writable, on_disk) = match (layout.persistent(id), read_only) {
        // On the data disk: it costs no memory and is still there after a stop, a start, or a new agent.
        (Some(persistent), false) => (persistent, true),
        _ => {
            let writable = layout.writable(id);
            dir(&writable)?;
            let options = if read_only {
                c"mode=755,size=1m"
            } else {
                c"mode=755"
            };
            let flags = MountFlags::NOSUID | MountFlags::NODEV;
            mount("tmpfs", &writable, "tmpfs", flags, Some(options))
                .map_err(|e| host("mounting the writable layer", e))?;
            (writable, false)
        }
    };
    dir(&writable.join("upper"))?;
    dir(&writable.join("work"))?;
    // A writable layer kept from before is the container's: what it removed stays removed.
    if fresh || !on_disk {
        crate::linux::rootmark::make(&lowers, &writable.join("upper"))
            .map_err(|e| host("making /.dockerenv", e))?;
    }
    overlay(&lowers, &writable, &root).map_err(|e| {
        host(
            format!("stacking {} layers with overlayfs", lowers.len()),
            e,
        )
    })?;
    Ok(Stack {
        lowers,
        writable,
        on_disk,
    })
}

/// Mounts the layers (lowest first) and stacks them into the container's root. On any failure everything made
/// so far is undone and the first failure is reported.
pub(crate) fn prepare(
    layout: &Layout,
    id: &str,
    layers: &[LayerSource],
    read_only: bool,
) -> Result<Stack, Fault> {
    wait_released(Some(id));
    if layout.container(id).exists() {
        // Left by an agent that died: the engine tells a new agent everything again. The mounts are made
        // afresh; a writable layer on the data disk is kept, which is the point of it.
        take_down(layout, id)?;
    }
    let fresh = layout.persistent(id).is_some_and(|dir| !dir.exists());
    build(layout, id, layers, read_only, fresh).inspect_err(|_| {
        let _ = take_down(layout, id);
        if fresh {
            let _ = forget(layout, id);
        }
    })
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

/// Removes the container's writable layer from the data disk, if it has one there.
fn forget(layout: &Layout, id: &str) -> Result<(), Fault> {
    let (Some(dir), Some(data)) = (layout.persistent(id), &layout.data) else {
        return Ok(());
    };
    if !dir.exists() {
        return Ok(());
    }
    remove_tree(&data.join("containers"), id)
        .map_err(|e| host("removing the writable layer from the data disk", e))
}

/// Undoes `prepare` for good: the mounts, and the writable layer on the data disk.
///
/// On a host this is done on a thread of its own, after the answer: unmounting a container's overlayfs syncs the
/// whole file system under its upper layer (`ovl_sync_fs`, a journal commit of the host's ext4: 6.4 ms of the
/// 9.6 ms a `docker run --rm` spent in `release`, traced on Linux 6.8), and nothing of a released
/// container is used again. Its process is gone; its mounts are the agent's own namespace's, which goes with the
/// agent if it dies before they are down; a `prepare` of the same id, and the agent's shutdown, wait for it.
pub(crate) fn release(layout: &Layout, id: &str) -> Result<(), Fault> {
    if !crate::linux::on_host() {
        take_down(layout, id)?;
        return forget(layout, id);
    }
    let (leaving, gone) = &LEAVING;
    {
        let mut held = leaving.lock().unwrap_or_else(PoisonError::into_inner);
        while held.contains(id) {
            held = gone.wait(held).unwrap_or_else(PoisonError::into_inner);
        }
        held.insert(id.to_owned());
    }
    let (mine, owned) = (layout.clone(), id.to_owned());
    let spawned = std::thread::Builder::new()
        .name("release".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            if let Err(fault) = take_down(&mine, &owned).and_then(|()| forget(&mine, &owned)) {
                crate::linux::log(&format!("releasing {owned}: {}", fault.message));
            }
            left(&owned);
        });
    if spawned.is_err() {
        left(id);
        take_down(layout, id)?;
        return forget(layout, id);
    }
    Ok(())
}

/// Containers whose release runs on its own thread (on a host), and the signal that one has ended.
static LEAVING: (Mutex<BTreeSet<String>>, Condvar) = (Mutex::new(BTreeSet::new()), Condvar::new());

fn left(id: &str) {
    let (leaving, gone) = &LEAVING;
    leaving
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(id);
    gone.notify_all();
}

/// Waits until `id` (or, with `None`, every container) is released on its thread.
pub(crate) fn wait_released(id: Option<&str>) {
    let (leaving, gone) = &LEAVING;
    let mut held = leaving.lock().unwrap_or_else(PoisonError::into_inner);
    while id.map_or(!held.is_empty(), |id| held.contains(id)) {
        held = gone.wait(held).unwrap_or_else(PoisonError::into_inner);
    }
}

/// Unmounts and removes the mounts and directories `prepare` made in the agent's state directory. Nothing is
/// removed recursively here: each directory is unmounted and then removed empty, so a mount that is still busy
/// stops the release instead of being emptied.
pub(crate) fn take_down(layout: &Layout, id: &str) -> Result<(), Fault> {
    let base = layout.container(id);
    if !base.exists() {
        crate::linux::layers::release(id);
        return Ok(());
    }
    unmount_if_mounted(&layout.root(id))?;
    remove_dir(&layout.root(id))?;
    // The root is down: the shared layer mounts it stacked are let go of (on a host; nothing in the VM).
    crate::linux::layers::release(id);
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
    // The generated files (`write_etc`): every file there is the agent's, whichever the plan asked for (a
    // container that trusts the doze root has two more), so each goes; a directory there still stops the release.
    let etc = base.join("etc");
    if let Ok(entries) = fs::read_dir(&etc) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| !kind.is_dir()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    remove_dir(&etc)?;
    remove_dir(&base)
}
