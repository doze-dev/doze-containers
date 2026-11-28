//! The reader's view of the superblock: what it says, and whether every field a kernel or `e2fsck` looks at holds
//! what this profile promises.

use doze_ext4::Options;

use super::reader::BLOCKS_PER_GROUP;
use super::{BLOCK, crc32c, halves, le16, le32, le64};

/// What the superblock says.
#[derive(Debug, Clone)]
pub struct Super {
    pub blocks: u64,
    pub inodes: u64,
    pub free_blocks: u64,
    pub free_inodes: u64,
    pub reserved_blocks: u64,
    pub inodes_per_group: u64,
    pub groups: u64,
    pub desc_blocks: u64,
    pub csum_seed: u32,
    pub raw: Vec<u8>,
}

pub fn read(block: &[u8], at: usize) -> Super {
    let raw = block[at..at + 1024].to_vec();
    let blocks = halves(&raw, 0x04, 0x150);
    let groups = blocks.div_ceil(BLOCKS_PER_GROUP);
    Super {
        blocks,
        inodes: u64::from(le32(&raw, 0x00)),
        free_blocks: halves(&raw, 0x0C, 0x158),
        free_inodes: u64::from(le32(&raw, 0x10)),
        reserved_blocks: halves(&raw, 0x08, 0x154),
        inodes_per_group: u64::from(le32(&raw, 0x28)),
        groups,
        desc_blocks: (groups * 64).div_ceil(BLOCK as u64),
        csum_seed: crc32c(!0, &raw[0x68..0x78]),
        raw,
    }
}

/// The fields that are the same in every image: offset, width in bytes, value, and what it is.
const FIXED: [(usize, usize, u64, &str); 39] = [
    (0x14, 4, 0, "first data block"),
    (0x18, 4, 2, "block size: 1024 << 2"),
    (0x1C, 4, 2, "cluster size: a block"),
    (0x20, 4, 32768, "blocks per group"),
    (0x24, 4, 32768, "clusters per group"),
    (0x2C, 4, 0, "never mounted"),
    (0x34, 2, 0, "mount count"),
    (0x36, 2, 0xFFFF, "no check after a number of mounts"),
    (0x38, 2, 0xEF53, "magic"),
    (0x3A, 2, 1, "state: clean"),
    (0x3C, 2, 2, "on an error: remount read-only"),
    (0x3E, 2, 0, "minor revision"),
    (0x44, 4, 0, "no check after a time"),
    (0x48, 4, 0, "made by Linux"),
    (0x4C, 4, 1, "revision 1"),
    (0x50, 2, 0, "the reserve's user: root"),
    (0x52, 2, 0, "the reserve's group: root"),
    (0x54, 4, 11, "first inode that is not reserved"),
    (0x58, 2, 256, "inode size"),
    (0x5A, 2, 0, "this superblock's group"),
    (
        0x5C,
        4,
        0x2C,
        "compatible features: has_journal, ext_attr, dir_index",
    ),
    (
        0x60,
        4,
        0x2C2,
        "incompatible features: filetype, extents, 64bit, flex_bg",
    ),
    (
        0x64,
        4,
        0x46B,
        "read-only features: sparse_super, large_file, huge_file, dir_nlink, extra_isize, metadata_csum",
    ),
    (0xC8, 4, 0, "no compression"),
    (0xCC, 2, 0, "no preallocation"),
    (0xCE, 2, 0, "no reserved descriptor blocks"),
    (0xE0, 4, 8, "the journal's inode"),
    (0xE4, 4, 0, "no journal device"),
    (0xE8, 4, 0, "no orphans"),
    (0xFC, 1, 1, "directory hash: half MD4"),
    (0xFD, 1, 1, "the journal backup is of the block map"),
    (0xFE, 2, 64, "descriptor size"),
    (0x100, 4, 0xC, "default mount options: user_xattr, acl"),
    (0x104, 4, 0, "no meta_bg"),
    (0x15C, 2, 32, "least extra inode size"),
    (0x15E, 2, 32, "wanted extra inode size"),
    (0x160, 4, 2, "flags: unsigned directory hash"),
    (0x174, 1, 4, "16 groups per flex group"),
    (0x175, 1, 1, "checksums are crc32c"),
];

fn field(b: &[u8], at: usize, width: usize) -> u64 {
    match width {
        1 => u64::from(b[at]),
        2 => u64::from(le16(b, at)),
        4 => u64::from(le32(b, at)),
        _ => le64(b, at),
    }
}

/// The fields the options decide: who it is, and when it was made.
fn check_identity(b: &[u8], o: &Options) {
    assert_eq!(&b[0x68..0x78], &o.uuid, "uuid");
    let mut label = [0u8; 16];
    label[..o.label.len()].copy_from_slice(&o.label);
    assert_eq!(&b[0x78..0x88], &label, "label");
    assert_eq!(&b[0xEC..0xFC], &o.hash_seed(), "hash seed");
    // Last written, last checked, made: 32 bits each and a high byte each further on.
    for (low, high) in [(0x30, 0x274), (0x40, 0x277), (0x108, 0x276)] {
        let time = u64::from(le32(b, low)) | u64::from(b[high]) << 32;
        assert_eq!(time, o.created, "the time at {low:#x}");
    }
    assert_eq!(b[0x275], 0, "never mounted");
}

/// Everything else is zero: the mount point, the journal's UUID, the error log, quotas, encryption, and the rest.
fn check_unused(b: &[u8]) {
    let zero = |from: usize, to: usize, what: &str| {
        assert!(
            b[from..to].iter().all(|x| *x == 0),
            "{what} ({from:#x}..{to:#x})"
        );
    };
    zero(0x88, 0xC8, "last mounted on");
    zero(0xD0, 0xE0, "an outside journal's uuid");
    zero(0x164, 0x174, "RAID and multi-mount protection");
    zero(0x176, 0x178, "padding");
    zero(0x180, 0x248, "snapshots, the error log, mount options");
    zero(
        0x24C,
        0x274,
        "quota inodes, backup groups, encryption, lost+found, checksum seed",
    );
    zero(0x278, 0x3FC, "the rest");
}

/// Every field of the superblock, for an image of `image_len` bytes made with `o`.
pub fn check(sb: &Super, o: &Options, image_len: u64) {
    let b = &sb.raw;
    for (at, width, want, what) in FIXED {
        assert_eq!(field(b, at, width), want, "{what} (at {at:#x})");
    }
    assert_eq!(
        le32(b, 0x3FC),
        crc32c(!0, &b[..0x3FC]),
        "superblock checksum"
    );
    check_identity(b, o);
    check_unused(b);
    assert!(le64(b, 0x178) > 0, "lifetime writes");
    assert_eq!(
        image_len,
        o.size_bytes / 4096 * 4096,
        "the image is the size asked for, in whole blocks"
    );
    let left_out = image_len / BLOCK as u64 - sb.blocks;
    assert!(
        sb.blocks * BLOCK as u64 <= image_len && left_out < BLOCKS_PER_GROUP,
        "{left_out} blocks left out"
    );
    assert_eq!(sb.inodes, sb.inodes_per_group * sb.groups);
    assert_eq!(sb.free_inodes, sb.inodes - 11);
    assert_eq!(sb.inodes_per_group % 16, 0, "inode tables are whole blocks");
    assert!(sb.inodes_per_group <= 32768 && sb.inodes <= u64::from(u32::MAX));
    let reserve = sb.blocks * u64::from(o.reserved_percent) / 100;
    assert!(sb.reserved_blocks.abs_diff(reserve) <= 1, "the reserve");
}
