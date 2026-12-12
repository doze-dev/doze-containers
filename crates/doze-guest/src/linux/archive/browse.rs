//! A container's files as a person browses them (the app's Files tab): `list-dir` and `read-file`. A path is found
//! as `archive-stat` finds one, inside the container's root ([`Scope`]), with a link at its end followed (inside the
//! root too); nothing is written. A mount copy does not look into (`/proc`, `/sys`, a tmpfs) lists as empty, and
//! nothing under it is read: so nothing of a kernel file system is ever read on a container's say-so.

use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;

use doze_containers_proto::files::{
    DirEntry, DirListing, EntryKind, FileChunk, LIST_MOST, ListDir, READ_MOST, ReadFile,
};
use doze_containers_proto::guest::Answer;
use doze_containers_proto::{ErrorCode, Fault};
use rustix::fs::{FileType, Mode, OFlags};

use super::scope::{Found, Meta, Scope, meta_at};
use super::{Archive, Target};
use crate::cpath::Asked;
use crate::linux::host;

fn kind(meta: &Meta) -> EntryKind {
    match meta.kind() {
        FileType::RegularFile => EntryKind::File,
        FileType::Directory => EntryKind::Dir,
        FileType::Symlink => EntryKind::Link,
        _ => EntryKind::Other,
    }
}

