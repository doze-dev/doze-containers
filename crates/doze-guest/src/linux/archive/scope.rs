//! A container's files as copy sees them: its root, and nothing a path could lead to outside it.
//!
//! Every path is opened with `openat2` and `RESOLVE_IN_ROOT` on a descriptor of the container's root: the
//! kernel follows symbolic links and `..` as a process chrooted there would, so no link, however it is made
//! or swapped while it is being followed, leads out. The root is `/proc/PID/root` of the container's first
//! process when it runs (its own view: its volumes and bind mounts are in it), and the mounted overlay when
//! it does not.
//!
//! Of a running container's mounts, copy looks into the same ones Docker's does: the root, and the mounts
//! its plan made from a volume, a host path or a generated file. A mount of any other kind (`/proc`, `/sys`,
//! `/dev`, a tmpfs) is shown as the empty directory or file it covers, and nothing under it is found: so
//! nothing is ever read from or written to a kernel file system on a container's say-so. Which mount a file
//! is on is the mount id `statx` gives.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use doze_containers_proto::guest::PathStat;
use doze_containers_proto::{ErrorCode, Fault};
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, ResolveFlags, StatxAttributes, StatxFlags, openat2,
    readlinkat, statx,
};
use rustix::io::Errno;

use crate::cpath::{self, Asked};
use crate::linux::host;

/// What `statx` says about a file, as far as copy uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Meta {
    /// Type and permission bits.
    pub(crate) mode: u32,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    pub(crate) size: u64,
    /// Modification time: seconds and nanoseconds.
    pub(crate) mtime: (i64, u32),
    pub(crate) ino: u64,
    pub(crate) dev: (u32, u32),
    /// A device node's numbers.
    pub(crate) rdev: (u32, u32),
    pub(crate) nlink: u32,
    /// The mount it is on.
    pub(crate) mount: u64,
    /// Whether it is the root of that mount.
    pub(crate) mount_root: bool,
}

impl Meta {
    pub(crate) fn kind(&self) -> FileType {
        FileType::from_raw_mode(self.mode)
    }

    pub(crate) fn is_dir(&self) -> bool {
        self.kind() == FileType::Directory
    }

    /// How overlayfs marks a name as deleted: a character device numbered 0, 0.
    pub(crate) fn is_whiteout(&self) -> bool {
        self.kind() == FileType::CharacterDevice && self.rdev == (0, 0)
    }
}

/// `statx` without following a link at the end. An empty `name` is the descriptor itself.
pub(crate) fn meta_at(dir: BorrowedFd<'_>, name: &[u8]) -> Result<Meta, Errno> {
    let mut flags = AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT;
    if name.is_empty() {
        flags |= AtFlags::EMPTY_PATH;
    }
    let found = statx(
        dir,
        name,
        flags,
        StatxFlags::BASIC_STATS | StatxFlags::MNT_ID,
    )?;
    if found.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        // Before Linux 5.8 there is no telling which mount a file is on.
        return Err(Errno::NOSYS);
    }
    Ok(Meta {
        mode: u32::from(found.stx_mode),
        uid: found.stx_uid,
        gid: found.stx_gid,
        size: found.stx_size,
        mtime: (found.stx_mtime.tv_sec, found.stx_mtime.tv_nsec),
        ino: found.stx_ino,
        dev: (found.stx_dev_major, found.stx_dev_minor),
        rdev: (found.stx_rdev_major, found.stx_rdev_minor),
        nlink: found.stx_nlink,
        mount: found.stx_mnt_id,
        mount_root: found.stx_attributes.contains(StatxAttributes::MOUNT_ROOT),
    })
}

/// Something found at a path.
#[derive(Debug)]
pub(crate) struct Found {
    /// A path descriptor of it (of the link itself, for a link that was not followed).
    pub(crate) fd: OwnedFd,
    pub(crate) meta: Meta,
    /// Whether it is the root of a mount copy does not look into: it is then shown as an empty directory
    /// or an empty file.
    pub(crate) covered: bool,
}

/// One container's root, and which of its mounts copy looks into.
#[derive(Debug)]
pub(crate) struct Scope {
    root: OwnedFd,
    /// The mounts copy looks into; the root's is the first.
    mounts: Vec<u64>,
    pub(crate) container: String,
    /// Whether the root may not be written: the container is not running and was prepared read-only. (A
    /// running one's root says so itself.)
    read_only_root: bool,
}

impl Scope {
    /// Opens the root at `root` (a path of the agent's) and finds the mounts at `destinations` in it.
    pub(crate) fn open(
        root: &std::path::Path,
        container: &str,
        destinations: &[String],
        read_only_root: bool,
    ) -> Result<Self, Fault> {
        let what = || format!("opening the root of container {container}");
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let root = rustix::fs::open(root, flags, Mode::empty()).map_err(|e| host(what(), e))?;
        let top = meta_at(root.as_fd(), b"").map_err(|e| host(what(), e))?;
        let mut scope = Self {
            root,
            mounts: vec![top.mount],
            container: container.to_owned(),
            read_only_root,
        };
        for destination in destinations {
            let relative = destination.trim_start_matches('/');
            if let Ok(fd) = scope.lookup(relative.as_bytes(), true)
                && let Ok(meta) = meta_at(fd.as_fd(), b"")
                && !scope.mounts.contains(&meta.mount)
            {
                scope.mounts.push(meta.mount);
            }
        }
        Ok(scope)
    }

