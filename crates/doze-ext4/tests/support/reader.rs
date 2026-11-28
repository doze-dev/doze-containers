//! A strict reader of the ext4 images this crate writes: the superblock and its copies, the group descriptors, the
//! bitmaps and the counts, checked against which blocks are really in use. `files` reads the inodes, the two
//! directories and the journal, and says which blocks they hold.
//!
//! Written from the on-disk format (the kernel's `Documentation/filesystems/ext4`), not from the writer: its own
//! offsets, its own group arithmetic, its own checksum.

use doze_ext4::Options;

use super::superblock::{self, Super};
use super::{SparseDisk, crc32c, files, halves, le16, le32};

pub const BLOCKS_PER_GROUP: u64 = 32768;
const DESC: usize = 64;
const INODE_UNINIT: u16 = 1;
const BLOCK_UNINIT: u16 = 2;
const INODE_ZEROED: u16 = 4;
#[derive(Debug, Clone)]
pub struct Group {
    pub block_bitmap: u64,
    pub inode_bitmap: u64,
    pub inode_table: u64,
    pub free_blocks: u64,
    pub free_inodes: u64,
    pub used_dirs: u64,
    pub flags: u16,
    pub block_bitmap_csum: u32,
    pub inode_bitmap_csum: u32,
    pub itable_unused: u64,
}

/// What a checked image is.
#[derive(Debug)]
pub struct Checked {
    pub sb: Super,
    pub groups: Vec<Group>,
    /// Every block in use, as sorted ranges `[start, end)` that do not overlap.
    pub used: Vec<(u64, u64)>,
    pub journal_blocks: u64,
    /// How many extents the journal has, and whether they needed a block of their own.
    pub journal_extents: usize,
    pub journal_leaf: bool,
}

pub fn has_super(group: u64) -> bool {
    group <= 1
        || [3u64, 5, 7].iter().any(|base| {
            let mut n = *base;
            while n < group {
                n *= base;
            }
            n == group
        })
}

fn read_group(desc: &[u8]) -> Group {
    let split =
        |low: usize, high: usize| u64::from(le16(desc, low)) | u64::from(le16(desc, high)) << 16;
    Group {
        block_bitmap: halves(desc, 0x00, 0x20),
        inode_bitmap: halves(desc, 0x04, 0x24),
        inode_table: halves(desc, 0x08, 0x28),
        free_blocks: split(0x0C, 0x2C),
        free_inodes: split(0x0E, 0x2E),
        used_dirs: split(0x10, 0x30),
        flags: le16(desc, 0x12),
        block_bitmap_csum: split(0x18, 0x38) as u32,
        inode_bitmap_csum: split(0x1A, 0x3A) as u32,
        itable_unused: split(0x1C, 0x32),
    }
}

/// The descriptors of group 0, each with its checksum checked; and every copy of them and of the superblock.
fn read_groups(sb: &Super, disk: &SparseDisk, used: &mut Vec<(u64, u64)>) -> Vec<Group> {
    let table: Vec<u8> = (1..=sb.desc_blocks).flat_map(|n| disk.block(n)).collect();
    let mut groups = Vec::new();
    for g in 0..sb.groups as usize {
        let desc = &table[g * DESC..(g + 1) * DESC];
        let mut zeroed = desc.to_vec();
        zeroed[0x1E..0x20].fill(0);
        let csum = crc32c(crc32c(sb.csum_seed, &(g as u32).to_le_bytes()), &zeroed);
        assert_eq!(
            le16(desc, 0x1E),
            csum as u16,
            "descriptor checksum of group {g}"
        );
        assert!(
            desc[0x14..0x18]
                .iter()
                .chain(&desc[0x34..0x38])
                .all(|b| *b == 0),
            "no snapshot exclusion bitmap"
        );
        groups.push(read_group(desc));
    }
    assert!(
        table[sb.groups as usize * DESC..].iter().all(|b| *b == 0),
        "nothing after the last descriptor"
    );
    for g in (0..sb.groups).filter(|g| has_super(*g)) {
        let first = g * BLOCKS_PER_GROUP;
        used.push((first, first + 1 + sb.desc_blocks));
        if g == 0 {
            continue;
        }
        let copy = superblock::read(&disk.block(first), 0);
        assert_eq!(
            le32(&copy.raw, 0x3FC),
            crc32c(!0, &copy.raw[..0x3FC]),
            "checksum of the copy in group {g}"
        );
        assert_eq!(
            u64::from(le16(&copy.raw, 0x5A)),
            g.min(65535),
            "the copy knows its group"
        );
        assert_eq!(le16(&copy.raw, 0x3A), 0, "a copy is not marked clean");
        let mut same = copy.raw.clone();
        same[0x3A..0x3C].copy_from_slice(&sb.raw[0x3A..0x3C]);
        same[0x5A..0x5C].fill(0);
        same[0x3FC..].copy_from_slice(&sb.raw[0x3FC..]);
        assert_eq!(same, sb.raw, "the copy in group {g} is the superblock");
        assert!(disk.block(first)[1024..].iter().all(|b| *b == 0));
        let copy: Vec<u8> = (1..=sb.desc_blocks)
            .flat_map(|n| disk.block(first + n))
            .collect();
        assert!(
            copy == table,
            "the descriptors in group {g} are the descriptors"
        );
    }
    groups
}

