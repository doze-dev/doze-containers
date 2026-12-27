//! `docker diff`: what a container's writable layer holds, against the image under it.
//!
//! The writable layer is the overlay's upper directory; the image is the stack of layers under it. Walking
//! the upper directory finds everything that could have changed. For each entry the same name is looked up
//! in the image, as overlayfs itself would show it: the topmost layer that has the name decides, a
//! character device numbered 0, 0 there means the name is deleted, and an opaque directory hides the layers
//! under it. Then:
//!
//! - a deletion mark over something the image has: deleted;
//! - a name the image does not have: added, with everything under it;
//! - a directory the image has too: modified if its mode or owner differ; and if it is opaque (removed and
//!   made again), what the image has in it and the container no longer does is deleted, name by name;
//! - anything else the image has too: modified unless type, mode, owner, device numbers, size, time and
//!   (when both times are whole seconds, which is all an image's are) content are the same.
//!
//! This is what the Docker engine on this machine reports, which compares the two trees themselves; the
//! mount points the agent makes in the writable layer stand where Docker has its "init layer", and are
//! passed over (`changeset::INIT_LAYER`).

use std::collections::BTreeSet;
use std::ffi::CString;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};

use doze_containers_proto::Fault;
use doze_containers_proto::guest::{Change, ChangeKind};
use rustix::fs::{Dir, FileType, Mode, OFlags, fgetxattr, open, openat, readlinkat};
use rustix::io::Errno;

use super::scope::{Meta, meta_at};
use crate::changeset::{ChangeSet, INIT_LAYER};
use crate::linux::host;

/// How deep the writable layer may go.
const DEPTH: usize = 512;
/// The most of two files that is compared byte by byte before they are called different.
const COMPARE: u64 = 64 << 20;

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// One directory of the image: the same directory in each layer that has it, topmost first. Empty when the
/// image has no such directory.
#[derive(Debug, Default)]
struct Lower {
    layers: Vec<OwnedFd>,
}

fn names(dir: BorrowedFd<'_>) -> Vec<CString> {
    let Ok(dir) = openat(dir, ".", DIR, Mode::empty()) else {
        return Vec::new();
    };
    let Ok(entries) = Dir::read_from(&dir) else {
        return Vec::new();
    };
    let mut names: Vec<CString> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_owned())
        .filter(|name| !matches!(name.to_bytes(), b"." | b".."))
        .collect();
    names.sort();
    names
}

/// Whether a directory hides the layers under it (`trusted.overlay.opaque` is `y`).
fn opaque(dir: BorrowedFd<'_>) -> bool {
    let mut value = [0u8; 4];
    fgetxattr(dir, "trusted.overlay.opaque", &mut value[..])
        .is_ok_and(|n| value.get(..n) == Some(b"y"))
}

impl Lower {
    /// What the image has under `name` in this directory, and, if that is a directory, the directory.
    fn child(&self, name: &[u8]) -> (Option<(Meta, OwnedFd)>, Self) {
        let mut found = None;
        let mut below = Self::default();
        for layer in &self.layers {
            let meta = match meta_at(layer.as_fd(), name) {
                Ok(meta) if meta.is_whiteout() => break,
                Ok(meta) => meta,
                Err(_) => continue,
            };
            let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            if found.is_none() {
                let Ok(fd) = openat(layer, name, flags, Mode::empty()) else {
                    break;
                };
                found = Some((meta, fd));
            }
            // Directories of the same name merge downwards; anything else ends the merge.
            let Some(dir) = meta
                .is_dir()
                .then(|| openat(layer, name, DIR, Mode::empty()).ok())
                .flatten()
            else {
                break;
            };
            let hides = opaque(dir.as_fd());
            below.layers.push(dir);
            if hides {
                break;
            }
        }
        if found.as_ref().is_some_and(|(meta, _)| !meta.is_dir()) {
            below.layers.clear();
        }
        (found, below)
    }

    /// The names the image has in this directory.
    fn names(&self) -> BTreeSet<CString> {
        let mut seen = BTreeSet::new();
        let mut deleted = BTreeSet::new();
        for layer in &self.layers {
            for name in names(layer.as_fd()) {
                if seen.contains(&name) || deleted.contains(&name) {
                    continue;
                }
                match meta_at(layer.as_fd(), name.to_bytes()) {
                    Ok(meta) if meta.is_whiteout() => deleted.insert(name),
                    Ok(_) => seen.insert(name),
                    Err(_) => false,
                };
            }
        }
        seen
    }
}

/// Whether two regular files hold the same bytes (they are known to have the same size).
fn same_content(a: BorrowedFd<'_>, b: BorrowedFd<'_>, size: u64) -> bool {
    if size > COMPARE {
        return false;
    }
    let reopen = |fd: BorrowedFd<'_>| {
        let path = format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(&fd));
        open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).map(std::fs::File::from)
    };
    let (Ok(mut a), Ok(mut b)) = (reopen(a), reopen(b)) else {
        return false;
    };
    let (mut left, mut right) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        use std::io::Read as _;
        let Ok(count) = a.read(&mut left) else {
            return false;
        };
        if count == 0 {
            return true;
        }
        let (Some(left), Some(right)) = (left.get(..count), right.get_mut(..count)) else {
            return false;
        };
        if b.read_exact(right).is_err() || left != right {
            return false;
        }
    }
}

