//! Formats an empty ext4 file system into a disk image: the data disk of Doze Containers' VM, which holds the
//! containers' writable layers and the named volumes.
//!
//! It only formats. It never reads, repairs or resizes a file system, and it has no randomness and no clock: the
//! caller gives the UUID and the creation time, and the same [`Options`] always give the same bytes. Those bytes are
//! the ones `mke2fs` 1.47.0 writes for the same options (`NOTES.md` has the command and the two fields that differ).
//! The image is sparse: only blocks that are not all zeros are written, a few hundred KiB for tens of GiB.
//!
//! One profile, not a general `mkfs`: 4096-byte blocks, 256-byte inodes, `has_journal`, `ext_attr`, `dir_index`,
//! `filetype`, `extent`, `64bit`, `flex_bg` (16 groups), `sparse_super`, `large_file`, `huge_file`, `dir_nlink`,
//! `extra_isize`, `metadata_csum`. No `resize_inode`: there are no reserved descriptor blocks.

mod alloc;
mod crc;
mod geometry;
mod inode;
mod layout;
mod ondisk;
mod options;
mod write;

use doze_fs::fs::FsFile;

pub use options::{
    BLOCK_SIZE, DEFAULT_BYTES_PER_INODE, MAX_BYTES_PER_INODE, MAX_CREATED, MAX_JOURNAL_BLOCKS,
    MAX_RESERVED_PERCENT, MAX_SIZE, MIN_BYTES_PER_INODE, MIN_JOURNAL_BLOCKS, MIN_SIZE, Options,
};

/// Why an image was not formatted.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An option is out of range; the text says which.
    #[error("cannot format: {0}")]
    Options(String),
    /// The tables, the directories and the journal do not fit in the file system the options describe.
    #[error("cannot format: the file system is too small for its inode tables and journal")]
    NoRoom,
    /// The disk refused. The image is unfinished and must not be used.
    #[error("cannot format: {0}")]
    Io(#[from] std::io::Error),
}

/// What [`format()`] made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// The length of the image file: the size asked for, rounded down to whole blocks.
    pub image_bytes: u64,
    /// Blocks in the file system. Fewer than the image holds when a last block group too short for its own tables
    /// was left out, as `mke2fs` leaves it out.
    pub blocks: u64,
    /// Block groups.
    pub block_groups: u64,
    /// Inodes.
    pub inodes: u64,
    /// Blocks free for files.
    pub free_blocks: u64,
    /// Inodes free for files.
    pub free_inodes: u64,
    /// The journal's size in blocks.
    pub journal_blocks: u64,
    /// Bytes actually written to the image; the rest of it is holes.
    pub bytes_written: u64,
    /// The directory hash seed in the superblock (see [`Options::hash_seed`]).
    pub hash_seed: [u8; 16],
}

/// Makes `image` an empty ext4 file system: empties the file, sets its length, writes the blocks that are not zeros,
/// the superblock last, and flushes.
///
/// The image must be a file whose new length reads as zeros (any regular file): the inode tables and the journal are
/// not written, and the file system says they are zeros. A raw device that keeps its old contents is not that.
///
/// # Errors
/// [`Error::Options`] for an option out of range, before the file is touched; [`Error::NoRoom`] if the journal and
/// the inode tables asked for leave no room, also before the file is touched; [`Error::Io`] if the disk refuses,
/// after which the image is unfinished and must not be used.
pub fn format(image: &impl FsFile, options: &Options) -> Result<Summary, Error> {
    options.check()?;
    let geometry = geometry::Geometry::new(options)?;
    let layout = layout::Layout::new(geometry)?;
    write::write(image, options, &layout)
}
