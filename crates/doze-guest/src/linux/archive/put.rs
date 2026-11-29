//! Unpacking a tar archive into a directory of a container (`docker cp` to a container).
//!
//! What Docker's engine does with each entry is done here, and the recorded cases hold it to that: a name is
//! cleaned as text and must stay under the directory (`../x` is refused, `/x` is `x`); directories that are
//! missing on the way are made (0755, root's); what is already there is replaced, except a directory by a
//! directory; a symbolic link is made as it is given, unless its target, read as text, climbs out of the
//! directory; a hard link's target is a path under the directory; devices and FIFOs are made.
//!
//! What keeps all of it inside the container is not those checks. Every directory an entry goes into is
//! opened from the container's root with `RESOLVE_IN_ROOT`, so a link in the way (one the archive made a
//! moment ago, or one the container had) leads where it would lead a process inside the container and
//! nowhere else. The entry itself is then made by its last name in that directory and never through a
//! link: what is there is removed first, a file is created with `O_EXCL | O_NOFOLLOW`, owners and times are
//! set without following, and a mode is set through a descriptor. A directory on a mount copy does not look
//! into (`/proc`, a tmpfs) is refused, where Docker would write under the mount, out of the container's sight.
//!
//! Kept of each entry: the kind, the mode with set-id and sticky bits, the owner and group (or the one user
//! the request names), the modification time to the nanosecond, and the extended attributes
//! `security.capability` and `user.*`. A hard link entry's own owner and mode are not applied: they are the
//! file's.

use std::ffi::CString;
use std::fs::File;
use std::io::Write as _;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};

use doze_containers_proto::{ErrorCode, Fault};
use rustix::fs::{
    AtFlags, Dir, FileType, Gid, Mode, OFlags, Timespec, Timestamps, Uid, XattrFlags, chmod,
    chownat, fchmod, fchown, fsetxattr, futimens, linkat, makedev, mkdirat, mknodat, openat,
    symlinkat, unlinkat, utimensat,
};
use rustix::io::Errno;

use super::scope::{Meta, Scope, meta_at};
use crate::cpath::{self, Place};
use crate::linux::host;
use crate::tar::{Entry, Event, Kind, Reader};

/// How deep a directory that is being replaced may go.
const DEPTH: usize = 512;
/// How many directories' times are remembered to be set at the end.
const MOST_DIRS: usize = 1_000_000;

/// Where an archive is to be unpacked, held from the request until the engine connects.
#[derive(Debug)]
pub(crate) struct Job {
    pub(crate) scope: Scope,
    /// The directory, as an absolute path with every link followed.
    pub(crate) into: Vec<u8>,
    /// The directory as it was asked for, clean: what Docker's sentences name, and what its checks of
    /// names are made against.
    pub(crate) shown: Vec<u8>,
    pub(crate) no_overwrite: bool,
    /// The owner of everything unpacked, when the request names one.
    pub(crate) owner: Option<(u32, u32)>,
}

struct Unpack<'a> {
    job: &'a Job,
    /// The directory the last entry went into: entries of one directory come together.
    parent: Option<(Vec<u8>, OwnedFd)>,
    /// The file whose content is arriving.
    open: Option<(File, Entry)>,
    /// Directories the archive named, with the times they get once everything is in them.
    dirs: Vec<(Vec<u8>, (i64, u32))>,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn times((seconds, nanos): (i64, u32)) -> Timestamps {
    let at = Timespec {
        tv_sec: seconds,
        tv_nsec: i64::from(nanos),
    };
    Timestamps {
        last_access: at,
        last_modification: at,
    }
}

