//! Tar archives, as bytes: a writer and a streaming reader with no I/O in them.
//!
//! This is what a container's files travel as (`docker cp`, `docker export`). The format written is POSIX
//! ustar, with a PAX extended header before an entry only when ustar cannot say it: a path that does not fit
//! the name and prefix fields, a link target over 100 bytes, a size of 8 GiB or more, an owner id over
//! 2,097,151, a time ustar's field cannot hold or with nanoseconds, and extended attributes
//! (`SCHILY.xattr.NAME`, as GNU tar, bsdtar and Docker write them). The reader takes that, old v7 headers, GNU
//! long names and long links (`L`, `K`), GNU base-256 numbers, and PAX headers from any writer; a global PAX
//! header is skipped. Sparse entries are refused by name: nothing here writes them.
//!
//! What an [`Entry`] keeps: the path, the kind (file, directory, symbolic link, hard link, character or block
//! device, FIFO), the permission bits with set-user-id, set-group-id and sticky, the numeric owner and group,
//! the size, the modification time, a link's target, a device's numbers, and extended attributes. User and
//! group names are neither written nor read: inside a container only the numbers mean anything.
//!
//! No crate is used for this: the two that exist (`tar`, and `async-tar`) read and write through `std::io`
//! on file paths, follow or make symbolic links themselves, and would have to be kept from doing exactly the
//! things the agent must decide entry by entry (where a name may lead, what replaces what). The format
//! itself is small.

mod read;
mod write;

pub use read::{Event, Reader};
pub use write::{END, header, padding};

/// The size of every block of an archive.
pub const BLOCK: usize = 512;

/// The largest number ustar's 11 octal digits hold (a size, a time).
const OCTAL_11: u64 = 0o77_777_777_777;
/// The largest number ustar's 7 octal digits hold (an owner, a mode, a device number).
const OCTAL_7: u64 = 0o7_777_777;

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    /// A regular file; its content follows the header.
    #[default]
    File,
    /// A directory.
    Dir,
    /// A symbolic link to [`Entry::link`].
    Symlink,
    /// Another name for the file [`Entry::link`], which is a path of an earlier entry.
    Hardlink,
    /// A character device.
    Char,
    /// A block device.
    Block,
    /// A FIFO.
    Fifo,
}

/// One entry of an archive: everything its header says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entry {
    /// The path, as bytes, without a slash at its end (a directory's is added when written).
    pub path: Vec<u8>,
    /// What it is.
    pub kind: Kind,
    /// The permission bits, with set-user-id, set-group-id and sticky: at most `0o7777`.
    pub mode: u32,
    /// The owner, as a number.
    pub uid: u64,
    /// The group, as a number.
    pub gid: u64,
    /// How many bytes of content follow; zero for everything but a file.
    pub size: u64,
    /// The modification time, in seconds since the epoch.
    pub mtime: i64,
    /// The nanoseconds of the modification time.
    pub mtime_nanos: u32,
    /// Where a symbolic link points, or which earlier entry a hard link is another name for.
    pub link: Vec<u8>,
    /// A device's major and minor numbers.
    pub device: (u32, u32),
    /// Extended attributes: name and value.
    pub xattrs: Vec<(Vec<u8>, Vec<u8>)>,
}

/// Why an archive could not be read or an entry could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarError(pub String);

impl std::fmt::Display for TarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TarError {}

fn bad(why: impl Into<String>) -> TarError {
    TarError(why.into())
}

/// The fields of a header block: where each starts and how long it is.
mod at {
    pub(super) const NAME: (usize, usize) = (0, 100);
    pub(super) const MODE: (usize, usize) = (100, 8);
    pub(super) const UID: (usize, usize) = (108, 8);
    pub(super) const GID: (usize, usize) = (116, 8);
    pub(super) const SIZE: (usize, usize) = (124, 12);
    pub(super) const MTIME: (usize, usize) = (136, 12);
    pub(super) const CHECKSUM: (usize, usize) = (148, 8);
    pub(super) const TYPE: (usize, usize) = (156, 1);
    pub(super) const LINK: (usize, usize) = (157, 100);
    pub(super) const MAGIC: (usize, usize) = (257, 8);
    pub(super) const MAJOR: (usize, usize) = (329, 8);
    pub(super) const MINOR: (usize, usize) = (337, 8);
    pub(super) const PREFIX: (usize, usize) = (345, 155);
}

/// The sum a header's checksum field holds: every byte of the block, with the field itself read as spaces.
fn checksum(block: &[u8]) -> u64 {
    let (start, length) = at::CHECKSUM;
    block
        .iter()
        .enumerate()
        .map(|(index, byte)| {
            if (start..start + length).contains(&index) {
                u64::from(b' ')
            } else {
                u64::from(*byte)
            }
        })
        .sum()
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_real;
