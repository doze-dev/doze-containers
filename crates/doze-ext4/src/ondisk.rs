//! ext4 on disk: the superblock, a group descriptor and a bitmap's bits and checksum, as bytes. `inode` has the
//! structures of files.
//!
//! Every number is written little-endian with `to_le_bytes` (the journal's big-endian with `to_be_bytes`), so the
//! image does not depend on the machine that makes it. Field offsets follow the kernel's `fs/ext4/ext4.h`,
//! `ext4_extents.h` and `include/linux/jbd2.h`.

use crate::crc;

pub(crate) const BLOCK: usize = 4096;
pub(crate) const SUPER_SIZE: usize = 1024;
pub(crate) const INODE_SIZE: usize = 256;
pub(crate) const DESC_SIZE: usize = 64;
/// The fields after the first 128 bytes of an inode that this writer fills: through the creation time's extra bits.
pub(crate) const EXTRA_ISIZE: u16 = 32;

pub(crate) const BG_INODE_UNINIT: u16 = 1;
pub(crate) const BG_BLOCK_UNINIT: u16 = 2;
pub(crate) const BG_INODE_ZEROED: u16 = 4;

const COMPAT_HAS_JOURNAL: u32 = 0x4;
const COMPAT_EXT_ATTR: u32 = 0x8;
const COMPAT_DIR_INDEX: u32 = 0x20;
const INCOMPAT_FILETYPE: u32 = 0x2;
const INCOMPAT_EXTENTS: u32 = 0x40;
const INCOMPAT_64BIT: u32 = 0x80;
const INCOMPAT_FLEX_BG: u32 = 0x200;
const RO_SPARSE_SUPER: u32 = 0x1;
const RO_LARGE_FILE: u32 = 0x2;
const RO_HUGE_FILE: u32 = 0x8;
const RO_DIR_NLINK: u32 = 0x20;
const RO_EXTRA_ISIZE: u32 = 0x40;
const RO_METADATA_CSUM: u32 = 0x400;

/// Copies `bytes` into `buf` at `at`. Every caller writes inside a buffer whose size is a constant of the format.
pub(crate) fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    let slot = buf.get_mut(at..at + bytes.len());
    debug_assert!(slot.is_some(), "a field outside its structure");
    if let Some(slot) = slot {
        slot.copy_from_slice(bytes);
    }
}

pub(crate) fn put16(buf: &mut [u8], at: usize, v: u16) {
    put(buf, at, &v.to_le_bytes());
}

pub(crate) fn put32(buf: &mut [u8], at: usize, v: u32) {
    put(buf, at, &v.to_le_bytes());
}

pub(crate) fn lo(v: u64) -> u32 {
    v as u32
}

pub(crate) fn hi(v: u64) -> u32 {
    (v >> 32) as u32
}

/// The seed of every checksum but the superblock's: the checksum of the UUID.
pub(crate) fn fs_seed(uuid: &[u8; 16]) -> u32 {
    crc::raw(!0, uuid)
}

/// The seed of an inode's checksums (its own, its directory blocks', its extent blocks'): the inode's number and
/// generation under the file system's seed. This writer's inodes all have generation 0.
pub(crate) fn inode_seed(fs_seed: u32, ino: u32) -> u32 {
    crc::raw(crc::raw(fs_seed, &ino.to_le_bytes()), &0u32.to_le_bytes())
}

/// The checksum of a block bitmap (all 4096 bytes) or an inode bitmap (one bit per inode of the group).
pub(crate) fn bitmap_csum(fs_seed: u32, bitmap: &[u8], bits: u32) -> u32 {
    crc::raw(fs_seed, bitmap.get(..(bits / 8) as usize).unwrap_or(bitmap))
}

#[derive(Debug, Clone)]
pub(crate) struct Super<'a> {
    pub inodes: u32,
    pub blocks: u64,
    pub reserved_blocks: u64,
    pub free_blocks: u64,
    pub free_inodes: u32,
    pub inodes_per_group: u32,
    pub time: u64,
    pub uuid: &'a [u8; 16],
    pub label: &'a [u8],
    pub hash_seed: &'a [u8; 16],
    /// The journal inode's block map, its size's high half and its low half: the copy `e2fsck` restores it from.
    pub journal_backup: [u8; 68],
    pub kbytes_written: u64,
    pub overhead: u32,
}