/// How many blocks of `[first, end)` the sorted ranges cover.
fn used_in(used: &[(u64, u64)], first: u64, end: u64) -> u64 {
    let from = used.partition_point(|(_, e)| *e <= first);
    used[from..]
        .iter()
        .take_while(|(s, _)| *s < end)
        .map(|(s, e)| (*e).min(end) - (*s).max(first))
        .sum()
}

fn bit(bitmap: &[u8], n: u64) -> bool {
    bitmap[(n / 8) as usize] >> (n % 8) & 1 == 1
}

/// One group's free count and block bitmap against the blocks in use.
fn check_blocks(sb: &Super, g: u64, group: &Group, used: &[(u64, u64)], disk: &SparseDisk) {
    let first = g * BLOCKS_PER_GROUP;
    let end = (first + BLOCKS_PER_GROUP).min(sb.blocks);
    let in_use = used_in(used, first, end);
    assert_eq!(
        group.free_blocks,
        end - first - in_use,
        "free blocks of group {g}"
    );
    if group.flags & BLOCK_UNINIT != 0 {
        // The kernel makes this bitmap up: the superblock copy, and nothing else may be in use.
        let copy = if has_super(g) { 1 + sb.desc_blocks } else { 0 };
        assert_eq!(
            in_use, copy,
            "group {g} has no bitmap on disk but holds something"
        );
        assert_ne!(
            g,
            sb.groups - 1,
            "the last group has a bitmap: it may need padding"
        );
        assert_eq!(group.block_bitmap_csum, 0);
        assert!(
            disk.is_hole(group.block_bitmap, 1),
            "the bitmap of group {g} is not written"
        );
        return;
    }
    let bitmap = disk.block(group.block_bitmap);
    let csum = crc32c(sb.csum_seed, &bitmap);
    assert_eq!(
        group.block_bitmap_csum, csum,
        "block bitmap checksum of group {g}"
    );
    let set: u64 = bitmap.iter().map(|byte| u64::from(byte.count_ones())).sum();
    let padding = first + BLOCKS_PER_GROUP - end;
    assert_eq!(set, in_use + padding, "bits set in the bitmap of group {g}");
    for (s, e) in used.iter().filter(|(s, e)| *e > first && *s < end) {
        let mut range = (*s).max(first) - first..(*e).min(end) - first;
        assert!(
            range.all(|n| bit(&bitmap, n)),
            "group {g}: blocks {s} to {e} are in use"
        );
    }
    assert!(
        (end - first..BLOCKS_PER_GROUP).all(|n| bit(&bitmap, n)),
        "padding past the end"
    );
}