fn capability(fd: BorrowedFd<'_>, meta: &Meta) -> Option<Vec<u8>> {
    if meta.kind() != FileType::RegularFile {
        return None;
    }
    let path = format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(&fd));
    let file = open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).ok()?;
    let mut value = [0u8; 256];
    let length = fgetxattr(&file, "security.capability", &mut value[..]).ok()?;
    Some(value.get(..length)?.to_vec())
}

/// Whether what the container has (`upper`) is what the image has (`lower`), for two things that are not
/// both directories.
fn same(upper: (&Meta, BorrowedFd<'_>), lower: (&Meta, BorrowedFd<'_>)) -> bool {
    let (a, b) = (upper.0, lower.0);
    if (a.mode, a.uid, a.gid, a.rdev) != (b.mode, b.uid, b.gid, b.rdev) {
        return false;
    }
    if capability(upper.1, a) != capability(lower.1, b) {
        return false;
    }
    if a.size != b.size || a.mtime.0 != b.mtime.0 {
        return false;
    }
    // Times that are whole seconds may have lost their fraction on the way into the image: look inside.
    if a.mtime.1 != 0 || b.mtime.1 != 0 {
        return a.mtime.1 == b.mtime.1;
    }
    match a.kind() {
        FileType::Symlink => {
            let target = |fd| readlinkat(fd, "", Vec::new()).ok();
            target(upper.1) == target(lower.1)
        }
        FileType::RegularFile => a.size == 0 || same_content(upper.1, lower.1, a.size),
        _ => true,
    }
}

/// Whether an entry the image does not have is one of the mount points every container gets.
fn mount_point(path: &str, meta: &Meta) -> bool {
    let plain = match meta.kind() {
        FileType::RegularFile => meta.size == 0,
        FileType::Directory | FileType::Symlink => true,
        _ => false,
    };
    plain && INIT_LAYER.contains(&path)
}

struct Walk {
    set: ChangeSet,
}

impl Walk {
    /// Everything under an image directory the container no longer has is deleted, name by name.
    fn deleted_from(&mut self, path: &str, lower: &Lower, kept: &[CString]) {
        for name in lower.names() {
            if !kept.contains(&name) {
                let gone = format!("{path}/{}", name.to_string_lossy());
                self.set.record(&gone, ChangeKind::Deleted);
            }
        }
    }

    fn directory(
        &mut self,
        upper: BorrowedFd<'_>,
        path: &str,
        lower: &Lower,
        depth: usize,
    ) -> Result<(), Errno> {
        if depth > DEPTH {
            return Err(Errno::NAMETOOLONG);
        }
        let entries = names(upper);
        if !lower.layers.is_empty() && opaque(upper) {
            self.deleted_from(path, lower, &entries);
        }
        for name in &entries {
            let meta = meta_at(upper, name.to_bytes())?;
            let here = format!("{path}/{}", name.to_string_lossy());
            let (image, below) = lower.child(name.to_bytes());
            if meta.is_whiteout() {
                if image.is_some() {
                    self.set.record(&here, ChangeKind::Deleted);
                }
                continue;
            }
            let Some((image, image_fd)) = image else {
                if mount_point(&here, &meta) {
                    continue;
                }
                // Written over one of them: Docker has the empty file in its init layer, so it was modified.
                let over = !meta.is_dir() && INIT_LAYER.contains(&here.as_str());
                let kind = if over {
                    ChangeKind::Modified
                } else {
                    ChangeKind::Added
                };
                self.set.record(&here, kind);
                if meta.is_dir() {
                    let dir = openat(upper, name.as_c_str(), DIR, Mode::empty())?;
                    self.directory(dir.as_fd(), &here, &Lower::default(), depth + 1)?;
                }
                continue;
            };
            match (meta.is_dir(), image.is_dir()) {
                (true, true) => {
                    if (meta.mode, meta.uid, meta.gid) != (image.mode, image.uid, image.gid) {
                        self.set.record(&here, ChangeKind::Modified);
                    }
                    let dir = openat(upper, name.as_c_str(), DIR, Mode::empty())?;
                    self.directory(dir.as_fd(), &here, &below, depth + 1)?;
                }
                (true, false) => {
                    self.set.record(&here, ChangeKind::Modified);
                    let dir = openat(upper, name.as_c_str(), DIR, Mode::empty())?;
                    self.directory(dir.as_fd(), &here, &Lower::default(), depth + 1)?;
                }
                (false, true) => {
                    self.set.record(&here, ChangeKind::Modified);
                    self.deleted_from(&here, &below, &[]);
                }
                (false, false) => {
                    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                    let fd = openat(upper, name.as_c_str(), flags, Mode::empty())?;
                    if !same((&meta, fd.as_fd()), (&image, image_fd.as_fd())) {
                        self.set.record(&here, ChangeKind::Modified);
                    }
                }
            }
        }
        Ok(())
    }
}

/// The changes of the writable layer at `upper` against the layers `lowers` (lowest first), sorted by path.
///
/// # Errors
/// A directory of the writable layer that could not be read.
pub(crate) fn changes(upper: &Path, lowers: &[PathBuf]) -> Result<Vec<Change>, Fault> {
    let what = "reading the container's writable layer";
    let upper = open(upper, DIR, Mode::empty()).map_err(|e| host(what, e))?;
    let layers = lowers.iter().rev();
    let lower = Lower {
        layers: layers
            .filter_map(|layer| open(layer, DIR, Mode::empty()).ok())
            .collect(),
    };
    let mut walk = Walk {
        set: ChangeSet::new(),
    };
    walk.directory(upper.as_fd(), "", &lower, 0)
        .map_err(|e| host(what, e))?;
    Ok(walk.set.into_sorted())
}
