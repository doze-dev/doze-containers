//! How big the file system is: blocks, block groups, inodes per group, the journal's default size.
//!
//! This follows `ext2fs_initialize` and `mke2fs`'s own arithmetic step by step (e2fsprogs 1.47.0), because the aim is
//! the image `mke2fs` would make, not merely a valid one.

use crate::Error;
use crate::options::{BLOCK_SIZE, Options};

pub(crate) const BLOCKS_PER_GROUP: u64 = 32768;
pub(crate) const INODE_SIZE: u64 = 256;
pub(crate) const INODES_PER_BLOCK: u64 = BLOCK_SIZE / INODE_SIZE;
pub(crate) const DESC_SIZE: u64 = 64;
pub(crate) const DESCS_PER_BLOCK: u64 = BLOCK_SIZE / DESC_SIZE;
/// Block groups per flex group, and its base-2 logarithm as the superblock holds it.
pub(crate) const FLEX: u64 = 16;
pub(crate) const LOG_FLEX: u32 = 4;
/// The first inode that is not reserved; `lost+found` gets it.
pub(crate) const FIRST_INO: u32 = 11;
/// A last group must hold its own tables and this many blocks more, or it is left out.
const LAST_GROUP_SPARE: u64 = 50;

/// The numbers everything else is laid out from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Geometry {
    /// Blocks in the file system. Less than the image when a short last group was left out.
    pub blocks: u64,
    pub groups: u64,
    /// Blocks of group descriptors, in group 0 and in each backup.
    pub desc_blocks: u64,
    pub inodes_per_group: u32,
    /// Blocks of one group's inode table.
    pub inode_table_blocks: u64,
    pub reserved_blocks: u64,
    pub journal_blocks: u64,
}

impl Geometry {
    pub(crate) fn new(options: &Options) -> Result<Self, Error> {
        let asked = options.size_bytes / BLOCK_SIZE;
        let wanted_inodes = (asked * BLOCK_SIZE / u64::from(options.bytes_per_inode))
            .min(u64::from(u32::MAX))
            .max(u64::from(FIRST_INO) + 1);
        let percent = f64::from(options.reserved_percent);
        // mke2fs works the reserve out in floating point, and so do we: the same operations in the same order.
        let asked_reserved = (percent * asked as f64 / 100.0) as u64;
        let (mut blocks, mut reserved_blocks) = (asked, asked_reserved);
        loop {
            let groups = blocks.div_ceil(BLOCKS_PER_GROUP);
            let desc_blocks = groups.div_ceil(DESCS_PER_BLOCK);
            let inodes_per_group = inodes_per_group(wanted_inodes, groups);
            let inode_table_blocks = u64::from(inodes_per_group) / INODES_PER_BLOCK;
            let mut last_overhead = 2 + inode_table_blocks;
            if has_super(groups - 1) {
                last_overhead += 1 + desc_blocks;
            }
            let rem = blocks % BLOCKS_PER_GROUP;
            if rem != 0 && rem < last_overhead + LAST_GROUP_SPARE && groups > 1 {
                blocks -= rem;
                let ratio = 100.0 * asked_reserved as f64 / asked as f64;
                reserved_blocks = (ratio * blocks as f64 / 100.0) as u64;
                continue;
            }
            let journal_blocks = match options.journal_blocks {
                Some(j) => u64::from(j),
                None => default_journal_blocks(blocks),
            };
            return Ok(Self {
                blocks,
                groups,
                desc_blocks,
                inodes_per_group,
                inode_table_blocks,
                reserved_blocks,
                journal_blocks,
            });
        }
    }

    pub(crate) fn inodes(&self) -> u64 {
        u64::from(self.inodes_per_group) * self.groups
    }

    pub(crate) fn group_first(&self, group: u64) -> u64 {
        group * BLOCKS_PER_GROUP
    }

    /// The block after the group's last.
    pub(crate) fn group_end(&self, group: u64) -> u64 {
        ((group + 1) * BLOCKS_PER_GROUP).min(self.blocks)
    }

    /// The blocks a group gives to a copy of the superblock and the group descriptors.
    pub(crate) fn super_blocks(&self, group: u64) -> u64 {
        if has_super(group) {
            (1 + self.desc_blocks).min(self.group_end(group) - self.group_first(group))
        } else {
            0
        }
    }

    /// The groups that hold a copy of the superblock and the group descriptors, group 0 first.
    pub(crate) fn super_groups(&self) -> impl Iterator<Item = u64> + '_ {
        (0..self.groups).filter(|g| has_super(*g))
    }
}

