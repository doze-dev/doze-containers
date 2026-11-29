//! Reading a path of a container out as a tar archive (`docker cp` from a container, `docker export`).
//!
//! The entries are what Docker's are, in its order: a directory before what is in it, names sorted within a
//! directory, each named from the last part of the path that was asked for. A file with more than one name
//! is written once and is a hard link entry after that. Nothing is followed and nothing but a regular file
//! is ever opened for reading: a link, a device or a FIFO is its header only, and a socket is left out. A
//! regular file is opened through the path descriptor that was looked at (`/proc/self/fd/N`), so what is
//! read is the file that was found to be regular, whatever its name points to by then.
//!
//! Kept of each entry: the kind, the permission bits with set-id and sticky, the numeric owner and group,
//! the modification time in whole seconds (as Docker writes it), a link's target, a device's numbers, and
//! of extended attributes `security.capability` (the one Docker keeps).

use std::collections::BTreeMap;
use std::ffi::CString;
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};

use rustix::fs::{Dir, FileType, Mode, OFlags, fgetxattr, open, openat};
use rustix::io::Errno;

use super::scope::{Found, Meta, Scope, link_of, meta_at};
use crate::tar::{self, Entry, Kind};

/// How deep a tree may go: each level holds two descriptors open and one frame of the stack.
const DEPTH: usize = 512;

/// What a `get` or an `export` reads out, held from the request until the engine connects.
#[derive(Debug)]
pub(crate) struct Job {
    pub(crate) scope: Scope,
    pub(crate) found: Found,
    /// The name of the first entry; `None` for an export, whose entries are the root's content without the
    /// root itself.
    pub(crate) name: Option<Vec<u8>>,
}

struct Walk<'a, W: Write> {
    scope: &'a Scope,
    out: W,
    /// Files with more than one name already written: (device, inode) to the name they went under.
    linked: BTreeMap<((u32, u32), u64), Vec<u8>>,
    buffer: Vec<u8>,
}

/// Opens for reading what a path descriptor is of.
fn reopen(fd: BorrowedFd<'_>, flags: OFlags) -> Result<OwnedFd, Errno> {
    let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    open(
        path,
        flags | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    )
}

fn invalid(error: tar::TarError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.0)
}

impl<W: Write> Walk<'_, W> {
    fn header(&mut self, entry: &Entry) -> io::Result<()> {
        let header = tar::header(entry).map_err(invalid)?;
        self.out.write_all(&header)
    }

    /// One entry, and everything under it if it is a directory copy looks into.
    fn entry(
        &mut self,
        fd: BorrowedFd<'_>,
        meta: &Meta,
        name: &[u8],
        depth: usize,
    ) -> io::Result<()> {
        let mut entry = Entry {
            path: name.to_vec(),
            mode: meta.mode & 0o7777,
            uid: u64::from(meta.uid),
            gid: u64::from(meta.gid),
            mtime: meta.mtime.0,
            ..Entry::default()
        };
        let seen = self.scope.sees(meta);
        match meta.kind() {
            FileType::Directory => {
                entry.kind = Kind::Dir;
                self.header(&entry)?;
                if seen {
                    let prefix = [name.strip_suffix(b"/").unwrap_or(name), b"/"].concat();
                    self.children(fd, &prefix, depth)?;
                }
                Ok(())
            }
            // A mount point copy does not look into, with a file mounted on it: an empty file.
            _ if !seen => self.header(&entry),
            FileType::RegularFile => self.file(fd, meta, entry),
            FileType::Symlink => {
                entry.kind = Kind::Symlink;
                entry.link = link_of(fd).unwrap_or_default();
                self.header(&entry)
            }
            kind @ (FileType::CharacterDevice | FileType::BlockDevice) => {
                let block = kind == FileType::BlockDevice;
                entry.kind = if block { Kind::Block } else { Kind::Char };
                entry.device = meta.rdev;
                self.header(&entry)
            }
            FileType::Fifo => {
                entry.kind = Kind::Fifo;
                self.header(&entry)
            }
            // A socket cannot be in an archive; Docker leaves them out too.
            _ => Ok(()),
        }
    }

    fn file(&mut self, fd: BorrowedFd<'_>, meta: &Meta, mut entry: Entry) -> io::Result<()> {
        if meta.nlink > 1 {
            if let Some(first) = self.linked.get(&(meta.dev, meta.ino)) {
                entry.kind = Kind::Hardlink;
                entry.link.clone_from(first);
                return self.header(&entry);
            }
            self.linked.insert((meta.dev, meta.ino), entry.path.clone());
        }
        let file = reopen(fd, OFlags::RDONLY)?;
        let mut value = [0u8; 256];
        if let Ok(length) = fgetxattr(&file, "security.capability", &mut value[..]) {
            let value = value.get(..length).unwrap_or_default().to_vec();
            entry.xattrs.push((b"security.capability".to_vec(), value));
        }
        entry.size = meta.size;
        self.header(&entry)?;
        // Exactly the size the header says: a file that shrinks meanwhile is filled with zeros, one that
        // grows is cut, and the archive stays an archive.
        let mut left = meta.size;
        while left > 0 {
            let want = usize::try_from(left)
                .unwrap_or(usize::MAX)
                .min(self.buffer.len());
            let chunk = self.buffer.get_mut(..want).unwrap_or_default();
            let read = match rustix::io::read(&file, &mut *chunk) {
                Ok(0) => {
                    chunk.fill(0);
                    want
                }
                Ok(read) => read,
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            };
            self.out.write_all(chunk.get(..read).unwrap_or_default())?;
            left -= read as u64;
        }
        let zeros = [0u8; tar::BLOCK];
        self.out
            .write_all(zeros.get(..tar::padding(meta.size)).unwrap_or_default())
    }

    /// Everything in the directory `fd` is a path descriptor of, each named `prefix` and its own name.
    fn children(&mut self, fd: BorrowedFd<'_>, prefix: &[u8], depth: usize) -> io::Result<()> {
        if depth > DEPTH {
            return Err(io::Error::other(
                "the directory tree is too deep to archive",
            ));
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let dir = openat(fd, ".", flags, Mode::empty())?;
        let mut names: Vec<CString> = Dir::read_from(&dir)?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_owned())
            .filter(|name| !matches!(name.to_bytes(), b"." | b".."))
            .collect();
        names.sort();
        for name in names {
            let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            // Gone since the directory was read: not there, as far as the archive goes.
            let Ok(child) = openat(&dir, name.as_c_str(), flags, Mode::empty()) else {
                continue;
            };
            let Ok(meta) = meta_at(child.as_fd(), b"") else {
                continue;
            };
            let path = [prefix, name.to_bytes()].concat();
            self.entry(child.as_fd(), &meta, &path, depth + 1)?;
        }
        Ok(())
    }
}

/// Writes the archive of `job` to `out`, end marker included.
///
/// # Errors
/// What could not be read, or `out`'s refusal. The archive then has no end marker.
pub(crate) fn write(job: &Job, out: impl Write) -> io::Result<()> {
    let mut walk = Walk {
        scope: &job.scope,
        out: io::BufWriter::with_capacity(256 * 1024, out),
        linked: BTreeMap::new(),
        buffer: vec![0u8; 256 * 1024],
    };
    let fd = job.found.fd.as_fd();
    match &job.name {
        Some(name) => walk.entry(fd, &job.found.meta, name, 0)?,
        None => walk.children(fd, b"", 0)?,
    }
    walk.out.write_all(&tar::END)?;
    walk.out.flush()
}