/// The superblock as it is in group `group`: the copies differ from the first in their group number, and in not
/// being marked clean (`mke2fs` writes them so; `e2fsck` expects it).
pub(crate) fn superblock(s: &Super<'_>, group: u16) -> [u8; SUPER_SIZE] {
    let mut b = [0u8; SUPER_SIZE];
    super_counts(&mut b, s);
    put32(&mut b, 0x30, lo(s.time)); // last write
    put16(&mut b, 0x36, 0xFFFF); // no forced check after a number of mounts
    put16(&mut b, 0x38, 0xEF53);
    put16(&mut b, 0x3A, u16::from(group == 0)); // state: clean
    put16(&mut b, 0x3C, 2); // on an error: remount read-only
    put32(&mut b, 0x40, lo(s.time)); // last check
    put32(&mut b, 0x4C, 1); // revision 1: the "dynamic" one, with the fields below
    put32(&mut b, 0x54, crate::geometry::FIRST_INO);
    put16(&mut b, 0x58, INODE_SIZE as u16);
    put16(&mut b, 0x5A, group);
    put32(
        &mut b,
        0x5C,
        COMPAT_HAS_JOURNAL | COMPAT_EXT_ATTR | COMPAT_DIR_INDEX,
    );
    put32(
        &mut b,
        0x60,
        INCOMPAT_FILETYPE | INCOMPAT_EXTENTS | INCOMPAT_64BIT | INCOMPAT_FLEX_BG,
    );
    let ro = RO_SPARSE_SUPER | RO_LARGE_FILE | RO_HUGE_FILE | RO_DIR_NLINK | RO_EXTRA_ISIZE;
    put32(&mut b, 0x64, ro | RO_METADATA_CSUM);
    put(&mut b, 0x68, s.uuid);
    put(
        &mut b,
        0x78,
        s.label.get(..s.label.len().min(16)).unwrap_or_default(),
    );
    put32(&mut b, 0xE0, 8); // the journal's inode
    put(&mut b, 0xEC, s.hash_seed);
    // Directory hash: half MD4. The journal backup below is of the inode's block map.
    put(&mut b, 0xFC, &[1, 1]);
    put16(&mut b, 0xFE, DESC_SIZE as u16);
    put32(&mut b, 0x100, 0xC); // default mount options: user_xattr, acl
    put32(&mut b, 0x108, lo(s.time)); // made
    put(&mut b, 0x10C, &s.journal_backup);
    put16(&mut b, 0x15C, EXTRA_ISIZE); // every inode has at least this much past its first 128 bytes
    put16(&mut b, 0x15E, EXTRA_ISIZE); // and new ones are made with it
    put32(&mut b, 0x160, 2); // directory hashes take a name's bytes as unsigned
    // Sixteen groups to a flex group; checksums are crc32c.
    put(&mut b, 0x174, &[crate::geometry::LOG_FLEX as u8, 1]);
    put(&mut b, 0x178, &s.kbytes_written.to_le_bytes());
    put32(&mut b, 0x248, s.overhead);
    // Times past 2106: the high bytes of last write, last mount (never), made, last check.
    let time_hi = hi(s.time) as u8;
    put(&mut b, 0x274, &[time_hi, 0, time_hi, time_hi]);
    let csum = crc::raw(!0, b.get(..0x3FC).unwrap_or_default());
    put32(&mut b, 0x3FC, csum);
    b
}

