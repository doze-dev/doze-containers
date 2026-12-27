//! Copying a directory's content into a volume as it is: the "copy-up" of an empty volume from the image.
//!
//! What Docker's copy does, this does: every file, directory, symlink and special file, with its owner, mode,
//! extended attributes (file capabilities and ACLs are among them) and modification time; files that are hard
//! links of each other stay hard links; holes in sparse files stay holes. Everything is done through directory
//! descriptors, entry by entry, and no symlink is ever followed: the source is an image's content and may be
//! anything.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::fs::{
    AtFlags, Dir, FileType, Gid, Mode, OFlags, SeekFrom, Stat, Timespec, Timestamps, Uid,
    XattrFlags, chownat, fchmod, fchown, fgetxattr, flistxattr, fsetxattr, fstat, ftruncate,
    futimens, linkat, mkdirat, mknodat, openat, readlinkat, seek, statat, symlinkat, utimensat,
};
use rustix::io::{Errno, pread, pwrite};

/// How deep a tree may go. Each level holds two descriptors open.
const DEPTH: usize = 200;

/// What the copy keeps as it goes.
struct Copy<'a> {
    /// The destination's top, which hard links are made relative to.
    top: BorrowedFd<'a>,
    /// Files with more than one link already copied: (device, inode) to their path under `top`.
    linked: BTreeMap<(u64, u64), Vec<u8>>,
    buffer: Vec<u8>,
}

fn times(stat: &Stat) -> Timestamps {
    let at = |sec: i64, nsec: u64| Timespec {
        tv_sec: sec,
        tv_nsec: i64::try_from(nsec).unwrap_or(0),
    };
    Timestamps {
        last_access: at(stat.st_atime, stat.st_atime_nsec),
        last_modification: at(stat.st_mtime, stat.st_mtime_nsec),
    }
}

fn owner(stat: &Stat) -> (Option<Uid>, Option<Gid>) {
    (
        Some(Uid::from_raw(stat.st_uid)),
        Some(Gid::from_raw(stat.st_gid)),
    )
}