/// Inodes per group for `wanted` inodes over `groups` groups: rounded up to fill whole blocks of the inode table,
/// at most one bitmap block's worth, and few enough that the total fits 32 bits.
///
/// Where `mke2fs` would shrink its block groups to fit more inodes than one bitmap block counts (it can happen at
/// 4096 bytes per inode when a short last group was left out), this takes the most a group can hold instead.
fn inodes_per_group(wanted: u64, groups: u64) -> u32 {
    let mut per_group = wanted.div_ceil(groups).min(BLOCK_SIZE * 8);
    loop {
        let table_blocks = (per_group * INODE_SIZE).div_ceil(BLOCK_SIZE);
        let rounded = (table_blocks * INODES_PER_BLOCK).max(8) & !7;
        match u32::try_from(rounded * groups) {
            Ok(_) => return rounded as u32,
            Err(_) => per_group -= 1,
        }
    }
}

/// `sparse_super`: groups 0 and 1 and the powers of 3, 5 and 7 hold a copy of the superblock.
pub(crate) fn has_super(group: u64) -> bool {
    let power_of = |base: u64| {
        let mut n = base;
        while n < group {
            n *= base;
        }
        n == group
    };
    group <= 1 || power_of(3) || power_of(5) || power_of(7)
}

/// `ext2fs_default_journal_size` for 4096-byte blocks.
fn default_journal_blocks(blocks: u64) -> u64 {
    const TABLE: [(u64, u64); 7] = [
        (32768, 1024),
        (256 * 1024, 4096),
        (512 * 1024, 8192),
        (4096 * 1024, 16384),
        (8192 * 1024, 32768),
        (16384 * 1024, 65536),
        (32768 * 1024, 131_072),
    ];
    TABLE
        .iter()
        .find(|(below, _)| blocks < *below)
        .map_or(262_144, |(_, journal)| *journal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geo(size: u64) -> Geometry {
        Geometry::new(&Options::new(size, [0; 16], 0)).unwrap()
    }

    #[test]
    fn backup_groups() {
        let with: Vec<u64> = (0..400).filter(|g| has_super(*g)).collect();
        assert_eq!(with, [0, 1, 3, 5, 7, 9, 25, 27, 49, 81, 125, 243, 343]);
    }

    #[test]
    fn journal_sizes() {
        let sizes = [
            16384, 32768, 262_144, 524_288, 4_194_304, 8_388_608, 16_777_216, 33_554_432,
        ]
        .map(default_journal_blocks);
        assert_eq!(
            sizes,
            [1024, 4096, 8192, 16384, 32768, 65536, 131_072, 262_144]
        );
    }

    #[test]
    fn whole_groups() {
        let g = geo(64 << 30);
        assert_eq!((g.blocks, g.groups, g.desc_blocks), (16_777_216, 512, 8));
        assert_eq!((g.inodes_per_group, g.inode_table_blocks), (16384, 1024));
        assert_eq!(g.journal_blocks, 131_072);
        let g = geo(64 << 20);
        assert_eq!((g.blocks, g.groups, g.inodes_per_group), (16384, 1, 8192));
    }

    #[test]
    fn a_short_last_group_is_left_out() {
        // 1 GiB and 100 blocks: the ninth group could not hold its 1024-block inode table.
        let g = geo((1 << 30) + 100 * 4096);
        assert_eq!((g.blocks, g.groups), (262_144, 8));
        // ...but the inodes were counted for the size asked for, so each group has a block more of them.
        assert_eq!(g.inodes_per_group, 16400);
        // With room for its two bitmaps, its 914-block inode table and 50 blocks more, it stays; one block less
        // and it does not. (mke2fs agrees on both: they are in the oracle's table.)
        let g = geo((1 << 30) + 966 * 4096);
        assert_eq!(
            (g.blocks, g.groups, g.inode_table_blocks),
            (262_144 + 966, 9, 914)
        );
        let g = geo((1 << 30) + 965 * 4096);
        assert_eq!((g.blocks, g.groups), (262_144, 8));
    }

    #[test]
    fn the_inode_count_fits_32_bits() {
        let mut o = Options::new(16 << 40, [0; 16], 0);
        o.bytes_per_inode = 4096;
        let g = Geometry::new(&o).unwrap();
        assert_eq!(g.groups, 131_072);
        assert_eq!(g.inodes_per_group, 32752);
        assert!(g.inodes() <= u64::from(u32::MAX));
    }

    #[test]
    fn the_reserve() {
        let mut o = Options::new(1 << 30, [0; 16], 0);
        o.reserved_percent = 5;
        assert_eq!(Geometry::new(&o).unwrap().reserved_blocks, 13107);
    }
}