fn super_counts(b: &mut [u8], s: &Super<'_>) {
    put32(b, 0x00, s.inodes);
    put32(b, 0x04, lo(s.blocks));
    put32(b, 0x08, lo(s.reserved_blocks));
    put32(b, 0x0C, lo(s.free_blocks));
    put32(b, 0x10, s.free_inodes);
    put32(b, 0x18, 2); // block size: 1024 << 2
    put32(b, 0x1C, 2); // cluster size: the same
    put32(b, 0x20, crate::geometry::BLOCKS_PER_GROUP as u32);
    put32(b, 0x24, crate::geometry::BLOCKS_PER_GROUP as u32);
    put32(b, 0x28, s.inodes_per_group);
    put32(b, 0x150, hi(s.blocks));
    put32(b, 0x154, hi(s.reserved_blocks));
    put32(b, 0x158, hi(s.free_blocks));
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Desc {
    pub block_bitmap: u64,
    pub inode_bitmap: u64,
    pub inode_table: u64,
    pub free_blocks: u32,
    pub free_inodes: u32,
    pub used_dirs: u32,
    pub flags: u16,
    pub block_bitmap_csum: u32,
    pub inode_bitmap_csum: u32,
    /// Inodes at the end of the table that were never used: the kernel does not read their blocks.
    pub itable_unused: u32,
}

/// A 64-byte group descriptor, with its checksum.
pub(crate) fn group_desc(d: &Desc, group: u32, fs_seed: u32) -> [u8; DESC_SIZE] {
    let mut b = [0u8; DESC_SIZE];
    let halves: [(usize, usize, u64); 3] = [
        (0x00, 0x20, d.block_bitmap),
        (0x04, 0x24, d.inode_bitmap),
        (0x08, 0x28, d.inode_table),
    ];
    for (low, high, v) in halves {
        put32(&mut b, low, lo(v));
        put32(&mut b, high, hi(v));
    }
    let words: [(usize, usize, u32); 6] = [
        (0x0C, 0x2C, d.free_blocks),
        (0x0E, 0x2E, d.free_inodes),
        (0x10, 0x30, d.used_dirs),
        (0x1C, 0x32, d.itable_unused),
        (0x18, 0x38, d.block_bitmap_csum),
        (0x1A, 0x3A, d.inode_bitmap_csum),
    ];
    for (low, high, v) in words {
        put16(&mut b, low, v as u16);
        put16(&mut b, high, (v >> 16) as u16);
    }
    put16(&mut b, 0x12, d.flags);
    let csum = crc::raw(crc::raw(fs_seed, &group.to_le_bytes()), &b);
    put16(&mut b, 0x1E, csum as u16);
    b
}

/// Sets bits `from..to` of a bitmap; bits past its end are not there to set.
pub(crate) fn set_bits(bitmap: &mut [u8], from: u64, to: u64) {
    let mut bit = from;
    while bit < to {
        let at = (bit / 8) as usize;
        let Some(byte) = bitmap.get_mut(at) else {
            return;
        };
        if bit.is_multiple_of(8) && to - bit >= 8 {
            *byte = 0xFF;
            bit += 8;
        } else {
            *byte |= 1 << (bit % 8);
            bit += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: [u8; 16] = [
        0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x49, 0x78, 0x86, 0x95, 0xa4, 0xb3, 0xc2, 0xd1, 0xe0,
        0xff,
    ];

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Group 0's descriptor in the 64 MiB image `mke2fs` made (tests/fixtures), as `dumpe2fs` and a hex dump show it.
    #[test]
    fn a_group_descriptor_is_mke2fs_s() {
        let d = Desc {
            block_bitmap: 2,
            inode_bitmap: 18,
            inode_table: 34,
            free_blocks: 14839,
            free_inodes: 8181,
            used_dirs: 2,
            flags: BG_INODE_ZEROED,
            block_bitmap_csum: 0x3785_fcef,
            inode_bitmap_csum: 0x0dad_6b93,
            itable_unused: 8181,
        };
        let bytes = group_desc(&d, 0, fs_seed(&UUID));
        let want = "020000001200000022000000f739f51f0200040000000000effc936bf51f450a\
                    00000000000000000000000000000000000000000000000085370dad00000000";
        assert_eq!(hex(&bytes), want.replace("0dad", "ad0d"));
    }

    #[test]
    fn a_descriptor_keeps_both_halves_of_wide_numbers() {
        let d = Desc {
            block_bitmap: 0x1_2345_6789,
            inode_table: 0xFFFF_0000_0001,
            free_blocks: 0x1_8000,
            itable_unused: 0x2_0001,
            ..Desc::default()
        };
        let b = group_desc(&d, 70_000, 1);
        assert_eq!(hex(b.get(0x00..0x04).unwrap()), "89674523");
        assert_eq!(hex(b.get(0x20..0x24).unwrap()), "01000000");
        assert_eq!(hex(b.get(0x28..0x2C).unwrap()), "ffff0000");
        assert_eq!(
            (
                hex(b.get(0x0C..0x0E).unwrap()),
                hex(b.get(0x2C..0x2E).unwrap())
            ),
            ("0080".into(), "0100".into())
        );
        assert_eq!(
            (
                hex(b.get(0x1C..0x1E).unwrap()),
                hex(b.get(0x32..0x34).unwrap())
            ),
            ("0100".into(), "0200".into())
        );
    }

    #[test]
    fn bits() {
        let mut bitmap = [0u8; 8];
        set_bits(&mut bitmap, 0, 11);
        set_bits(&mut bitmap, 30, 49);
        set_bits(&mut bitmap, 60, 60);
        assert_eq!(hex(&bitmap), "ff0700c0ffff0100");
        set_bits(&mut bitmap, 56, 9999); // past the end: ignored
        assert_eq!(hex(&bitmap), "ff0700c0ffff01ff");
    }

    /// The bitmap checksums of that image: the block bitmap's over 4096 bytes, the inode bitmap's over one bit per
    /// inode of the group (8192 of them: 1024 bytes).
    #[test]
    fn bitmap_checksums_are_mke2fs_s() {
        let seed = fs_seed(&UUID);
        let mut blocks = vec![0u8; BLOCK];
        set_bits(&mut blocks, 0, 1545);
        set_bits(&mut blocks, 16384, 32768);
        assert_eq!(bitmap_csum(seed, &blocks, 32768), 0x3785_fcef);
        let mut inodes = vec![0u8; BLOCK];
        set_bits(&mut inodes, 0, 11);
        set_bits(&mut inodes, 8192, 32768);
        assert_eq!(bitmap_csum(seed, &inodes, 8192), 0x0dad_6b93);
    }

    #[test]
    fn the_superblock_s_fixed_fields() {
        let s = Super {
            inodes: 8192,
            blocks: (1 << 32) + 5,
            reserved_blocks: 0,
            free_blocks: 14839,
            free_inodes: 8181,
            inodes_per_group: 8192,
            time: 0x1_6553_f100,
            uuid: &UUID,
            label: b"doze-data",
            hash_seed: &[7; 16],
            journal_backup: [9; 68],
            kbytes_written: 9,
            overhead: 1540,
        };
        let b = superblock(&s, 0);
        let at = |from: usize, to: usize| hex(b.get(from..to).unwrap());
        assert_eq!(at(0x00, 0x08), "0020000005000000");
        assert_eq!(at(0x150, 0x154), "01000000", "the block count's high half");
        assert_eq!(at(0x30, 0x40), "00f153650000ffff53ef010002000000");
        assert_eq!(
            at(0x4C, 0x68),
            "01000000000000000b000000000100002c000000c20200006b040000"
        );
        assert_eq!(at(0x78, 0x88), "646f7a652d6461746100000000000000");
        assert_eq!(at(0xFC, 0x104), "010140000c000000");
        assert_eq!(at(0x15C, 0x164), "2000200002000000");
        assert_eq!(at(0x174, 0x180), "040100000900000000000000");
        assert_eq!(
            at(0x274, 0x278),
            "01000101",
            "the times' high bytes: written, mounted, made, checked"
        );
        assert_eq!(
            crc::raw(!0, b.get(..0x3FC).unwrap()).to_le_bytes(),
            *b.get(0x3FC..).unwrap()
        );
        // A copy: its group number, not marked clean, its own checksum.
        let copy = superblock(&s, 49);
        assert_eq!(hex(copy.get(0x3A..0x3C).unwrap()), "0000");
        assert_eq!(hex(copy.get(0x5A..0x5C).unwrap()), "3100");
        assert_ne!(copy.get(0x3FC..), b.get(0x3FC..));
    }
}