/// One group's inode counts and inode bitmap: eleven inodes in use in group 0, none anywhere else, and every
/// inode table but the start of the first never written.
fn check_inodes(sb: &Super, g: u64, group: &Group, disk: &SparseDisk) {
    let ipg = sb.inodes_per_group;
    let counts = (group.free_inodes, group.itable_unused, group.used_dirs);
    assert_ne!(
        group.flags & INODE_ZEROED,
        0,
        "group {g}: the inode table is zeros"
    );
    assert_eq!(group.flags & !7, 0, "no other flag");
    if group.flags & INODE_UNINIT != 0 {
        assert_ne!(g, 0);
        assert_eq!(counts, (ipg, ipg, 0), "group {g}");
        assert_eq!(group.inode_bitmap_csum, 0);
        assert!(disk.is_hole(group.inode_bitmap, 1));
        assert!(
            disk.is_hole(group.inode_table, ipg / 16),
            "the inode table of group {g}"
        );
        return;
    }
    assert_eq!(g, 0, "only group 0 has inodes in use");
    assert_eq!(counts, (ipg - 11, ipg - 11, 2));
    let bitmap = disk.block(group.inode_bitmap);
    let csum = crc32c(sb.csum_seed, &bitmap[..(ipg / 8) as usize]);
    assert_eq!(group.inode_bitmap_csum, csum, "inode bitmap checksum");
    let free = 11..ipg;
    assert!(
        (0..32768).all(|n| bit(&bitmap, n) != free.contains(&n)),
        "inodes 1 to 11, and padding"
    );
    assert!(
        disk.is_hole(group.inode_table + 1, ipg / 16 - 1),
        "the rest of the first inode table"
    );
}

/// Reads the whole image and checks everything; panics with what is wrong.
pub fn check(disk: &SparseDisk, o: &Options) -> Checked {
    let sb = superblock::read(&disk.block(0), 1024);
    superblock::check(&sb, o, disk.len());
    assert!(
        disk.block(0)[..1024].iter().all(|b| *b == 0),
        "the boot sector is empty"
    );
    let mut used = Vec::new();
    let groups = read_groups(&sb, disk, &mut used);
    for group in &groups {
        used.push((group.block_bitmap, group.block_bitmap + 1));
        used.push((group.inode_bitmap, group.inode_bitmap + 1));
        used.push((
            group.inode_table,
            group.inode_table + sb.inodes_per_group / 16,
        ));
    }
    let tables: u64 = used.iter().map(|(s, e)| e - s).sum();
    let journal = files::check(disk, &sb, &groups[0], o, &mut used);
    used.sort_unstable();
    for pair in used.windows(2) {
        assert!(pair[0].1 <= pair[1].0, "blocks used twice: {pair:?}");
    }
    assert!(
        used.iter().all(|(s, e)| s < e && *e <= sb.blocks),
        "a block outside the file system"
    );
    for (g, group) in groups.iter().enumerate() {
        check_blocks(&sb, g as u64, group, &used, disk);
        check_inodes(&sb, g as u64, group, disk);
    }
    let in_use: u64 = used.iter().map(|(s, e)| e - s).sum();
    assert_eq!(sb.free_blocks, sb.blocks - in_use, "free blocks");
    assert_eq!(
        groups.iter().map(|g| g.free_blocks).sum::<u64>(),
        sb.free_blocks
    );
    assert_eq!(
        groups.iter().map(|g| g.free_inodes).sum::<u64>(),
        sb.free_inodes
    );
    assert_eq!(
        u64::from(le32(&sb.raw, 0x248)),
        tables + journal.blocks,
        "overhead: tables and journal"
    );
    assert!(
        sb.free_blocks > sb.reserved_blocks,
        "something is left for files"
    );
    // Nothing is written that is not accounted for, and nothing written is all zeros.
    for n in disk.stored() {
        assert!(
            used_in(&used, n, n + 1) == 1,
            "block {n} is written but belongs to nothing"
        );
        assert!(
            disk.block(n).iter().any(|b| *b != 0),
            "block {n} was written as zeros"
        );
    }
    Checked {
        sb,
        groups,
        used,
        journal_blocks: journal.blocks,
        journal_extents: journal.extents,
        journal_leaf: journal.leaf,
    }
}