    /// A path descriptor of `relative` (from the root; empty is the root). A link at its end is followed
    /// only with `follow`, or when the path ends in a slash or `/.`, as the kernel has it.
    pub(crate) fn lookup(&self, relative: &[u8], follow: bool) -> Result<OwnedFd, Errno> {
        let relative: &[u8] = if relative.is_empty() { b"." } else { relative };
        let mut flags = OFlags::PATH | OFlags::CLOEXEC;
        if !follow {
            flags |= OFlags::NOFOLLOW;
        }
        // One of /proc's links leads where the kernel says, not where a path does: never followed.
        let how = ResolveFlags::IN_ROOT | ResolveFlags::NO_MAGICLINKS;
        openat2(&self.root, relative, flags, Mode::empty(), how)
    }

    /// Whether copy looks into the mount a file is on.
    pub(crate) fn sees(&self, meta: &Meta) -> bool {
        self.mounts.contains(&meta.mount)
    }

    /// Whether a file is on the root mount itself.
    pub(crate) fn on_root(&self, meta: &Meta) -> bool {
        self.mounts.first() == Some(&meta.mount)
    }

    pub(crate) fn read_only_root(&self) -> bool {
        self.read_only_root
    }

    /// Docker's sentence for a path that is not there.
    pub(crate) fn missing(&self, path: &str) -> Fault {
        let message = format!(
            "Could not find the file {path} in container {}",
            self.container
        );
        Fault::new(ErrorCode::NotFound, message)
    }

    /// What is at the absolute path `path` (which may end in a slash or `/.`).
    ///
    /// # Errors
    /// Docker's sentences: `not-found` when nothing is there, or it is under a mount copy does not look
    /// into; the kernel's refusal otherwise, as Docker words it (`lstat PATH: not a directory`).
    pub(crate) fn find(&self, path: &str, follow: bool) -> Result<Found, Fault> {
        let relative = path.trim_start_matches('/');
        let refused = |errno: Errno| match errno {
            Errno::NOENT => self.missing(path),
            Errno::NOTDIR => Fault::new(ErrorCode::Host, format!("lstat {path}: not a directory")),
            Errno::XDEV => self.missing(path),
            Errno::LOOP => Fault::new(
                ErrorCode::Host,
                format!("lstat {path}: too many levels of symbolic links"),
            ),
            other => host(format!("lstat {path}"), other),
        };
        let fd = self.lookup(relative.as_bytes(), follow).map_err(refused)?;
        let meta = meta_at(fd.as_fd(), b"").map_err(refused)?;
        let covered = !self.sees(&meta);
        if covered && !meta.mount_root {
            return Err(self.missing(path));
        }
        Ok(Found { fd, meta, covered })
    }

    /// Where the link at the absolute clean path `at` points, if a link is there.
    fn link_at(&self, at: &[u8]) -> Option<Vec<u8>> {
        let relative = at.strip_prefix(b"/").unwrap_or(at);
        let fd = self.lookup(relative, false).ok()?;
        let meta = meta_at(fd.as_fd(), b"").ok()?;
        (meta.kind() == FileType::Symlink).then(|| link_of(fd.as_fd()))?
    }

    /// The absolute path `path` with every link on it followed inside the root, as far as it exists.
    pub(crate) fn canonical(&self, path: &[u8]) -> Option<Vec<u8>> {
        cpath::follow(path, &mut |at| self.link_at(at))
    }

    /// The answer to `archive-stat` for what was found at `asked`.
    pub(crate) fn stat(&self, asked: &Asked, found: &Found) -> PathStat {
        let link = found.meta.kind() == FileType::Symlink;
        let target = link
            .then(|| self.canonical(asked.path.as_bytes()))
            .flatten()
            .map(|target| String::from_utf8_lossy(&target).into_owned());
        let (mode, size) = shown(found);
        PathStat {
            name: asked.name(),
            size,
            mode,
            mtime_secs: found.meta.mtime.0,
            mtime_nanos: found.meta.mtime.1,
            link_target: target.unwrap_or_default(),
        }
    }
}

/// The mode and size to show for what was found: a mount point copy does not look into shows as empty.
pub(crate) fn shown(found: &Found) -> (u32, u64) {
    match (found.covered, found.meta.is_dir()) {
        (true, false) => (0o100_000 | found.meta.mode & 0o7777, 0),
        _ => (found.meta.mode, found.meta.size),
    }
}

/// The target of the symbolic link a path descriptor is of.
pub(crate) fn link_of(link: BorrowedFd<'_>) -> Option<Vec<u8>> {
    let target = readlinkat(link, "", Vec::new()).ok()?;
    Some(target.into_bytes())
}
