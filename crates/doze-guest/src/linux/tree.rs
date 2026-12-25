//! Mounts by descriptor: every destination inside a container is opened once, confined to the container's root,
//! and mounted on through that descriptor, so no path is ever looked up twice.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::fs::{
    CWD, FileType, Mode, OFlags, RenameFlags, ResolveFlags, fstat, mkdirat, openat, openat2,
    readlinkat, renameat_with,
};
use rustix::io::Errno;
use rustix::mount::{
    FsMountFlags, FsOpenFlags, MountAttrFlags, MoveMountFlags, OpenTreeFlags, fsconfig_create,
    fsconfig_set_flag, fsconfig_set_string, fsmount, fsopen, move_mount, open_tree,
};

use crate::failure::ChildError;
use crate::ids::{follow, split_last};
use crate::mountopts::{ATTR_ATIME_MASK, MountOptions};
use crate::sys::{self, AttrChange};

/// A kernel refusal as the child's error for `step`.
pub(crate) fn refused(step: impl AsRef<str>, errno: Errno) -> ChildError {
    ChildError::step(step.as_ref(), errno.raw_os_error())
}

/// An `std::io` failure as the child's error for `step`.
pub(crate) fn failed(step: impl AsRef<str>, error: &std::io::Error) -> ChildError {
    match error.raw_os_error() {
        Some(errno) => ChildError::step(step.as_ref(), errno),
        None => ChildError::other(step.as_ref(), error),
    }
}

/// Opens `relative` under `root` as a path descriptor, never leaving `root` whatever symlinks the image holds.
/// With `strict`, a symlink anywhere in the path is an error instead.
pub(crate) fn resolve(
    root: BorrowedFd<'_>,
    relative: &str,
    strict: bool,
) -> Result<OwnedFd, Errno> {
    let path = if relative.is_empty() { "." } else { relative };
    let mut how = ResolveFlags::IN_ROOT;
    if strict {
        how |= ResolveFlags::NO_SYMLINKS;
    }
    openat2(
        root,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        how,
    )
}

/// How many dangling symlinks [`ensure`] follows before it gives up (a loop of them would never end).
const HOPS: u8 = 40;

/// [`resolve`], making the directories on the way (and the file or directory at the end) that are missing.
///
/// A dangling symlink in the way is followed by text, inside the root ([`follow`]), and what it points at is
/// made: an image may ship `/etc/resolv.conf` as a link to a file that only exists at run time.
pub(crate) fn ensure(
    root: BorrowedFd<'_>,
    relative: &str,
    file: bool,
    strict: bool,
) -> Result<OwnedFd, Errno> {
    ensure_within(root, relative, file, strict, HOPS)
}

fn ensure_within(
    root: BorrowedFd<'_>,
    relative: &str,
    file: bool,
    strict: bool,
    hops: u8,
) -> Result<OwnedFd, Errno> {
    match resolve(root, relative, strict) {
        Err(Errno::NOENT) => {}
        other => return other,
    }
    let (parent_path, leaf) = split_last(relative);
    let parent = ensure_within(root, parent_path, false, strict, hops)?;
    let made = if file {
        let flags =
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        // 0755 is what runc gives a file it makes to mount on, and so what Docker leaves in a volume.
        openat(&parent, leaf, flags, Mode::from_raw_mode(0o755)).map(drop)
    } else {
        mkdirat(&parent, leaf, Mode::from_raw_mode(0o755))
    };
    match made {
        Ok(()) => resolve(root, relative, strict),
        Err(Errno::EXIST) => match resolve(root, relative, strict) {
            // It exists and it does not: a symlink to nothing.
            Err(Errno::NOENT) if hops > 0 && !strict => {
                let target = readlinkat(&parent, leaf, Vec::new())?;
                let next = follow(parent_path, &target.to_string_lossy());
                ensure_within(root, &next, file, strict, hops - 1)
            }
            Err(Errno::NOENT) => Err(Errno::LOOP),
            other => other,
        },
        Err(e) => Err(e),
    }
}

/// Whether a descriptor is a directory.
pub(crate) fn is_dir(fd: BorrowedFd<'_>) -> Result<bool, Errno> {
    Ok(FileType::from_raw_mode(fstat(fd)?.st_mode) == FileType::Directory)
}

fn attr_flags(bits: u64) -> MountAttrFlags {
    MountAttrFlags::from_bits_retain(u32::try_from(bits).unwrap_or(0))
}

/// A new, detached mount of a kernel file system (`fsopen`, `fsconfig`, `fsmount`).
pub(crate) fn new_mount(
    fstype: &str,
    source: &str,
    options: &MountOptions,
) -> Result<OwnedFd, Errno> {
    let fs = fsopen(fstype, FsOpenFlags::FSOPEN_CLOEXEC)?;
    fsconfig_set_string(&fs, "source", source)?;
    for (key, value) in &options.params {
        match value {
            Some(value) => fsconfig_set_string(&fs, key.as_str(), value.as_str())?,
            None => fsconfig_set_flag(&fs, key.as_str())?,
        }
    }
    fsconfig_create(&fs)?;
    fsmount(
        &fs,
        FsMountFlags::FSMOUNT_CLOEXEC,
        attr_flags(options.attrs),
    )
}

