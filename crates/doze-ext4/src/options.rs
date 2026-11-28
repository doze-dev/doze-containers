//! What the caller chooses, and what is refused.

use crate::Error;
use crate::crc;

/// The size of a block, in bytes. Fixed.
pub const BLOCK_SIZE: u64 = 4096;
/// The smallest image [`format()`](crate::format()) accepts, in bytes: 64 MiB.
pub const MIN_SIZE: u64 = 64 << 20;
/// The largest image [`format()`](crate::format()) accepts, in bytes: 16 TiB, which is 2^32 blocks.
pub const MAX_SIZE: u64 = 16 << 40;
/// The default number of bytes of disk per inode. See [`Options::bytes_per_inode`].
pub const DEFAULT_BYTES_PER_INODE: u32 = 8192;
/// The fewest bytes of disk per inode accepted: one inode per block.
pub const MIN_BYTES_PER_INODE: u32 = 4096;
/// The most bytes of disk per inode accepted: 4 MiB, which still gives a 64 MiB image 16 inodes.
pub const MAX_BYTES_PER_INODE: u32 = 4 << 20;
/// The smallest journal, in blocks (4 MiB): what the kernel's journal layer accepts.
pub const MIN_JOURNAL_BLOCKS: u32 = 1024;
/// The largest journal, in blocks (4 GiB). It must also be at most a quarter of the file system.
pub const MAX_JOURNAL_BLOCKS: u32 = 1 << 20;
/// The largest reserved-blocks percentage accepted.
pub const MAX_RESERVED_PERCENT: u8 = 50;
/// The latest creation time accepted, in seconds since the Unix epoch: the last second an ext4 inode can hold
/// (the year 2446).
pub const MAX_CREATED: u64 = (1 << 34) - (1 << 31) - 1;

/// How to format an image. Every field is public; [`Options::new`] fills in the defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// The size of the image in bytes, rounded down to a whole number of 4096-byte blocks. Between [`MIN_SIZE`]
    /// and [`MAX_SIZE`].
    pub size_bytes: u64,
    /// The volume label: at most 16 bytes, none of them zero.
    pub label: Vec<u8>,
    /// The file system's UUID. This crate has no randomness: the caller makes it.
    pub uuid: [u8; 16],
    /// When the file system was made, in seconds since the Unix epoch. This crate has no clock. At most
    /// [`MAX_CREATED`]. Give the real time: it is also the superblock's last-write time, and the guest agent, whose
    /// clock starts at 1970, raises its clock to that before mounting. With 0 here a deleted inode can be stamped
    /// "deleted at 0", which `e2fsck` reads as damage.
    pub created: u64,
    /// The percentage of blocks kept back from ordinary writers. 1 by default: the guest agent mounts the disk with
    /// `resuid`/`resgid` set to an id nobody has, so the reserve is room for the agent itself (which has
    /// `CAP_SYS_RESOURCE`) to keep working when a container has filled the disk. 0 is accepted; at most 50.
    pub reserved_percent: u8,
    /// Bytes of disk per inode. The default is 8192, twice as many inodes as `mke2fs` gives: container layers and
    /// `node_modules` trees are mostly files of a few kilobytes, and Docker hosts formatted at 16384 do run out of
    /// inodes with space to spare. An inode table that is never used costs nothing real in a sparse image, only
    /// 1/32 of the apparent size.
    pub bytes_per_inode: u32,
    /// The journal's size in blocks, or `None` for the size `mke2fs` picks from the size of the file system (512
    /// MiB for 64 GiB). The journal is not written at format, but the kernel fills it in use, so a smaller one
    /// (`Some(16384)`, 64 MiB, is what the guest agent's tests use) keeps the image smaller on the host.
    pub journal_blocks: Option<u32>,
    /// The owner of the root directory.
    pub root_uid: u32,
    /// The group of the root directory.
    pub root_gid: u32,
    /// The permission bits of the root directory (at most `0o7777`). 0755 by default.
    pub root_mode: u16,
}

impl Options {
    /// The defaults for an image of `size_bytes` with the given UUID and creation time: no label, 1% of the blocks
    /// reserved, 8192 bytes per inode, the journal `mke2fs` would make, a root directory owned by root with mode 0755.
    #[must_use]
    pub fn new(size_bytes: u64, uuid: [u8; 16], created: u64) -> Self {
        Self {
            size_bytes,
            label: Vec::new(),
            uuid,
            created,
            reserved_percent: 1,
            bytes_per_inode: DEFAULT_BYTES_PER_INODE,
            journal_blocks: None,
            root_uid: 0,
            root_gid: 0,
            root_mode: 0o755,
        }
    }