/// A descriptor that reads what a path descriptor names (the same file: `/proc/self/fd` reopens it, it does not
/// look a path up again).
fn reopen(fd: &OwnedFd, flags: OFlags) -> Result<OwnedFd, rustix::io::Errno> {
    let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    rustix::fs::open(
        path,
        flags | OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

/// The absolute path `path` with every link on it followed inside the root, as text.
fn shown(scope: &Scope, path: &[u8]) -> String {
    let found = scope.canonical(path).unwrap_or_else(|| path.to_vec());
    String::from_utf8_lossy(&found).into_owned()
}

/// One name of a directory as first read: its kind by the directory itself, and where a link leads.
struct Named {
    name: Vec<u8>,
    kind: EntryKind,
    leads_to: Option<EntryKind>,
}

impl Named {
    fn opens(&self) -> bool {
        self.kind == EntryKind::Dir || self.leads_to == Some(EntryKind::Dir)
    }
}

/// What the link `name` in the directory `dir` (absolute, links followed) leads to, inside the root.
fn leads_to(scope: &Scope, dir: &str, name: &[u8]) -> Option<EntryKind> {
    let relative = [dir.trim_start_matches('/').as_bytes(), b"/", name].concat();
    let fd = scope.lookup(&relative, true).ok()?;
    let meta = meta_at(fd.as_fd(), b"").ok()?;
    (scope.sees(&meta) || meta.mount_root).then(|| kind(&meta))
}

/// Every name of the directory `found` (shown as `dir`), with its kind: the directory's own word for it where it
/// has one, `statx` where not.
fn names(scope: &Scope, found: &Found, dir: &str) -> Result<Vec<Named>, Fault> {
    let what = || format!("reading the directory {dir}");
    let opened = reopen(&found.fd, OFlags::DIRECTORY).map_err(|e| host(what(), e))?;
    let read = std::fs::read_dir(format!("/proc/self/fd/{}", opened.as_raw_fd()))
        .map_err(|e| host(what(), e))?;
    let mut all = Vec::new();
    for entry in read {
        let entry = entry.map_err(|e| host(what(), e))?;
        let name = entry.file_name().as_bytes().to_vec();
        let by_dir = entry.file_type().ok();
        let kind = match by_dir {
            Some(t) if t.is_dir() => EntryKind::Dir,
            Some(t) if t.is_file() => EntryKind::File,
            Some(t) if t.is_symlink() => EntryKind::Link,
            Some(_) => EntryKind::Other,
            None => meta_at(found.fd.as_fd(), &name).map_or(EntryKind::Other, |m| kind(&m)),
        };
        let leads_to = (kind == EntryKind::Link)
            .then(|| leads_to(scope, dir, &name))
            .flatten();
        all.push(Named {
            name,
            kind,
            leads_to,
        });
    }
    Ok(all)
}

/// The entry for `named`, from `statx` of it in the directory `found`; `None` for a name gone since it was read
/// and for a whiteout.
fn entry(found: &Found, named: Named) -> Option<DirEntry> {
    let meta = meta_at(found.fd.as_fd(), &named.name).ok()?;
    if meta.is_whiteout() {
        return None;
    }
    let link = (meta.kind() == FileType::Symlink)
        .then(|| {
            let fd = rustix::fs::openat(
                found.fd.as_fd(),
                named.name.as_slice(),
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?;
            super::scope::link_of(fd.as_fd())
        })
        .flatten()
        .map(|target| String::from_utf8_lossy(&target).into_owned());
    Some(DirEntry {
        name: String::from_utf8_lossy(&named.name).into_owned(),
        kind: kind(&meta),
        size: meta.size,
        mode: meta.mode,
        mtime_secs: meta.mtime.0,
        link,
        leads_to: named.leads_to.filter(|_| meta.kind() == FileType::Symlink),
    })
}

impl Archive {
    /// `list-dir`.
    pub(crate) fn list(&self, target: Target<'_>, ask: &ListDir) -> Result<Answer, Fault> {
        let asked = Asked::new(&ask.path)?;
        let scope = self.scope(target)?;
        let found = scope.find(&asked.path, true)?;
        let dir = shown(&scope, &asked.directory());
        if !found.meta.is_dir() {
            let message = format!("{dir} is not a directory");
            return Err(Fault::new(ErrorCode::Invalid, message));
        }
        if found.covered {
            return Ok(Answer::Files(DirListing {
                path: dir,
                entries: Vec::new(),
                total: 0,
            }));
        }
        let mut all = names(&scope, &found, &dir)?;
        let total = u32::try_from(all.len()).unwrap_or(u32::MAX);
        all.sort_by(|a, b| b.opens().cmp(&a.opens()).then_with(|| a.name.cmp(&b.name)));
        let most = ask.most.unwrap_or(LIST_MOST).min(LIST_MOST);
        all.truncate(usize::try_from(most).unwrap_or(usize::MAX));
        let entries = all
            .into_iter()
            .filter_map(|named| entry(&found, named))
            .collect();
        Ok(Answer::Files(DirListing {
            path: dir,
            entries,
            total,
        }))
    }

    /// `read-file`.
    pub(crate) fn read(&self, target: Target<'_>, ask: &ReadFile) -> Result<Answer, Fault> {
        let asked = Asked::new(&ask.path)?;
        let scope = self.scope(target)?;
        let found = scope.find(&asked.path, true)?;
        let path = shown(&scope, asked.path.as_bytes());
        if found.covered || found.meta.kind() != FileType::RegularFile {
            let message = format!("{path} is not a regular file");
            return Err(Fault::new(ErrorCode::Invalid, message));
        }
        let what = || format!("reading {path}");
        let file =
            std::fs::File::from(reopen(&found.fd, OFlags::empty()).map_err(|e| host(what(), e))?);
        let meta = meta_at(file.as_fd(), b"").map_err(|e| host(what(), e))?;
        let length = ask.length.min(READ_MOST);
        let mut bytes = vec![0u8; usize::try_from(length).unwrap_or(0)];
        let mut filled = 0;
        while let Some(rest) = bytes.get_mut(filled..).filter(|rest| !rest.is_empty()) {
            let at = ask.offset.saturating_add(filled as u64);
            match file.read_at(rest, at) {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(host(what(), e)),
            }
        }
        bytes.truncate(filled);
        Ok(Answer::Chunk(FileChunk {
            path,
            size: meta.size,
            mtime_secs: meta.mtime.0,
            mtime_nanos: meta.mtime.1,
            offset: ask.offset,
            bytes,
        }))
    }
}