/// Removes what is at `leaf` in `parent`, with everything in it if it is a directory. Nothing is followed,
/// and a directory with another file system mounted on it is not emptied: it is in use.
fn remove_all(parent: BorrowedFd<'_>, leaf: &[u8], depth: usize) -> Result<(), Errno> {
    match unlinkat(parent, leaf, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => return Ok(()),
        Err(Errno::ISDIR | Errno::PERM) => {}
        Err(e) => return Err(e),
    }
    if depth > DEPTH {
        return Err(Errno::NAMETOOLONG);
    }
    if meta_at(parent, leaf)?.mount != meta_at(parent, b"")?.mount {
        return Err(Errno::BUSY);
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = openat(parent, leaf, flags, Mode::empty())?;
    let names: Vec<CString> = Dir::read_from(&dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_owned())
        .filter(|name| !matches!(name.to_bytes(), b"." | b".."))
        .collect();
    for name in names {
        remove_all(dir.as_fd(), name.to_bytes(), depth + 1)?;
    }
    unlinkat(parent, leaf, AtFlags::REMOVEDIR)
}

/// The attributes of an entry that are applied: the capability of a program, and the user's own.
fn xattrs(file: BorrowedFd<'_>, entry: &Entry) {
    for (name, value) in &entry.xattrs {
        if name == b"security.capability" || name.starts_with(b"user.") {
            // A file system without them, or one that refuses this one, is no reason to fail: Docker
            // passes over both.
            let _ = fsetxattr(file, name.as_slice(), value, XattrFlags::empty());
        }
    }
}

impl Unpack<'_> {
    fn owner(&self, entry: &Entry) -> Result<(Option<Uid>, Option<Gid>), Fault> {
        let (uid, gid) = match self.job.owner {
            Some(owner) => owner,
            None => {
                let id = |n: u64| u32::try_from(n).ok().filter(|n| *n != u32::MAX);
                let both = id(entry.uid).zip(id(entry.gid));
                both.ok_or_else(|| Fault::new(ErrorCode::Invalid, "an owner id that is none"))?
            }
        };
        Ok((Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid))))
    }

    /// A descriptor of the directory at the absolute path `path`, which must be one copy writes into.
    fn open_dir(&self, path: &[u8]) -> Result<OwnedFd, Errno> {
        let relative = path.strip_prefix(b"/").unwrap_or(path);
        let fd = self.job.scope.lookup(relative, true)?;
        let meta = meta_at(fd.as_fd(), b"")?;
        if !meta.is_dir() {
            return Err(Errno::NOTDIR);
        }
        if !self.job.scope.sees(&meta) {
            return Err(Errno::XDEV);
        }
        Ok(fd)
    }

    fn refused(&self, what: &str, path: &[u8], errno: Errno) -> Fault {
        if errno == Errno::XDEV {
            let message = format!(
                "{} is on a mount of the container that copy does not write into (a tmpfs or a kernel file system)",
                text(path)
            );
            return Fault::new(ErrorCode::Invalid, message);
        }
        host(format!("{what} {}", text(path)), errno)
    }

    /// The directory an entry goes into, made if it (or what is above it, down from the directory being
    /// unpacked into) is not there.
    fn directory(&self, path: &[u8]) -> Result<OwnedFd, Fault> {
        let refused = |errno| self.refused("opening", path, errno);
        match self.open_dir(path) {
            Err(Errno::NOENT) => {}
            other => return other.map_err(refused),
        }
        let below = path.strip_prefix(self.job.into.as_slice()).unwrap_or(path);
        let mut at = self.job.into.clone();
        for part in below.split(|b| *b == b'/').filter(|part| !part.is_empty()) {
            let above = self.open_dir(&at).map_err(refused)?;
            if at != b"/" {
                at.push(b'/');
            }
            at.extend_from_slice(part);
            match mkdirat(&above, part, Mode::from_raw_mode(0o755)) {
                Ok(()) => {
                    let root = (Some(Uid::ROOT), Some(Gid::ROOT));
                    chownat(&above, part, root.0, root.1, AtFlags::SYMLINK_NOFOLLOW)
                        .map_err(refused)?;
                }
                Err(Errno::EXIST) => {}
                Err(e) => return Err(refused(e)),
            }
        }
        self.open_dir(path).map_err(refused)
    }

    /// Makes room for an entry at `leaf`: what is there goes, unless both it and the entry are directories.
    fn replace(
        &self,
        parent: BorrowedFd<'_>,
        leaf: &[u8],
        entry: &Entry,
        at: &[u8],
    ) -> Result<Option<Meta>, Fault> {
        let existing = match meta_at(parent, leaf) {
            Ok(meta) => meta,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(self.refused("looking at", at, e)),
        };
        let (is_dir, wants_dir) = (existing.is_dir(), entry.kind == Kind::Dir);
        if is_dir && wants_dir {
            return Ok(Some(existing));
        }
        if self.job.no_overwrite && is_dir != wants_dir {
            let (there, coming) = if is_dir {
                ("directory", "non-directory")
            } else {
                ("non-directory", "directory")
            };
            let message = format!(
                "cannot overwrite {there} {:?} with {coming} {:?}",
                text(at),
                text(&self.job.shown)
            );
            return Err(Fault::new(ErrorCode::Conflict, message));
        }
        remove_all(parent, leaf, 0).map_err(|e| self.refused("replacing", at, e))?;
        Ok(None)
    }

    /// An entry's header has arrived: make it. `at` is its path as Docker would name it.
    fn begin(&mut self, entry: Entry) -> Result<(), Fault> {
        let job = self.job;
        let Place::At(at) = cpath::place(&job.shown, &entry.path)? else {
            return Ok(());
        };
        let below = at.get(job.shown.len()..).unwrap_or_default();
        let full = cpath::join(&job.into, below);
        let (parent_path, leaf) = (cpath::dir(&full).to_vec(), cpath::base(&full).to_vec());
        if self
            .parent
            .as_ref()
            .is_none_or(|(path, _)| *path != parent_path)
        {
            let fd = self.directory(&parent_path)?;
            self.parent = Some((parent_path, fd));
        }
        let Some((_, parent)) = &self.parent else {
            return Ok(());
        };
        let parent = parent.as_fd();
        let existing = self.replace(parent, &leaf, &entry, &at)?;
        if existing.is_some_and(|there| !job.scope.sees(&there)) {
            return Err(self.refused("making", &at, Errno::XDEV));
        }
        let refused = |errno| self.refused("making", &at, errno);
        let owner = self.owner(&entry)?;
        let mode = Mode::from_raw_mode(entry.mode & 0o7777);
        let when = times((entry.mtime, entry.mtime_nanos));
        let nofollow = AtFlags::SYMLINK_NOFOLLOW;
        match entry.kind {
            Kind::File => {
                let flags = OFlags::WRONLY
                    | OFlags::CREATE
                    | OFlags::EXCL
                    | OFlags::NOFOLLOW
                    | OFlags::CLOEXEC;
                let file = openat(parent, leaf.as_slice(), flags, Mode::from_raw_mode(0o600));
                self.open = Some((File::from(file.map_err(refused)?), entry));
            }
            Kind::Dir => {
                if existing.is_none() {
                    mkdirat(parent, leaf.as_slice(), Mode::from_raw_mode(0o700))
                        .map_err(refused)?;
                }
                let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                let dir = openat(parent, leaf.as_slice(), flags, Mode::empty()).map_err(refused)?;
                fchown(&dir, owner.0, owner.1).map_err(refused)?;
                fchmod(&dir, mode).map_err(refused)?;
                xattrs(dir.as_fd(), &entry);
                if self.dirs.len() < MOST_DIRS {
                    self.dirs.push((full, (entry.mtime, entry.mtime_nanos)));
                }
            }
            Kind::Symlink => {
                cpath::check_symlink(&job.shown, &at, &entry.link)?;
                symlinkat(entry.link.as_slice(), parent, leaf.as_slice()).map_err(refused)?;
                chownat(parent, leaf.as_slice(), owner.0, owner.1, nofollow).map_err(refused)?;
                utimensat(parent, leaf.as_slice(), &when, nofollow).map_err(refused)?;
            }
            Kind::Hardlink => self.hardlink(parent, &leaf, &entry, &at)?,
            Kind::Char | Kind::Block | Kind::Fifo => self.node(parent, &leaf, &entry, &at)?,
        }
        Ok(())
    }

    /// A device or a FIFO.
    fn node(
        &self,
        parent: BorrowedFd<'_>,
        leaf: &[u8],
        entry: &Entry,
        at: &[u8],
    ) -> Result<(), Fault> {
        let refused = |errno| self.refused("making", at, errno);
        let owner = self.owner(entry)?;
        let mode = Mode::from_raw_mode(entry.mode & 0o7777);
        let when = times((entry.mtime, entry.mtime_nanos));
        let nofollow = AtFlags::SYMLINK_NOFOLLOW;
        let kind = match entry.kind {
            Kind::Char => FileType::CharacterDevice,
            Kind::Block => FileType::BlockDevice,
            _ => FileType::Fifo,
        };
        let device = makedev(entry.device.0, entry.device.1);
        mknodat(parent, leaf, kind, mode, device).map_err(refused)?;
        chownat(parent, leaf, owner.0, owner.1, nofollow).map_err(refused)?;
        // The mode again, past the agent's umask, on the node itself and never through its name.
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let node = openat(parent, leaf, flags, Mode::empty()).map_err(refused)?;
        chmod(format!("/proc/self/fd/{}", node.as_raw_fd()), mode).map_err(refused)?;
        utimensat(parent, leaf, &when, nofollow).map_err(refused)
    }

    /// Another name for a file that is already in the container, at a path under the directory.
    fn hardlink(
        &self,
        parent: BorrowedFd<'_>,
        leaf: &[u8],
        entry: &Entry,
        at: &[u8],
    ) -> Result<(), Fault> {
        let job = self.job;
        let target = cpath::hardlink_target(&job.shown, &entry.link)?;
        let below = target.get(job.shown.len()..).unwrap_or_default();
        let target = cpath::join(&job.into, below);
        let relative = target.strip_prefix(b"/").unwrap_or(&target);
        let missing = |_| {
            let message = format!(
                "the hard link {} names {}, which is not in container {}",
                text(at),
                text(&target),
                job.scope.container
            );
            Fault::new(ErrorCode::NotFound, message)
        };
        let file = job.scope.lookup(relative, false).map_err(missing)?;
        let meta = meta_at(file.as_fd(), b"").map_err(missing)?;
        if !job.scope.sees(&meta) {
            return Err(missing(Errno::XDEV));
        }
        linkat(&file, "", parent, leaf, AtFlags::EMPTY_PATH)
            .map_err(|e| self.refused("linking", at, e))
    }

    fn data(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        match &mut self.open {
            Some((file, entry)) => file
                .write_all(bytes)
                .map_err(|e| host(format!("writing {}", text(&entry.path)), e)),
            None => Ok(()),
        }
    }

    /// The current entry is complete: a file gets its owner, mode, attributes and time.
    fn end(&mut self) -> Result<(), Fault> {
        let Some((file, entry)) = self.open.take() else {
            return Ok(());
        };
        let refused = |errno| host(format!("finishing {}", text(&entry.path)), errno);
        let owner = self.owner(&entry)?;
        fchown(&file, owner.0, owner.1).map_err(refused)?;
        fchmod(&file, Mode::from_raw_mode(entry.mode & 0o7777)).map_err(refused)?;
        xattrs(file.as_fd(), &entry);
        futimens(&file, &times((entry.mtime, entry.mtime_nanos))).map_err(refused)
    }

    /// Everything is unpacked: the directories the archive named get its times, deepest last made first.
    fn finish(&mut self) {
        self.parent = None;
        for (path, when) in std::mem::take(&mut self.dirs).into_iter().rev() {
            let (above, leaf) = (cpath::dir(&path), cpath::base(&path));
            if let Ok(parent) = self.open_dir(above) {
                let _ = utimensat(&parent, leaf, &times(when), AtFlags::SYMLINK_NOFOLLOW);
            }
        }
    }
}