/// A detached copy of the mount (or the tree of mounts) at a path of the caller's view.
pub(crate) fn grab(path: &str, recursive: bool) -> Result<OwnedFd, Errno> {
    let mut flags = OpenTreeFlags::OPEN_TREE_CLONE | OpenTreeFlags::OPEN_TREE_CLOEXEC;
    if recursive {
        flags |= OpenTreeFlags::AT_RECURSIVE;
    }
    open_tree(CWD, path, flags)
}

/// A detached copy of the mount a descriptor is on, showing what the descriptor shows.
pub(crate) fn grab_fd(fd: BorrowedFd<'_>, recursive: bool) -> Result<OwnedFd, Errno> {
    let mut flags = OpenTreeFlags::OPEN_TREE_CLONE
        | OpenTreeFlags::OPEN_TREE_CLOEXEC
        | OpenTreeFlags::AT_EMPTY_PATH;
    if recursive {
        flags |= OpenTreeFlags::AT_RECURSIVE;
    }
    open_tree(fd, "", flags)
}

/// Applies a bind mount's options (read-only and the like, and propagation) to a detached tree.
pub(crate) fn set_options(tree: BorrowedFd<'_>, options: &MountOptions) -> std::io::Result<()> {
    if options.attrs != 0 || options.atime {
        let clear = if options.atime { ATTR_ATIME_MASK } else { 0 };
        let change = AttrChange {
            set: options.attrs,
            clear,
            propagation: 0,
            recursive: options.recursive,
        };
        sys::mount_setattr(tree, change)?;
    }
    if let Some((propagation, recursive)) = options.propagation {
        sys::mount_setattr(
            tree,
            AttrChange {
                propagation,
                recursive,
                ..AttrChange::default()
            },
        )?;
    }
    Ok(())
}

/// Attaches a detached mount at the place a descriptor refers to.
pub(crate) fn attach(mount: impl AsFd, at: impl AsFd) -> Result<(), Errno> {
    let flags = MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH | MoveMountFlags::MOVE_MOUNT_T_EMPTY_PATH;
    move_mount(mount.as_fd(), "", at.as_fd(), "", flags)
}

/// A path of the host in a directory the host shares with the VM, as a detached mount. It is opened beneath
/// the share's directory: a symlink on the way that leads out of the share (an absolute one, or one that
/// climbs past the share's top) is refused, since what it names on the host is not what it would name here.
pub(crate) fn shared(
    root: &str,
    relative: &str,
    host: &str,
    recursive: bool,
) -> Result<OwnedFd, ChildError> {
    let what = "invalid mount config for type \"bind\"";
    let top = std::fs::File::open(root)
        .map_err(|e| failed(format!("bind source {host}: its share"), &e))?;
    look_again(top.as_fd(), relative);
    let path = if relative.is_empty() { "." } else { relative };
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let found = openat2(&top, path, flags, Mode::empty(), ResolveFlags::BENEATH);
    let found = found.map_err(|errno| match errno {
        Errno::NOENT | Errno::NOTDIR => {
            ChildError::other(what, format!("bind source path does not exist: {host}"))
        }
        Errno::XDEV => ChildError::other(
            what,
            format!(
                "bind source path {host} leads out of the shared directory through a symbolic link"
            ),
        ),
        other => refused(format!("bind source {host}"), other),
    })?;
    grab_fd(found.as_fd(), recursive).map_err(|e| refused(format!("bind source {host}"), e))
}

/// Has the kernel ask the host again for each name on a path beneath a share.
///
/// The guest keeps what a name led to for about a second, and is not told when the host changes it: a start
/// just after a save by rename, or a `git switch`, would bind the file or folder that is gone, for as long as the
/// container runs. A rename that must not replace anything asks the host for its target whatever is remembered,
/// and renaming a name to itself changes nothing, there or not, so nothing can come of it on the host.
/// Whatever fails here is left to the open that follows, which says it.
fn look_again(top: BorrowedFd<'_>, relative: &str) {
    let mut at: Option<OwnedFd> = None;
    for name in relative.split('/').filter(|n| !n.is_empty()) {
        let dir = at.as_ref().map_or(top, AsFd::as_fd);
        let _ = renameat_with(dir, name, dir, name, RenameFlags::NOREPLACE);
        let flags = OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY;
        match openat(dir, name, flags, Mode::empty()) {
            Ok(next) => at = Some(next),
            // A file, the last name of a path; a link; or nothing.
            Err(_) => return,
        }
    }
}