/// The extended attributes of one open file or directory, onto another. A file system that has none says so,
/// and that is fine.
fn xattrs(from: BorrowedFd<'_>, to: BorrowedFd<'_>) -> io::Result<()> {
    let mut names = vec![0u8; 64 * 1024];
    let length = match flistxattr(from, &mut names[..]) {
        Ok(length) => length,
        Err(Errno::NOTSUP | Errno::NOSYS) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let mut value = vec![0u8; 64 * 1024];
    for name in names
        .get(..length)
        .unwrap_or_default()
        .split(|b| *b == 0)
        .filter(|n| !n.is_empty())
    {
        let name = CString::new(name).map_err(|_| io::ErrorKind::InvalidData)?;
        let Ok(size) = fgetxattr(from, name.as_c_str(), &mut value[..]) else {
            continue;
        };
        fsetxattr(
            to,
            name.as_c_str(),
            value.get(..size).unwrap_or_default(),
            XattrFlags::empty(),
        )?;
    }
    Ok(())
}

/// Owner, mode, extended attributes and times of an open file or directory, in the order that keeps them (a
/// change of owner clears the set-id bits, so the mode comes after it).
fn meta(from: BorrowedFd<'_>, to: BorrowedFd<'_>, stat: &Stat) -> io::Result<()> {
    let (uid, gid) = owner(stat);
    fchown(to, uid, gid)?;
    fchmod(to, Mode::from_raw_mode(stat.st_mode & 0o7777))?;
    xattrs(from, to)?;
    Ok(futimens(to, &times(stat))?)
}

impl Copy<'_> {
    /// A file's data, range by range, leaving the holes holes.
    fn data(&mut self, from: BorrowedFd<'_>, to: BorrowedFd<'_>, size: u64) -> io::Result<()> {
        ftruncate(to, size)?;
        let mut at = 0;
        while at < size {
            // Where the next data starts and where it ends; a file system that cannot say is all data.
            let start = match seek(from, SeekFrom::Data(at)) {
                Ok(start) => start,
                Err(Errno::NXIO) => break,
                Err(_) => at,
            };
            let end = seek(from, SeekFrom::Hole(start))
                .unwrap_or(size)
                .max(start + 1)
                .min(size);
            let mut offset = start;
            while offset < end {
                let want = usize::try_from(end - offset)
                    .unwrap_or(usize::MAX)
                    .min(self.buffer.len());
                let read = pread(
                    from,
                    self.buffer.get_mut(..want).unwrap_or_default(),
                    offset,
                )?;
                if read == 0 {
                    return Ok(());
                }
                let mut written = 0;
                while written < read {
                    let chunk = self.buffer.get(written..read).unwrap_or_default();
                    written += pwrite(to, chunk, offset + u64::try_from(written).unwrap_or(0))?;
                }
                offset += u64::try_from(read).unwrap_or(0);
            }
            at = end;
        }
        Ok(())
    }

    fn file(
        &mut self,
        from: BorrowedFd<'_>,
        to: BorrowedFd<'_>,
        name: &CStr,
        stat: &Stat,
        path: &[u8],
    ) -> io::Result<()> {
        let identity = (stat.st_dev, stat.st_ino);
        if stat.st_nlink > 1 {
            if let Some(first) = self.linked.get(&identity) {
                return Ok(linkat(
                    self.top,
                    first.as_slice(),
                    to,
                    name,
                    AtFlags::empty(),
                )?);
            }
            self.linked.insert(identity, path.to_vec());
        }
        let source = openat(
            from,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let target = openat(to, name, flags, Mode::from_raw_mode(0o600))?;
        self.data(
            source.as_fd(),
            target.as_fd(),
            u64::try_from(stat.st_size).unwrap_or(0),
        )?;
        meta(source.as_fd(), target.as_fd(), stat)
    }

    /// Everything that is neither a directory nor a regular file: made anew, never opened.
    fn other(to: BorrowedFd<'_>, name: &CStr, stat: &Stat, from: BorrowedFd<'_>) -> io::Result<()> {
        let kind = FileType::from_raw_mode(stat.st_mode);
        if kind == FileType::Symlink {
            let target = readlinkat(from, name, Vec::new())?;
            symlinkat(target.as_c_str(), to, name)?;
        } else {
            mknodat(
                to,
                name,
                kind,
                Mode::from_raw_mode(stat.st_mode & 0o7777),
                stat.st_rdev,
            )?;
        }
        let (uid, gid) = owner(stat);
        chownat(to, name, uid, gid, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(utimensat(
            to,
            name,
            &times(stat),
            AtFlags::SYMLINK_NOFOLLOW,
        )?)
    }

    fn directory(
        &mut self,
        from: BorrowedFd<'_>,
        to: BorrowedFd<'_>,
        path: &[u8],
        depth: usize,
    ) -> io::Result<()> {
        if depth > DEPTH {
            return Err(io::Error::other("the directory tree is too deep to copy"));
        }
        let names: Vec<CString> = Dir::read_from(from)?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_owned())
            .filter(|name| !matches!(name.to_bytes(), b"." | b".."))
            .collect();
        for name in names {
            let stat = statat(from, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)?;
            let mut below = path.to_vec();
            if !below.is_empty() {
                below.push(b'/');
            }
            below.extend_from_slice(name.to_bytes());
            match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory => {
                    mkdirat(to, name.as_c_str(), Mode::from_raw_mode(0o700))?;
                    let flags =
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                    let source = openat(from, name.as_c_str(), flags, Mode::empty())?;
                    let target = openat(to, name.as_c_str(), flags, Mode::empty())?;
                    self.directory(source.as_fd(), target.as_fd(), &below, depth + 1)?;
                    meta(source.as_fd(), target.as_fd(), &stat)?;
                }
                FileType::RegularFile => self.file(from, to, name.as_c_str(), &stat, &below)?,
                _ => Self::other(to, name.as_c_str(), &stat, from)?,
            }
        }
        Ok(())
    }
}

/// Copies everything in the directory `from` into the directory `to` (which should be empty), and then gives
/// `to` itself `from`'s owner, mode, extended attributes and times.
///
/// # Errors
/// The first thing that could not be read or made. What was copied before it stays; the caller decides what a
/// half-made copy means (for a volume: it is deleted, `voldir.rs`).
pub(crate) fn copy_tree(from: &OwnedFd, to: &OwnedFd) -> io::Result<()> {
    let mut copy = Copy {
        top: to.as_fd(),
        linked: BTreeMap::new(),
        buffer: vec![0u8; 1 << 20],
    };
    copy.directory(from.as_fd(), to.as_fd(), b"", 0)?;
    meta(from.as_fd(), to.as_fd(), &fstat(from)?)
}

/// Gives an open directory `to` the owner, mode, extended attributes and times of `from`.
pub(crate) fn dress(from: &std::fs::File, to: &std::fs::File) -> io::Result<()> {
    meta(from.as_fd(), to.as_fd(), &fstat(from)?)
}