/// Unpacks the archive that `read` gives the bytes of (0 at its end) into `job`'s directory.
///
/// # Errors
/// The first entry that could not be made, in Docker's words where Docker has them, or an archive that is
/// not one. What was unpacked before it stays.
pub(crate) fn unpack(
    job: &Job,
    read: &mut dyn FnMut(&mut [u8]) -> std::io::Result<usize>,
) -> Result<(), Fault> {
    let mut unpack = Unpack {
        job,
        parent: None,
        open: None,
        dirs: Vec::new(),
    };
    let mut reader = Reader::new();
    let mut buffer = vec![0u8; 256 * 1024];
    let archive = |error: crate::tar::TarError| Fault::new(ErrorCode::Invalid, error.0);
    loop {
        let count = read(&mut buffer).map_err(|e| host("reading the archive", e))?;
        if count == 0 {
            break;
        }
        let mut input = buffer.get(..count).unwrap_or_default();
        while let Some(event) = reader.next(&mut input).map_err(archive)? {
            match event {
                Event::Entry(entry) => unpack.begin(*entry)?,
                Event::Data(bytes) => unpack.data(bytes)?,
                Event::EndOfEntry => unpack.end()?,
                Event::End => {}
            }
        }
    }
    reader.finish().map_err(archive)?;
    unpack.finish();
    Ok(())
}