    /// The seed of the directory hash that [`format()`](crate::format()) writes for these options. It is derived from
    /// the UUID alone, so that the same options always give the same image; `mke2fs` takes a random one.
    #[must_use]
    pub fn hash_seed(&self) -> [u8; 16] {
        hash_seed(&self.uuid)
    }

    /// Refuses what is out of range.
    pub(crate) fn check(&self) -> Result<(), Error> {
        let refuse = |what: &str| Err(Error::Options(what.to_owned()));
        if !(MIN_SIZE..=MAX_SIZE).contains(&self.size_bytes) {
            return refuse("the size must be between 64 MiB and 16 TiB");
        }
        if self.label.len() > 16 || self.label.contains(&0) {
            return refuse("the label must be at most 16 bytes, none of them zero");
        }
        if self.created > MAX_CREATED {
            return refuse("the creation time is after the year 2446");
        }
        if self.reserved_percent > MAX_RESERVED_PERCENT {
            return refuse("at most 50% of the blocks can be reserved");
        }
        if !(MIN_BYTES_PER_INODE..=MAX_BYTES_PER_INODE).contains(&self.bytes_per_inode) {
            return refuse("bytes per inode must be between 4096 and 4 MiB");
        }
        if self.root_mode > 0o7777 {
            return refuse("the root directory's mode has bits that are not permissions");
        }
        let blocks = self.size_bytes / BLOCK_SIZE;
        match self.journal_blocks {
            Some(j) if !(MIN_JOURNAL_BLOCKS..=MAX_JOURNAL_BLOCKS).contains(&j) => {
                refuse("the journal must be between 1024 and 1048576 blocks")
            }
            Some(j) if u64::from(j) > blocks / 4 => {
                refuse("the journal must be at most a quarter of the file system")
            }
            _ => Ok(()),
        }
    }
}

/// Sixteen bytes from the UUID: four checksums of it, each under its own seed. Not a secret and not meant as one:
/// the seed only spreads names over a directory's hash tree.
fn hash_seed(uuid: &[u8; 16]) -> [u8; 16] {
    let word = |salt: u8| crc::raw(crc::raw(!0, &[salt]), uuid).to_le_bytes();
    let [a, b, c, d] = *b"doze";
    let mut seed = [0u8; 16];
    for (to, from) in seed
        .iter_mut()
        .zip([word(a), word(b), word(c), word(d)].as_flattened())
    {
        *to = *from;
    }
    seed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_seed_follows_the_uuid() {
        let a = Options::new(MIN_SIZE, [1; 16], 0);
        let b = Options::new(MIN_SIZE << 4, [1; 16], 99);
        let c = Options::new(MIN_SIZE, [2; 16], 0);
        assert_eq!(a.hash_seed(), b.hash_seed());
        assert_ne!(a.hash_seed(), c.hash_seed());
        let seed = a.hash_seed();
        assert_ne!(seed[..4], seed[4..8], "the four words differ");
    }

    #[test]
    fn the_defaults() {
        let o = Options::new(MIN_SIZE, [0; 16], 1);
        assert_eq!(
            (o.reserved_percent, o.bytes_per_inode, o.journal_blocks),
            (1, 8192, None)
        );
        assert_eq!((o.root_uid, o.root_gid, o.root_mode), (0, 0, 0o755));
        assert!(o.label.is_empty());
    }

    #[test]
    fn out_of_range_is_refused() {
        let ok = Options::new(MIN_SIZE, [0; 16], 0);
        assert!(ok.check().is_ok());
        let bad: [fn(&mut Options); 10] = [
            |o| o.size_bytes = MIN_SIZE - 1,
            |o| o.size_bytes = MAX_SIZE + 1,
            |o| o.label = vec![b'x'; 17],
            |o| o.label = vec![b'a', 0, b'b'],
            |o| o.created = MAX_CREATED + 1,
            |o| o.reserved_percent = 51,
            |o| o.bytes_per_inode = 4095,
            |o| o.bytes_per_inode = (4 << 20) + 1,
            |o| o.root_mode = 0o10000,
            |o| o.journal_blocks = Some(1023),
        ];
        for change in bad {
            let mut o = ok.clone();
            change(&mut o);
            assert!(matches!(o.check(), Err(Error::Options(_))), "{o:?}");
        }
        let mut big_journal = ok.clone();
        big_journal.journal_blocks = Some(4097); // a quarter of 16384 blocks is 4096
        assert!(big_journal.check().is_err());
        big_journal.journal_blocks = Some(4096);
        assert!(big_journal.check().is_ok());
    }
}
